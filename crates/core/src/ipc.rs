//! Daemon ↔ client protocol: one JSON object per line over a Unix socket.

use crate::Display;
use crate::config::Config;
use crate::sensors::SensorInfo;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Requests are about the cooler unless they come wrapped in `Screen`.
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
    /// The same for the YEAH MAGIC screen. It is a command of its own so that a
    /// daemon too old to know the screen refuses it, instead of taking the
    /// request for the cooler's.
    Screen {
        request: Box<Request>,
    },
}

impl Request {
    /// Address this request to `display`.
    pub fn to(self, display: Display) -> Request {
        match display {
            Display::Cooler => self,
            Display::Screen => Request::Screen { request: Box::new(self) },
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    pub connected: bool,
    pub model: Option<String>,
    /// The cooler's model numbers.
    pub pm: Option<u8>,
    pub sub: Option<u8>,
    /// The screen's USB id and firmware version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    /// It is off, and not just black: its USB port is switched off. `connected` is
    /// false then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dark: bool,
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

/// What to say when the daemon is from before there was a screen.
const OUTDATED: &str = "the running pv360d is an older version that doesn't know the screen. Restart it: systemctl --user restart pv360d";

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
        match serde_json::from_str(&self.line).map_err(|e| format!("bad reply: {e}"))? {
            Response::Error { message } if message.contains("unknown variant `screen`") => Ok(Response::Error { message: OUTDATED.into() }),
            r => Ok(r),
        }
    }
}

/// One-shot request helper for the CLI.
pub fn call(display: Display, req: Request) -> Result<Response, String> {
    let mut c = Client::connect().map_err(|e| {
        format!("cannot reach pv360d at {} ({e}). Is the daemon running? Try: systemctl --user start pv360d", crate::paths::socket_path().display())
    })?;
    match c.request(&req.to(display))? {
        Response::Error { message } => Err(message),
        r => Ok(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_for_the_cooler_look_as_they_always_did() {
        let json = |r: Request| serde_json::to_string(&r).unwrap();
        assert_eq!(json(Request::Status.to(Display::Cooler)), r#"{"cmd":"status"}"#);
        assert_eq!(json(Request::Status.to(Display::Screen)), r#"{"cmd":"screen","request":{"cmd":"status"}}"#);
        // Replies from a daemon that doesn't know the newer fields still parse.
        let mut old = serde_json::to_value(Status::default()).unwrap();
        assert!(old.as_object_mut().unwrap().remove("firmware").is_none(), "unset fields are left out");
        serde_json::from_value::<Status>(old).unwrap();
    }

    #[test]
    fn a_whole_config_survives_the_trip() {
        let config = Config::default_for(Display::Screen);
        let line = serde_json::to_string(&Request::SetConfig { config: Box::new(config.clone()), save: false }.to(Display::Screen)).unwrap();
        let Request::Screen { request } = serde_json::from_str(&line).unwrap() else { panic!("{line}") };
        let Request::SetConfig { config: back, save: false } = *request else { panic!("{request:?}") };
        assert_eq!(*back, config);
    }
}
