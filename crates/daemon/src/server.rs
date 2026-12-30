//! Unix-socket server: one thread per client, JSON lines. One socket serves both
//! displays; each request goes to the engine it is addressed to.

use crate::engine::{Event, Shared, config_mtime};
use base64::Engine as _;
use pv360_core::ipc::{Request, Response};
use pv360_core::{Display, paths};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The server's end of an engine.
pub struct Link {
    pub shared: Arc<Shared>,
    pub tx: Sender<Event>,
}

pub fn spawn(links: Vec<Link>) -> std::io::Result<()> {
    let path = paths::socket_path();
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, format!("another pv360d is already running ({})", path.display())));
        }
        let _ = std::fs::remove_file(&path);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let listener = UnixListener::bind(&path)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    log::info!("listening on {}", path.display());
    let links: Arc<[Link]> = links.into();
    let cpu = Arc::new(Mutex::new(CpuMeter::default()));
    std::thread::Builder::new().name("ipc".into()).stack_size(256 * 1024).spawn(move || {
        for conn in listener.incoming().flatten() {
            let (links, cpu) = (links.clone(), cpu.clone());
            let _ = std::thread::Builder::new().name("client".into()).stack_size(256 * 1024).spawn(move || {
                if let Err(e) = serve(conn, &links, &cpu) {
                    log::debug!("client: {e}");
                }
            });
        }
    })?;
    Ok(())
}

fn serve(conn: UnixStream, links: &[Link], cpu: &Mutex<CpuMeter>) -> std::io::Result<()> {
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut writer = conn;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req) => route(req, links, cpu),
            Err(e) => Response::Error { message: format!("bad request: {e}") },
        };
        let mut out = serde_json::to_vec(&resp).unwrap_or_default();
        out.push(b'\n');
        writer.write_all(&out)?;
    }
}

fn route(req: Request, links: &[Link], cpu: &Mutex<CpuMeter>) -> Response {
    let (display, req) = match req {
        Request::Screen { request } => (Display::Screen, *request),
        r => (Display::Cooler, r),
    };
    match links.iter().find(|l| l.shared.display == display) {
        Some(l) => handle(req, l, cpu),
        None => Response::Error { message: format!("this pv360d was started without the {display}") },
    }
}

fn handle(req: Request, Link { shared, tx }: &Link, cpu: &Mutex<CpuMeter>) -> Response {
    let display = shared.display;
    match req {
        Request::Ping => Response::Ok,
        Request::Status => {
            let mut s = shared.status.lock().unwrap().clone();
            let (pct, rss) = cpu.lock().unwrap().sample();
            s.cpu_percent = pct;
            s.rss_kb = rss;
            Response::Status { status: s }
        }
        Request::GetConfig => Response::Config { config: Box::new(shared.config.lock().unwrap().clone()) },
        Request::SetConfig { mut config, save } => {
            if config.display != display {
                return Response::Error { message: format!("these settings are for the {}, not the {display}", config.display) };
            }
            config.sanitize();
            if save {
                if let Err(e) = config.save(&paths::config_file(display)) {
                    return Response::Error { message: e };
                }
                *shared.config_mtime.lock().unwrap() = config_mtime(display);
            }
            *shared.config.lock().unwrap() = *config;
            let _ = tx.send(Event::ConfigChanged);
            Response::Ok
        }
        Request::Preview => {
            let (jpeg, rotation, seq) = shared.preview.lock().unwrap().clone();
            Response::Preview { jpeg_b64: base64::engine::general_purpose::STANDARD.encode(jpeg.as_slice()), rotation, seq }
        }
        Request::Sensors => {
            let first = shared.sensors.lock().unwrap().is_empty();
            *shared.sensors_wanted_until.lock().unwrap() = Instant::now() + Duration::from_secs(4);
            if first {
                let _ = tx.send(Event::SensorsWanted);
                std::thread::sleep(Duration::from_millis(150));
            }
            Response::Sensors { list: shared.sensors.lock().unwrap().clone() }
        }
        Request::ReloadMedia => {
            let _ = tx.send(Event::ReloadMedia);
            Response::Ok
        }
        Request::Reconnect => {
            let _ = tx.send(Event::Reconnect);
            Response::Ok
        }
        Request::Screen { .. } => Response::Error { message: "bad request: a screen request inside another".into() },
    }
}

/// Our own CPU time and resident memory, from /proc/self.
#[derive(Default)]
struct CpuMeter {
    prev: Option<(Instant, u64)>,
    last_pct: f32,
}

impl CpuMeter {
    fn sample(&mut self) -> (f32, u64) {
        let ticks = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| {
                let rest = s.rsplit_once(')')?.1;
                let f: Vec<&str> = rest.split_whitespace().collect();
                Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
            })
            .unwrap_or(0);
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f32;
        let now = Instant::now();
        if let Some((t, p)) = self.prev {
            let dt = now.duration_since(t).as_secs_f32();
            if dt >= 0.5 {
                self.last_pct = (ticks.saturating_sub(p)) as f32 / hz / dt * 100.0;
                self.prev = Some((now, ticks));
            }
        } else {
            self.prev = Some((now, ticks));
        }
        let rss = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok()).unwrap_or(0)
            * (unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64)
            / 1024;
        (self.last_pct, rss)
    }
}
