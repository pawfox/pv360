//! pv360d — background service that keeps the Thermalright Peerless Vision
//! 360 LCD fed with frames. Run it as a systemd user service; control it with
//! `pv360` (GUI or CLI).

mod engine;
mod server;
mod usb;

use pv360_core::config::Config;
use pv360_core::paths;
use std::path::PathBuf;
use std::sync::Arc;

const HELP: &str = "pv360d — Thermalright Peerless Vision 360 LCD daemon

USAGE: pv360d [OPTIONS]

OPTIONS:
  --dry-run <DIR>   Don't touch USB; write each new frame to DIR/frame.jpg
  --once <FILE>     Render a single frame of the current config to FILE and exit
  --preset <NAME>   With --once: render a built-in layout instead
  -v, --verbose     Debug logging (or set RUST_LOG)
  -h, --help        This help
";

fn main() {
    let mut dry_run: Option<PathBuf> = None;
    let mut once: Option<PathBuf> = None;
    let mut verbose = false;
    let mut preset: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dry-run" => dry_run = Some(args.next().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))),
            "--once" => once = args.next().map(PathBuf::from),
            "--preset" => preset = args.next(),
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

    let mut cfg = Config::load_or_default(&paths::config_file());
    if let Some(p) = &preset
        && !pv360_core::presets::apply(&mut cfg, p)
    {
        eprintln!("unknown preset {p:?}; choose one of {:?}", pv360_core::presets::NAMES);
        std::process::exit(2);
    }

    if let Some(out) = once {
        render_once(&cfg, &out);
        return;
    }

    if let Some(d) = &dry_run {
        let _ = std::fs::create_dir_all(d);
        log::info!("dry run: frames go to {}", d.join("frame.jpg").display());
    }

    let shared = Arc::new(engine::Shared::new(cfg));
    let (tx, rx) = std::sync::mpsc::channel();
    quit_on_signal(tx.clone());
    if let Err(e) = server::spawn(shared.clone(), tx) {
        log::error!("{e}");
        std::process::exit(1);
    }
    engine::Engine::new(shared, rx, dry_run).run();
}

/// Turn SIGTERM/SIGINT into an engine event. Being killed mid-frame would leave
/// the panel waiting for the rest of it. Call before starting other threads so
/// they inherit the signal mask.
fn quit_on_signal(tx: std::sync::mpsc::Sender<engine::Event>) {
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
        let _ = tx.send(engine::Event::Quit);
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
    let mut cv = Canvas::new(pv360_core::WIDTH as usize, pv360_core::HEIGHT as usize);
    let mut base = false;
    if cfg.background.kind == pv360_core::config::BackgroundKind::Media
        && let Ok(p) = pv360_core::media::MediaPack::open(&paths::media_file(&cfg.background.media))
    {
        base = pv360_core::render::codec::decode_into(p.frame(0), &mut cv.px, 480, 480).is_ok();
    }
    scene.prepare(cfg, &sensors.readings, &sensors, &now);
    let t = std::time::Instant::now();
    scene.draw(cfg, &mut cv, base, &sensors, &now, Overlay::default());
    let draw = t.elapsed();
    let t = std::time::Instant::now();
    let mut codec = Codec::default();
    let jpeg = codec.encode(&cv, 0, 100, cfg.jpeg_quality);
    let enc = t.elapsed();
    std::fs::write(out, &jpeg).expect("write");
    // Steady state: caches warm, as in the running daemon.
    let n = 50;
    let t = std::time::Instant::now();
    for _ in 0..n {
        scene.draw(cfg, &mut cv, base, &sensors, &now, Overlay::default());
    }
    let warm_draw = t.elapsed() / n;
    let t = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(codec.encode(&cv, 0, 100, cfg.jpeg_quality));
    }
    let warm_enc = t.elapsed() / n;
    println!("{} ({} bytes) first: draw {:.2?}, encode {:.2?} | warm: draw {:.2?}, encode {:.2?}", out.display(), jpeg.len(), draw, enc, warm_draw, warm_enc);
}
