//! Daemon ↔ client protocol: one JSON object per line over a Unix socket.

use crate::config::Config;
use crate::sensors::SensorInfo;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    GetConfig,
    /// Replace the whole config. `save = false` applies it live without
    /// writing to disk (used while dragging in the editor).
    SetConfig {
        config: Box<Config>,
        #[serde(default = "yes")]
        save: bool,
    },
    /// The last frame sent to the panel.
    Preview,
    /// Every sensor on this machine with its current value.
    Sensors,
    /// Re-open media packs (after an import replaced a file).
    ReloadMedia,
    /// Force a reconnect to the panel.
    Reconnect,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    pub connected: bool,
    pub model: Option<String>,
    pub pm: Option<u8>,
    pub sub: Option<u8>,
    pub dry_run: bool,
    /// Frames per second actually pushed to the panel (incl. keepalives).
    pub fps: f32,
    pub frames_sent: u64,
    pub last_frame_bytes: u32,
    /// Daemon CPU usage (percent of one core) and resident memory.
    pub cpu_percent: f32,
    pub rss_kb: u64,
    pub last_error: Option<String>,
    pub uptime_s: u64,
    pub night_active: bool,
    pub alert_active: bool,
    pub media_frames: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error {
        message: String,
    },
    Status {
        status: Status,
    },
    Config {
        config: Box<Config>,
    },
    /// Base64 JPEG exactly as sent (already rotated by `rotation` degrees).
    Preview {
        jpeg_b64: String,
        rotation: u16,
        seq: u64,
    },
    Sensors {
        list: Vec<SensorInfo>,
    },
}

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    line: String,
}

impl Client {
    pub fn connect() -> std::io::Result<Client> {
        let s = UnixStream::connect(crate::paths::socket_path())?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(Client { reader: BufReader::new(s.try_clone()?), writer: s, line: String::new() })
    }

    pub fn request(&mut self, req: &Request) -> Result<Response, String> {
        let mut msg = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        msg.push(b'\n');
        self.writer.write_all(&msg).map_err(|e| format!("daemon write: {e}"))?;
        self.line.clear();
        let n = self.reader.read_line(&mut self.line).map_err(|e| format!("daemon read: {e}"))?;
        if n == 0 {
            return Err("daemon closed the connection".into());
        }
        serde_json::from_str(&self.line).map_err(|e| format!("bad reply: {e}"))
    }
}

/// One-shot request helper for the CLI.
pub fn call(req: &Request) -> Result<Response, String> {
    let mut c = Client::connect().map_err(|e| {
        format!("cannot reach pv360d at {} ({e}). Is the daemon running? Try: systemctl --user start pv360d", crate::paths::socket_path().display())
    })?;
    match c.request(req)? {
        Response::Error { message } => Err(message),
        r => Ok(r),
    }
}
