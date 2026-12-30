//! Command-line control. Every command talks to the running daemon; commands
//! that change settings fall back to editing the config file when it isn't
//! running. Commands are about the cooler unless they follow `screen`.

use base64::Engine as _;
use pv360_core::config::{BackgroundKind, Config};
use pv360_core::hidraw::{self, HidNode};
use pv360_core::import::{Fit, ImportOptions};
use pv360_core::ipc::{self, Client, Request, Response, Status};
use pv360_core::probe::{self, Finding, Level, UsbDevice};
use pv360_core::render::{Canvas, Codec, codec};
use pv360_core::{Display, d92, paths, presets};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const HELP: &str = "pv360 — control the Thermalright Peerless Vision 360 LCD and the YEAH MAGIC 9.16″ screen

USAGE:
  pv360                       Open the editor (GUI)
  pv360 status                Daemon, cooler and screen status
  pv360 on | off              Screen on / off
  pv360 brightness <0-100>
  pv360 rotate <0|90|180|270>
  pv360 theme <name>          Apply a built-in layout or a saved theme
  pv360 themes                List layouts and saved themes
  pv360 import <file> [--name N] [--fit cover|contain|stretch] [--fps N]
                              Import an image, GIF or video and show it
                              (--no-smooth keeps a GIF's dither dots)
  pv360 media [<name>]        List imported media, or show one
  pv360 sensors               List every sensor and its id
  pv360 snapshot <out.jpg>    Save the frame currently on the cooler
  pv360 reconnect             Re-open the USB connection

THE YEAH MAGIC SCREEN has settings, layouts and media of its own:
  pv360 screen <command>      status, on, off, brightness, rotate, theme, themes,
                              import, media, snapshot or reconnect, as above
  pv360 screen probe          Look for the screen on USB and say what was found
                              (--watch: wait for it to be plugged in)
  pv360 screen use <id|auto>  Drive the USB device “vvvv:pppp” as the screen, if
                              pv360 doesn't recognise it by itself
";

/// The display's settings, and whether they came from a running daemon.
fn get_config(d: Display) -> Result<(Config, bool), String> {
    if Client::connect().is_err() {
        return Ok((Config::load_or_default(d, &paths::config_file(d)), false));
    }
    match ipc::call(d, Request::GetConfig)? {
        Response::Config { config } => Ok((*config, true)),
        _ => Err("unexpected reply".into()),
    }
}

fn set_config(cfg: Config, live: bool) -> Result<(), String> {
    let d = cfg.display;
    if live {
        ipc::call(d, Request::SetConfig { config: Box::new(cfg), save: true }).map(|_| ())
    } else {
        cfg.save(&paths::config_file(d))?;
        eprintln!("(daemon not running — saved to {})", paths::config_file(d).display());
        Ok(())
    }
}

fn edit(d: Display, f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    let (mut cfg, live) = get_config(d)?;
    f(&mut cfg)?;
    set_config(cfg, live)
}

fn status(d: Display) -> Result<Status, String> {
    match ipc::call(d, Request::Status)? {
        Response::Status { status } => Ok(status),
        _ => Err("unexpected reply".into()),
    }
}

fn print_daemon(s: &Status) {
    println!("daemon      pv360d {} (up {} s, {:.1}% CPU, {:.1} MB)", s.version, s.uptime_s, s.cpu_percent, s.rss_kb as f32 / 1024.0);
}

fn print_display(d: Display, s: &Status) {
    let what = match &s.model {
        Some(m) if d.is_cooler() => format!("{m} (PM {} / SUB {})", s.pm.unwrap_or(0), s.sub.unwrap_or(0)),
        Some(m) => format!("{m} ({}, firmware {})", s.usb_id.as_deref().unwrap_or("?"), s.firmware.as_deref().unwrap_or("unknown")),
        None if s.dark => "off (its USB port is switched off)".into(),
        None if s.dry_run => "dry run (no USB)".into(),
        None => "not connected".into(),
    };
    println!("{:<11} {what}", d.to_string());
    println!("frames      {} sent, {:.1} fps, last {} bytes", s.frames_sent, s.fps, s.last_frame_bytes);
    if s.night_active {
        println!("night mode  active");
    }
    if s.alert_active {
        println!("alert       ACTIVE");
    }
    if let Some(e) = &s.last_error {
        println!("last error  {e}");
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args {
        [s] if s == "screen" => command(Display::Screen, &["status".into()]),
        [s, rest @ ..] if s == "screen" => command(Display::Screen, rest),
        _ => command(Display::Cooler, args),
    }
}

fn command(d: Display, args: &[String]) -> Result<(), String> {
    let arg = |i: usize| args.get(i).map(String::as_str);
    // How the user got here, for usage messages.
    let me = if d.is_cooler() { "pv360" } else { "pv360 screen" };
    match arg(0).unwrap_or("") {
        "status" => {
            let s = status(d)?;
            print_daemon(&s);
            print_display(d, &s);
            if d.is_cooler() {
                println!();
                match status(Display::Screen) {
                    Ok(s) => print_display(Display::Screen, &s),
                    Err(e) => println!("screen      {e}"),
                }
            }
            Ok(())
        }
        "on" => edit(d, |c| {
            c.screen_on = true;
            Ok(())
        }),
        "off" => edit(d, |c| {
            c.screen_on = false;
            Ok(())
        }),
        "brightness" => {
            let v: u8 = arg(1).and_then(|s| s.trim_end_matches('%').parse().ok()).ok_or_else(|| format!("usage: {me} brightness <0-100>"))?;
            edit(d, |c| {
                c.brightness = v.min(100);
                Ok(())
            })
        }
        "rotate" => {
            let v = arg(1).and_then(|s| s.parse().ok()).filter(|r| [0, 90, 180, 270].contains(r));
            let v: u16 = v.ok_or_else(|| format!("usage: {me} rotate <0|90|180|270>"))?;
            edit(d, |c| {
                let before = (c.canvas(), c.widgets.clone());
                presets::rotate(c, v);
                if c.canvas() != before.0 && c.widgets == before.1 && !c.widgets.is_empty() {
                    eprintln!("(this layout was made for the other direction; for one that fits: {me} themes)");
                }
                Ok(())
            })
        }
        "themes" => {
            println!("Built-in:");
            for n in presets::names(d) {
                println!("  {n}");
            }
            println!("Saved ({}):", paths::themes_dir(d).display());
            for e in std::fs::read_dir(paths::themes_dir(d)).into_iter().flatten().flatten() {
                if let Some(n) = e.path().file_stem() {
                    println!("  {}", n.to_string_lossy());
                }
            }
            Ok(())
        }
        "theme" => {
            let name = args[1..].join(" ");
            if name.is_empty() {
                return Err(format!("usage: {me} theme <name>  (see: {me} themes)"));
            }
            edit(d, |c| {
                if let Some(n) = presets::names(d).iter().find(|n| n.eq_ignore_ascii_case(&name)) {
                    presets::apply(c, n);
                    return Ok(());
                }
                c.apply_theme(Config::load(d, &paths::theme_file(d, &name))?, &name);
                Ok(())
            })
        }
        "import" => {
            let usage = || format!("usage: {me} import <file> [--name N] [--fit cover|contain|stretch] [--fps N]");
            let file = PathBuf::from(arg(1).ok_or_else(usage)?);
            // Frames are stored the way the display is mounted right now.
            let mut opts = ImportOptions::new(d, get_config(d)?.0.rotation);
            let mut name = pv360_core::import::suggest_name(d, &file);
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--name" => name = args.get(i + 1).cloned().ok_or("--name needs a value")?,
                    "--fit" => {
                        opts.fit = match args.get(i + 1).map(String::as_str) {
                            Some("cover") => Fit::Cover,
                            Some("contain") => Fit::Contain,
                            Some("stretch") => Fit::Stretch,
                            _ => return Err("--fit cover|contain|stretch".into()),
                        }
                    }
                    "--no-smooth" => {
                        opts.smooth = false;
                        i += 1;
                        continue;
                    }
                    "--fps" => opts.video_fps = args.get(i + 1).and_then(|s| s.parse().ok()).ok_or("--fps needs a number")?,
                    o => return Err(format!("unknown option {o}")),
                }
                i += 2;
            }
            let mut last = -1i32;
            let info = pv360_core::import::import(&file, &name, &opts, &mut |p| {
                let pct = (p * 100.0) as i32;
                if pct / 10 != last / 10 {
                    eprint!("\rimporting… {pct:3}%");
                    last = pct;
                }
            })?;
            eprintln!(
                "\rimported “{}”: {} frame(s), {:.1} s, {:.1} MB",
                info.name,
                info.frames,
                info.duration_ms as f32 / 1000.0,
                info.bytes as f32 / 1048576.0
            );
            let _ = ipc::call(d, Request::ReloadMedia);
            edit(d, |c| {
                c.background.kind = BackgroundKind::Media;
                c.background.media = info.name.clone();
                Ok(())
            })
        }
        "media" => match arg(1) {
            None => {
                for m in pv360_core::media::list(d) {
                    println!("{:<28} {:>4} frame(s) {:>6.1} s {:>6.1} MB", m.name, m.frames, m.duration_ms as f32 / 1000.0, m.bytes as f32 / 1048576.0);
                }
                Ok(())
            }
            Some(_) => {
                let name = args[1..].join(" ");
                let info = pv360_core::media::info(d, &name).ok_or_else(|| format!("no media named “{name}” (see: {me} media)"))?;
                edit(d, |c| {
                    if info.canvas != c.canvas() {
                        return Err(format!("“{name}” was imported with the screen turned the other way; import it again"));
                    }
                    c.background.kind = BackgroundKind::Media;
                    c.background.media = name.clone();
                    Ok(())
                })
            }
        },
        "sensors" if d.is_cooler() => {
            let list = match ipc::call(d, Request::Sensors) {
                Ok(Response::Sensors { list }) if !list.is_empty() => list,
                _ => pv360_core::sensors::Sensors::new().list_all(),
            };
            let unit = get_config(d)?.0.temp_unit;
            for s in list {
                let mut v = String::new();
                match s.value {
                    Some(x) => pv360_core::template::format_value(&mut v, x, s.unit, None, true, unit),
                    None => v.push('—'),
                }
                println!("{:<26} {:<34} {}", s.id, s.label, v);
            }
            Ok(())
        }
        "snapshot" => {
            let out = PathBuf::from(arg(1).ok_or_else(|| format!("usage: {me} snapshot <out.jpg>"))?);
            let Response::Preview { jpeg_b64, rotation, .. } = ipc::call(d, Request::Preview)? else { return Err("unexpected reply".into()) };
            let jpeg = base64::engine::general_purpose::STANDARD.decode(jpeg_b64).map_err(|e| e.to_string())?;
            if jpeg.is_empty() {
                return Err("no frame has been sent yet".into());
            }
            snapshot(d, &jpeg, rotation, &out)
        }
        "reconnect" => ipc::call(d, Request::Reconnect).map(|_| ()),
        "probe" if !d.is_cooler() => match arg(1) {
            None => probe_once(),
            Some("--watch") => probe_watch(),
            Some(o) => Err(format!("unknown option {o}")),
        },
        "use" if !d.is_cooler() => use_device(arg(1).ok_or("usage: pv360 screen use <vvvv:pppp|auto>  (see: pv360 screen probe)")?),
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(())
        }
        "-V" | "--version" if d.is_cooler() => {
            println!("pv360 {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(format!("unknown command “{}{other}”\n\n{HELP}", if d.is_cooler() { "" } else { "screen " })),
    }
}

/// Save a frame the way it was sent to the cooler. The bar's frames lie on their
/// side on the wire, so those are turned upright first.
fn snapshot(d: Display, jpeg: &[u8], rotation: u16, out: &Path) -> Result<(), String> {
    if d.is_cooler() {
        std::fs::write(out, jpeg).map_err(|e| e.to_string())?;
        println!("saved {} ({} bytes, rotated {rotation}° as on the panel)", out.display(), jpeg.len());
        return Ok(());
    }
    let (w, h, px) = codec::decode_any(jpeg)?;
    let format = pv360_core::render::JpegFormat { quality: 95, full_chroma: true, max_bytes: usize::MAX };
    let upright = Codec::default().encode(&Canvas { w, h, px }, 360 - rotation, 100, &format);
    std::fs::write(out, upright).map_err(|e| e.to_string())?;
    println!("saved {} (sent as {} bytes)", out.display(), jpeg.len());
    Ok(())
}

/// The USB id from the settings and that of the screen the daemon has open.
fn screen_ids() -> (Option<(u16, u16)>, Option<String>) {
    let chosen = get_config(Display::Screen).ok().and_then(|c| d92::parse_usb_id(&c.0.usb_id));
    (chosen, status(Display::Screen).ok().and_then(|s| s.usb_id))
}

/// Print findings. Says whether the screen is among them.
fn print_findings(findings: &[Finding]) -> bool {
    for f in findings {
        let mark = match f.level {
            Level::Good => "✔",
            Level::Problem => "✘",
            Level::Info => "·",
        };
        println!("{mark} {}", f.text);
        if let Some(id) = &f.candidate {
            println!("  If this is your screen, run: pv360 screen use {id}");
        }
    }
    findings.iter().any(|f| f.level == Level::Good)
}

fn print_usb(d: &UsbDevice, nodes: &[HidNode]) {
    println!("  {:04x}:{:04x}  {}", d.vid, d.pid, if d.title.is_empty() { "(no name)" } else { &d.title });
    for n in nodes.iter().filter(|n| (n.vid, n.pid) == (d.vid, d.pid) && n.output_len >= d92::REPORT_LEN) {
        println!("             {}: usage page {:04x}, takes {} bytes at a time", n.name, n.usage_page, n.output_len);
    }
}

fn probe_once() -> Result<(), String> {
    let (chosen, busy) = screen_ids();
    let findings = probe::run(chosen, busy.as_deref());
    if !print_findings(&findings) && chosen.is_some() {
        println!("  To have pv360 look for it by itself again, run: pv360 screen use auto");
    }
    if findings.is_empty() {
        println!("Nothing on USB looks like the screen. What is plugged in:");
        let nodes = hidraw::list();
        for d in probe::usb_devices() {
            print_usb(&d, &nodes);
        }
        println!("\nPlug it into this PC with a cable that carries data (many USB-C cables only charge), then try again,");
        println!("or run “pv360 screen probe --watch” first and plug it in after that.");
    }
    Ok(())
}

fn probe_watch() -> Result<(), String> {
    println!("Plug the screen in now, or unplug it and plug it back in. (Ctrl+C stops)");
    let mut known = probe::usb_devices();
    loop {
        std::thread::sleep(Duration::from_millis(400));
        let now = probe::usb_devices();
        // Interfaces turn up a moment after their device does.
        let new: Vec<UsbDevice> = now.iter().filter(|d| !known.iter().any(|k| (&k.port, k.vid, k.pid) == (&d.port, d.vid, d.pid))).cloned().collect();
        known = now;
        if new.is_empty() {
            continue;
        }
        std::thread::sleep(Duration::from_millis(1500));
        let (nodes, settled) = (hidraw::list(), probe::usb_devices());
        for d in &new {
            println!("\nNew on USB:");
            print_usb(d, &nodes);
            for i in settled.iter().find(|s| s.port == d.port).map_or(&d.interfaces, |s| &s.interfaces) {
                println!("             interface {i}");
            }
        }
        let (chosen, busy) = screen_ids();
        if print_findings(&probe::run(chosen, busy.as_deref())) {
            return Ok(());
        }
        println!("Still watching…");
    }
}

fn use_device(id: &str) -> Result<(), String> {
    let set = |v: String| {
        edit(Display::Screen, |c| {
            c.usb_id = v;
            Ok(())
        })
    };
    if id == "auto" {
        return set(String::new());
    }
    let chosen = d92::parse_usb_id(id).ok_or("a USB id looks like 2100:0006 (see: pv360 screen probe)")?;
    let (node, _) = d92::candidates(hidraw::list(), Some(chosen))
        .into_iter()
        .next()
        .ok_or_else(|| format!("{id} isn't plugged in, or it is a kind of device that can't be this screen (see: pv360 screen probe)"))?;
    set(node.usb_id())?;
    println!("pv360 now drives {} “{}” as the screen", node.usb_id(), node.title);
    if !node.open().is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
        return Ok(());
    }
    println!("\nYour user may not open it yet.");
    if d92::has_udev_rule(&node) {
        println!("{}", d92::access_hint(&node));
    } else {
        let rule = format!("SUBSYSTEM==\"hidraw\", ATTRS{{idVendor}}==\"{:04x}\", ATTRS{{idProduct}}==\"{:04x}\", TAG+=\"uaccess\"", node.vid, node.pid);
        println!("Allow it with:\n");
        println!("  echo '{rule}' | sudo tee /etc/udev/rules.d/70-pv360-screen.rules");
        println!("  sudo udevadm control --reload && sudo udevadm trigger --action=add --subsystem-match=hidraw");
    }
    Ok(())
}
