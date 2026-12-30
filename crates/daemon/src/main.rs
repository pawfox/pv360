//! pv360d — background service that keeps the Thermalright Peerless Vision
//! 360 LCD and the YEAH MAGIC 9.16″ screen fed with frames. Run it as a systemd
//! user service; control it with `pv360` (GUI or CLI).

mod bar;
mod engine;
mod panel;
mod port;
mod server;
mod usb;

use pv360_core::config::Config;
use pv360_core::{Display, paths, presets};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;

const HELP: &str = "pv360d — Thermalright Peerless Vision 360 LCD and YEAH MAGIC 9.16″ screen daemon

USAGE: pv360d [OPTIONS]

OPTIONS:
  --only <DISPLAY>  Drive just one display: cooler or screen
  --dry-run <DIR>   Don't touch USB; write each new frame to DIR/frame.jpg (cooler)
                    and DIR/screen.jpg (screen)
  --once <FILE>     Render a single frame of the current config to FILE and exit
                    (the cooler's; the screen's with --only screen)
  --preset <NAME>   With --once: render a built-in layout instead
  -v, --verbose     Debug logging (or set RUST_LOG)
  -h, --help        This help
";

fn main() {
    let mut dry_run: Option<PathBuf> = None;
    let mut once: Option<PathBuf> = None;
    let mut verbose = false;
    let mut preset: Option<String> = None;
    let mut displays = Display::ALL.to_vec();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dry-run" => dry_run = Some(args.next().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))),
            "--once" => once = args.next().map(PathBuf::from),
            "--preset" => preset = args.next(),
            "--only" => {
                let name = args.next().unwrap_or_default();
                displays.retain(|d| d.to_string() == name);
                if displays.is_empty() {
                    eprintln!("--only takes “cooler” or “screen”, not {name:?}");
                    std::process::exit(2);
                }
            }
            "-v" | "--verbose" => verbose = true,
            "-h" | "--help" => {
                print!("{HELP}");
                return;
            }
            "-V" | "--version" => {
                println!("pv360d {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => {
                eprintln!("unknown argument {other:?}\n\n{HELP}");
                std::process::exit(2);
            }
        }
    }

    let level = if verbose { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level)).format_timestamp(None).init();

    // Low footprint: one malloc arena, and be nice to games.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
        libc::setpriority(libc::PRIO_PROCESS, 0, 5);
    }

    let mut configs: Vec<Config> = displays.iter().map(|d| Config::load_or_default(*d, &paths::config_file(*d))).collect();
    if let Some(p) = &preset
        && !presets::apply(&mut configs[0], p)
    {
        eprintln!("unknown preset {p:?}; choose one of {:?}", presets::names(displays[0]));
        std::process::exit(2);
    }

    if let Some(out) = once {
        render_once(&configs[0], &out);
        return;
    }

    if let Some(d) = &dry_run {
        let _ = std::fs::create_dir_all(d);
        for display in &displays {
            log::info!("dry run: the {display}'s frames go to {}", d.join(engine::dry_run_file(*display)).display());
        }
    }

    let (links, engines): (Vec<_>, Vec<_>) = configs
        .into_iter()
        .map(|cfg| {
            let shared = Arc::new(engine::Shared::new(cfg));
            let (tx, rx) = std::sync::mpsc::channel();
            (server::Link { shared: shared.clone(), tx }, (shared, rx))
        })
        .unzip();
    quit_on_signal(links.iter().map(|l| l.tx.clone()).collect());
    if let Err(e) = server::spawn(links) {
        log::error!("{e}");
        std::process::exit(1);
    }
    let threads: Vec<_> = engines
        .into_iter()
        .map(|(shared, rx)| {
            let (name, dry_run) = (shared.display.to_string(), dry_run.clone());
            std::thread::Builder::new().name(name).spawn(move || engine::Engine::new(shared, rx, dry_run).run()).expect("starting a thread")
        })
        .collect();
    for t in threads {
        let _ = t.join();
    }
}

/// Turn SIGTERM/SIGINT into an event for each engine. Being killed mid-frame would
/// leave a panel waiting for the rest of it. Call before starting other threads so
/// they inherit the signal mask.
fn quit_on_signal(engines: Vec<Sender<engine::Event>>) {
    let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
    std::thread::spawn(move || {
        let mut sig = 0;
        unsafe { libc::sigwait(&set, &mut sig) };
        for tx in engines {
            let _ = tx.send(engine::Event::Quit);
        }
    });
}

fn render_once(cfg: &Config, out: &std::path::Path) {
    use pv360_core::render::{Canvas, Codec, Overlay, Scene};
    let mut sensors = pv360_core::sensors::Sensors::new();
    let mut scene = Scene::new(cfg);
    sensors.sample(&scene.needs.sensors);
    std::thread::sleep(std::time::Duration::from_millis(300));
    sensors.sample(&scene.needs.sensors);
    for _ in 0..30 {
        sensors.record_history(&scene.needs.graphs);
    }
    let now = chrono::Local::now();
    let (w, h) = cfg.canvas();
    let mut cv = Canvas::new(w, h);
    let mut base = false;
    if cfg.background.kind == pv360_core::config::BackgroundKind::Media
        && let Ok(p) = pv360_core::media::MediaPack::open(&paths::media_file(cfg.display, &cfg.background.media))
    {
        base = p.decode(0, &mut cv, &mut Vec::new()).is_ok();
    }
    scene.prepare(cfg, &sensors.readings, &sensors, &now);
    let t = std::time::Instant::now();
    scene.draw(cfg, &mut cv, base, &sensors, &now, Overlay::default());
    let draw = t.elapsed();
    // The file is for looking at, so it isn't turned the way the panel wants it.
    let format = cfg.jpeg_format(None);
    let t = std::time::Instant::now();
    let mut codec = Codec::default();
    let jpeg = codec.encode(&cv, 0, 100, &format);
    let enc = t.elapsed();
    std::fs::write(out, &jpeg).expect("write");
    // Steady state: caches warm, as in the running daemon.
    let n = 50;
    let t = std::time::Instant::now();
    for _ in 0..n {
        scene.draw(cfg, &mut cv, base, &sensors, &now, Overlay::default());
    }
    let warm_draw = t.elapsed() / n;
    let turn = cfg.display.wire_rotation(cfg.rotation);
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(codec.encode(&cv, turn, 100, &format));
    }
    let warm_enc = t.elapsed() / n;
    println!("{} ({} bytes) first: draw {:.2?}, encode {:.2?} | warm: draw {:.2?}, encode {:.2?}", out.display(), jpeg.len(), draw, enc, warm_draw, warm_enc);
}
