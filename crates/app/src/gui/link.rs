//! Background thread that talks to pv360d so the UI never blocks on IPC.

use pv360_core::config::Config;
use pv360_core::ipc::{Client, Request, Response, Status};
use pv360_core::paths;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum Cmd {
    /// Push config; `save` writes it to disk.
    Config(Box<Config>, bool),
    ReloadMedia,
    Reconnect,
}

#[derive(Default)]
pub struct LinkState {
    pub daemon_up: bool,
    pub status: Option<Status>,
    /// Config the daemon had when we first connected.
    pub initial_config: Option<Config>,
    pub last_error: Option<String>,
}

pub struct Link {
    pub state: Arc<Mutex<LinkState>>,
    tx: Sender<Cmd>,
}

impl Link {
    pub fn start(ctx: eframe::egui::Context) -> Link {
        let state = Arc::new(Mutex::new(LinkState::default()));
        let (tx, rx) = channel();
        let st = state.clone();
        std::thread::Builder::new().name("pv360-link".into()).spawn(move || worker(st, rx, ctx)).expect("spawn link thread");
        Link { state, tx }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

fn worker(state: Arc<Mutex<LinkState>>, rx: Receiver<Cmd>, ctx: eframe::egui::Context) {
    let mut client: Option<Client> = None;
    let mut next_poll = Instant::now();
    loop {
        let wait = next_poll.saturating_duration_since(Instant::now());
        let cmd = match rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Only the newest config matters; drop stale ones queued behind it.
        let mut cmd = cmd;
        if matches!(cmd, Some(Cmd::Config(..))) {
            while let Ok(next) = rx.try_recv() {
                match next {
                    Cmd::Config(c, save) => {
                        let prev_save = matches!(cmd, Some(Cmd::Config(_, true)));
                        cmd = Some(Cmd::Config(c, save || prev_save));
                    }
                    other => {
                        handle(&mut client, &state, other);
                    }
                }
            }
        }
        if let Some(c) = cmd {
            handle(&mut client, &state, c);
            continue;
        }
        next_poll = Instant::now() + Duration::from_millis(1000);
        if client.is_none() {
            client = Client::connect().ok();
            if let Some(c) = client.as_mut()
                && let Ok(Response::Config { config }) = c.request(&Request::GetConfig)
            {
                state.lock().unwrap().initial_config = Some(*config);
            }
        }
        let status = client.as_mut().and_then(|c| match c.request(&Request::Status) {
            Ok(Response::Status { status }) => Some(status),
            _ => None,
        });
        if status.is_none() {
            client = None;
        }
        let mut s = state.lock().unwrap();
        let changed = s.daemon_up != status.is_some() || s.status.as_ref().map(|x| x.frames_sent) != status.as_ref().map(|x| x.frames_sent);
        s.daemon_up = status.is_some();
        s.status = status;
        drop(s);
        if changed {
            ctx.request_repaint();
        }
    }
}

fn handle(client: &mut Option<Client>, state: &Mutex<LinkState>, cmd: Cmd) {
    if client.is_none() {
        *client = Client::connect().ok();
    }
    let req = match cmd {
        Cmd::Config(cfg, save) => {
            if client.is_none() {
                // No daemon: write the file; the daemon picks it up when it starts.
                if save && let Err(e) = cfg.save(&paths::config_file()) {
                    state.lock().unwrap().last_error = Some(e);
                }
                return;
            }
            Request::SetConfig { config: cfg, save }
        }
        Cmd::ReloadMedia => Request::ReloadMedia,
        Cmd::Reconnect => Request::Reconnect,
    };
    if let Some(c) = client.as_mut() {
        match c.request(&req) {
            Ok(Response::Error { message }) => state.lock().unwrap().last_error = Some(message),
            Ok(_) => {}
            Err(e) => {
                state.lock().unwrap().last_error = Some(e);
                *client = None;
            }
        }
    }
}
