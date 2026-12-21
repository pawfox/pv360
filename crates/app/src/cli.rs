//! Command-line control. Every command talks to the running daemon; commands
//! that change settings fall back to editing the config file when it isn't
//! running.

use base64::Engine as _;
use pv360_core::config::{BackgroundKind, Config};
use pv360_core::import::{Fit, ImportOptions};
use pv360_core::ipc::{self, Request, Response};
use pv360_core::{paths, presets};
use std::path::PathBuf;

pub const HELP: &str = "pv360 — control the Thermalright Peerless Vision 360 LCD

USAGE:
  pv360                       Open the editor (GUI)
  pv360 status                Daemon + cooler status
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
";

fn get_config() -> (Config, bool) {
    match ipc::call(&Request::GetConfig) {
        Ok(Response::Config { config }) => (*config, true),
        _ => (Config::load_or_default(&paths::config_file()), false),
    }
}

fn set_config(cfg: Config, live: bool) -> Result<(), String> {
    if live {
        ipc::call(&Request::SetConfig { config: Box::new(cfg), save: true }).map(|_| ())
    } else {
        cfg.save(&paths::config_file())?;
        eprintln!("(daemon not running — saved to {})", paths::config_file().display());
        Ok(())
    }
}

fn edit(f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    let (mut cfg, live) = get_config();
    f(&mut cfg)?;
    set_config(cfg, live)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| args.get(i).map(String::as_str);
    match arg(0).unwrap_or("") {
        "status" => {
            let Response::Status { status: s } = ipc::call(&Request::Status)? else { return Err("unexpected reply".into()) };
            println!("daemon      pv360d {} (up {} s, {:.1}% CPU, {:.1} MB)", s.version, s.uptime_s, s.cpu_percent, s.rss_kb as f32 / 1024.0);
            if s.connected {
                println!("cooler      {} (PM {} / SUB {})", s.model.unwrap_or_default(), s.pm.unwrap_or(0), s.sub.unwrap_or(0));
            } else if s.dry_run {
                println!("cooler      dry run (no USB)");
            } else {
                println!("cooler      not connected");
            }
            println!("frames      {} sent, {:.1} fps, last {} bytes", s.frames_sent, s.fps, s.last_frame_bytes);
            if s.night_active {
                println!("night mode  active");
            }
            if s.alert_active {
                println!("alert       ACTIVE");
            }
            if let Some(e) = s.last_error {
                println!("last error  {e}");
            }
            Ok(())
        }
        "on" => edit(|c| {
            c.screen_on = true;
            Ok(())
        }),
        "off" => edit(|c| {
            c.screen_on = false;
            Ok(())
        }),
        "brightness" => {
            let v: u8 = arg(1).and_then(|s| s.trim_end_matches('%').parse().ok()).ok_or("usage: pv360 brightness <0-100>")?;
            edit(|c| {
                c.brightness = v.min(100);
                Ok(())
            })
        }
        "rotate" => {
            let v: u16 = arg(1).and_then(|s| s.parse().ok()).filter(|r| [0, 90, 180, 270].contains(r)).ok_or("usage: pv360 rotate <0|90|180|270>")?;
            edit(|c| {
                c.rotation = v;
                Ok(())
            })
        }
        "themes" => {
            println!("Built-in:");
            for n in presets::NAMES {
                println!("  {n}");
            }
            println!("Saved ({}):", paths::themes_dir().display());
            for e in std::fs::read_dir(paths::themes_dir()).into_iter().flatten().flatten() {
                if let Some(n) = e.path().file_stem() {
                    println!("  {}", n.to_string_lossy());
                }
            }
            Ok(())
        }
        "theme" => {
            let name = args[1..].join(" ");
            if name.is_empty() {
                return Err("usage: pv360 theme <name>  (see: pv360 themes)".into());
            }
            edit(|c| {
                if presets::NAMES.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    let n = presets::NAMES.iter().find(|n| n.eq_ignore_ascii_case(&name)).unwrap();
                    presets::apply(c, n);
                    return Ok(());
                }
                let t = Config::load(&paths::themes_dir().join(format!("{name}.toml")))?;
                c.background = t.background;
                c.widgets = t.widgets;
                c.theme_name = name.clone();
                Ok(())
            })
        }
        "import" => {
            let file = PathBuf::from(arg(1).ok_or("usage: pv360 import <file> [--name N] [--fit cover|contain|stretch] [--fps N]")?);
            let mut opts = ImportOptions::default();
            let mut name = pv360_core::import::suggest_name(&file);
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
            let _ = ipc::call(&Request::ReloadMedia);
            edit(|c| {
                c.background.kind = BackgroundKind::Media;
                c.background.media = info.name.clone();
                Ok(())
            })
        }
        "media" => match arg(1) {
            None => {
                for m in pv360_core::media::list() {
                    println!("{:<28} {:>4} frame(s) {:>6.1} s {:>6.1} MB", m.name, m.frames, m.duration_ms as f32 / 1000.0, m.bytes as f32 / 1048576.0);
                }
                Ok(())
            }
            Some(_) => {
                let name = args[1..].join(" ");
                if pv360_core::media::info(&name).is_none() {
                    return Err(format!("no media named “{name}” (see: pv360 media)"));
                }
                edit(|c| {
                    c.background.kind = BackgroundKind::Media;
                    c.background.media = name.clone();
                    Ok(())
                })
            }
        },
        "sensors" => {
            let list = match ipc::call(&Request::Sensors) {
                Ok(Response::Sensors { list }) if !list.is_empty() => list,
                _ => pv360_core::sensors::Sensors::new().list_all(),
            };
            let unit = get_config().0.temp_unit;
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
            let out = PathBuf::from(arg(1).ok_or("usage: pv360 snapshot <out.jpg>")?);
            let Response::Preview { jpeg_b64, rotation, .. } = ipc::call(&Request::Preview)? else { return Err("unexpected reply".into()) };
            let jpeg = base64::engine::general_purpose::STANDARD.decode(jpeg_b64).map_err(|e| e.to_string())?;
            if jpeg.is_empty() {
                return Err("no frame has been sent yet".into());
            }
            std::fs::write(&out, &jpeg).map_err(|e| e.to_string())?;
            println!("saved {} ({} bytes, rotated {rotation}° as on the panel)", out.display(), jpeg.len());
            Ok(())
        }
        "reconnect" => ipc::call(&Request::Reconnect).map(|_| ()),
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("pv360 {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n\n{HELP}")),
    }
}
