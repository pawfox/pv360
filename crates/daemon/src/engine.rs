//! The frame loop. Sleeps until the next thing that can change the picture
//! (a clock tick, a sensor sample, a GIF frame, a keepalive) and does the
//! least work possible when it wakes:
//!
//! * unchanged content → nothing is drawn or encoded; the cached JPEG is re-sent
//! * GIF/video with no overlay → stored JPEG frames are sent as-is
//! * otherwise → draw + encode one frame (~3–5 ms)

use crate::usb::Panel;
use chrono::{Local, Timelike};
use pv360_core::config::{BackgroundKind, Config, NightAction};
use pv360_core::ipc::Status;
use pv360_core::media::MediaPack;
use pv360_core::render::{Canvas, Codec, Overlay, Scene, codec};
use pv360_core::sensors::{SensorInfo, Sensors};
use pv360_core::{HEIGHT, WIDTH, paths};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub enum Event {
    /// Stop once the current frame is complete.
    Quit,
    ConfigChanged,
    ReloadMedia,
    Reconnect,
    SensorsWanted,
}

/// State shared with the IPC threads.
pub struct Shared {
    pub config: Mutex<Config>,
    pub status: Mutex<Status>,
    /// (jpeg, rotation, sequence number)
    pub preview: Mutex<(Arc<Vec<u8>>, u16, u64)>,
    pub sensors: Mutex<Vec<SensorInfo>>,
    pub sensors_wanted_until: Mutex<Instant>,
    /// mtime of the config file as last written/read by us.
    pub config_mtime: Mutex<Option<SystemTime>>,
}

impl Shared {
    pub fn new(cfg: Config) -> Shared {
        Shared {
            config: Mutex::new(cfg),
            status: Mutex::new(Status { version: env!("CARGO_PKG_VERSION").into(), ..Status::default() }),
            preview: Mutex::new((Arc::new(Vec::new()), 0, 0)),
            sensors: Mutex::new(Vec::new()),
            sensors_wanted_until: Mutex::new(Instant::now()),
            config_mtime: Mutex::new(config_mtime()),
        }
    }
}

pub fn config_mtime() -> Option<SystemTime> {
    std::fs::metadata(paths::config_file()).and_then(|m| m.modified()).ok()
}

/// Milliseconds until the next multiple of `period_ms` of wall-clock time.
fn ms_to_boundary(period_ms: u64) -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    // +2 ms so we land just after the boundary, never just before it.
    period_ms - (now % period_ms) + 2
}

fn parse_hm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn night_active(cfg: &Config) -> bool {
    if !cfg.night.enabled {
        return false;
    }
    let (Some(a), Some(b)) = (parse_hm(&cfg.night.start), parse_hm(&cfg.night.end)) else { return false };
    let now = Local::now();
    let t = now.hour() * 60 + now.minute();
    if a <= b { t >= a && t < b } else { t >= a || t < b }
}

/// Memory allowed for re-encoded media frames (brightness/rotation applied).
const PREPARED_BUDGET: usize = 24 << 20;

pub struct Engine {
    shared: Arc<Shared>,
    rx: Receiver<Event>,
    dry_run: Option<PathBuf>,
    cfg: Config,
    scene: Scene,
    sensors: Sensors,
    codec: Codec,
    canvas: Canvas,
    panel: Option<Panel>,
    next_connect: Instant,
    media: Option<(String, MediaPack)>,
    media_idx: usize,
    next_media: Instant,
    /// Decoded pixels of a single-frame media background (decoded once).
    still: Option<Vec<u8>>,
    /// Re-encoded media frames for rotation/brightness without overlays.
    prepared: Vec<Option<Arc<Vec<u8>>>>,
    prepared_key: u64,
    prepared_bytes: usize,
    black: Option<Arc<Vec<u8>>>,
    last_jpeg: Option<Arc<Vec<u8>>>,
    last_key: Option<u64>,
    last_send: Instant,
    next_sample: Instant,
    alert_on: bool,
    sends: VecDeque<Instant>,
    frames_sent: u64,
    seq: u64,
    last_error: Option<String>,
    started: Instant,
    next_config_check: Instant,
}

impl Engine {
    pub fn new(shared: Arc<Shared>, rx: Receiver<Event>, dry_run: Option<PathBuf>) -> Engine {
        let cfg = shared.config.lock().unwrap().clone();
        let now = Instant::now();
        let mut e = Engine {
            scene: Scene::new(&cfg),
            cfg,
            shared,
            rx,
            dry_run,
            sensors: Sensors::new(),
            codec: Codec::default(),
            canvas: Canvas::new(WIDTH as usize, HEIGHT as usize),
            panel: None,
            next_connect: now,
            media: None,
            media_idx: 0,
            next_media: now,
            still: None,
            prepared: Vec::new(),
            prepared_key: 0,
            prepared_bytes: 0,
            black: None,
            last_jpeg: None,
            last_key: None,
            last_send: now - Duration::from_secs(10),
            next_sample: now,
            alert_on: false,
            sends: VecDeque::new(),
            frames_sent: 0,
            seq: 0,
            last_error: None,
            started: now,
            next_config_check: now + Duration::from_secs(2),
        };
        e.load_media(false);
        e
    }

    fn set_error(&mut self, e: Option<String>) {
        if e != self.last_error {
            if let Some(msg) = &e {
                log::warn!("{msg}");
            }
            self.last_error = e;
        }
    }

    fn load_media(&mut self, force: bool) {
        self.still = None;
        self.prepared.clear();
        self.prepared_bytes = 0;
        if self.cfg.background.kind != BackgroundKind::Media || self.cfg.background.media.is_empty() {
            self.media = None;
            return;
        }
        let name = self.cfg.background.media.clone();
        if !force && self.media.as_ref().is_some_and(|(n, _)| *n == name) {
            return;
        }
        match MediaPack::open(&paths::media_file(&name)) {
            Ok(p) => {
                log::info!("media '{name}': {} frame(s)", p.len());
                self.media_idx = 0;
                self.next_media = Instant::now();
                self.media = Some((name, p));
            }
            Err(e) => {
                self.set_error(Some(format!("media '{name}': {e}")));
                self.media = None;
            }
        }
    }

    fn apply_config(&mut self) {
        let new = self.shared.config.lock().unwrap().clone();
        let media_changed = new.background.kind != self.cfg.background.kind || new.background.media != self.cfg.background.media;
        let interval_changed = new.sensor_interval_ms != self.cfg.sensor_interval_ms;
        self.cfg = new;
        self.scene.compile(&self.cfg);
        if media_changed {
            self.load_media(false);
        }
        self.prepared.clear();
        self.prepared_bytes = 0;
        if interval_changed {
            self.next_sample = Instant::now();
        }
        // Make sure newly referenced sensors have values before drawing.
        self.sensors.sample(&self.scene.needs.sensors);
        self.last_key = None;
    }

    pub fn run(mut self) -> ! {
        self.update_status(false);
        loop {
            self.step();
            let wait = self.next_deadline().saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(wait) {
                Ok(ev) => {
                    self.handle(ev);
                    // Coalesce bursts (e.g. dragging a widget in the editor).
                    while let Ok(ev) = self.rx.try_recv() {
                        self.handle(ev);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
            }
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            // Handled between frames, so the panel never sees half of one.
            Event::Quit => std::process::exit(0),
            Event::ConfigChanged => self.apply_config(),
            Event::ReloadMedia => {
                self.load_media(true);
                self.last_key = None;
            }
            Event::Reconnect => {
                self.panel = None;
                self.next_connect = Instant::now();
            }
            Event::SensorsWanted => self.publish_sensors(),
        }
    }

    fn publish_sensors(&mut self) {
        let list = self.sensors.list_all();
        *self.shared.sensors.lock().unwrap() = list;
    }

    fn offline(&self) -> bool {
        self.panel.is_none() && self.dry_run.is_none()
    }

    fn next_deadline(&self) -> Instant {
        let now = Instant::now();
        if self.offline() {
            let mut d = self.next_connect.min(self.next_config_check);
            if *self.shared.sensors_wanted_until.lock().unwrap() > now {
                d = d.min(self.next_sample);
            }
            return d.max(now + Duration::from_millis(1));
        }
        let mut d = self.next_sample.min(self.last_send + Duration::from_millis(self.cfg.keepalive_ms as u64));
        if let Some(step) = self.scene.needs.time_step {
            d = d.min(now + Duration::from_millis(ms_to_boundary(step as u64 * 1000)));
        }
        if self.media.as_ref().is_some_and(|(_, p)| p.len() > 1) && self.content_on() {
            d = d.min(self.next_media);
        }
        if self.alert_on && self.cfg.alert.pulse {
            d = d.min(now + Duration::from_millis(80));
        }
        d = d.min(self.next_config_check);
        d.max(now + Duration::from_millis(1))
    }

    fn content_on(&self) -> bool {
        self.cfg.screen_on && !(night_active(&self.cfg) && self.cfg.night.action == NightAction::Off)
    }

    fn step(&mut self) {
        let now = Instant::now();

        if now >= self.next_config_check {
            self.next_config_check = now + Duration::from_secs(2);
            self.check_config_file();
        }

        // Connect / reconnect.
        if self.offline() && now >= self.next_connect {
            match Panel::open() {
                Ok(p) => {
                    self.panel = Some(p);
                    self.set_error(None);
                    self.last_key = None;
                }
                Err(e) => {
                    self.set_error(Some(e));
                    self.next_connect = now + Duration::from_secs(2);
                }
            }
        }

        // Sensors.
        let wanted_all = *self.shared.sensors_wanted_until.lock().unwrap() > now;
        if self.offline() {
            // No cooler: draw nothing, only keep the editor's sensor list fresh.
            if wanted_all && now >= self.next_sample {
                self.next_sample = now + Duration::from_secs(1);
                self.publish_sensors();
            }
            self.update_status(night_active(&self.cfg));
            return;
        }
        if now >= self.next_sample {
            let interval = self.cfg.sensor_interval_ms as u64;
            self.next_sample = now + Duration::from_millis(ms_to_boundary(interval.max(250)));
            if wanted_all {
                self.publish_sensors();
            } else {
                self.sensors.sample(&self.scene.needs.sensors);
            }
            if !self.scene.needs.graphs.is_empty() {
                self.sensors.record_history(&self.scene.needs.graphs);
            }
        }

        // Alert with 2-unit hysteresis so it doesn't flicker at the threshold.
        let a = &self.cfg.alert;
        self.alert_on = a.enabled
            && self.sensors.readings.value(&a.sensor).is_some_and(|v| {
                let v = v as f32;
                if self.alert_on { v >= a.threshold - 2.0 } else { v >= a.threshold }
            });

        // Advance animated media.
        let animated = self.media.as_ref().is_some_and(|(_, p)| p.len() > 1);
        if animated && now >= self.next_media {
            let (_, p) = self.media.as_ref().unwrap();
            self.media_idx = (self.media_idx + 1) % p.len();
            let min_ms = 1000.0 / self.cfg.max_fps as f32;
            let ms = (p.delay_ms(self.media_idx) as f32 / self.cfg.background.speed).max(min_ms);
            // Stay on schedule, but don't try to catch up after a stall.
            self.next_media = (self.next_media + Duration::from_micros((ms * 1000.0) as u64)).max(now);
        }

        let night = night_active(&self.cfg);
        let brightness =
            if night && self.cfg.night.action == NightAction::Dim { self.cfg.brightness.min(self.cfg.night.brightness) } else { self.cfg.brightness };
        let frame = self.produce(night, brightness);
        match frame {
            Some(f) => self.send(f),
            None => {
                if now.duration_since(self.last_send) >= Duration::from_millis(self.cfg.keepalive_ms as u64)
                    && let Some(f) = self.last_jpeg.clone()
                {
                    self.send(f);
                }
            }
        }
        self.update_status(night);
    }

    /// Returns a new frame if the picture changed, None if the last one still applies.
    fn produce(&mut self, night: bool, brightness: u8) -> Option<Arc<Vec<u8>>> {
        let off = !self.content_on();
        let now_l = Local::now();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        off.hash(&mut h);
        if off {
            if self.last_key == Some(h.finish()) {
                return None;
            }
            self.last_key = Some(h.finish());
            let b = self.black.get_or_insert_with(|| {
                let cv = Canvas::new(WIDTH as usize, HEIGHT as usize);
                Arc::new(Codec::default().encode(&cv, 0, 100, 80))
            });
            return Some(b.clone());
        }
        let scene_key = self.scene.prepare(&self.cfg, &self.sensors.readings, &self.sensors, &now_l);
        let alert_level = if self.alert_on {
            if self.cfg.alert.pulse {
                let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f32;
                let s = 0.5 + 0.5 * (ms / 1300.0 * std::f32::consts::TAU).sin();
                ((0.35 + 0.65 * s) * 16.0).round() / 16.0
            } else {
                1.0
            }
        } else {
            0.0
        };
        let media_frame = self.media.as_ref().map(|(_, p)| self.media_idx % p.len());
        (scene_key, media_frame, alert_level.to_bits(), brightness, self.cfg.rotation, night).hash(&mut h);
        let key = h.finish();
        if self.last_key == Some(key) {
            return None;
        }
        self.last_key = Some(key);

        let rot = self.cfg.rotation;
        let q = self.cfg.jpeg_quality;
        let has_widgets = self.scene.has_widgets(&self.cfg);
        let overlay = Overlay { alert: alert_level, alert_color: self.cfg.alert.color };

        if let Some((_, pack)) = &self.media {
            let idx = self.media_idx % pack.len();
            // Fast path: media alone needs no drawing at all.
            if !has_widgets && alert_level == 0.0 && self.cfg.background.dim == 0 {
                if rot == 0 && brightness == 100 {
                    return Some(Arc::new(pack.frame(idx).to_vec()));
                }
                let pk = {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (rot, brightness, q).hash(&mut h);
                    h.finish()
                };
                if pk != self.prepared_key || self.prepared.len() != pack.len() {
                    self.prepared = vec![None; pack.len()];
                    self.prepared_key = pk;
                    self.prepared_bytes = 0;
                }
                // Keep re-encoded frames (up to a memory budget) so later loops cost nothing.
                if let Some(f) = self.prepared[idx].clone() {
                    return Some(f);
                }
                if codec::decode_into(pack.frame(idx), &mut self.canvas.px, WIDTH as usize, HEIGHT as usize).is_err() {
                    return None;
                }
                let f = Arc::new(self.codec.encode(&self.canvas, rot, brightness, q));
                if self.prepared_bytes + f.len() <= PREPARED_BUDGET {
                    self.prepared_bytes += f.len();
                    self.prepared[idx] = Some(f.clone());
                }
                return Some(f);
            }
            // Overlay path: decode the frame under the widgets.
            let ok = if pack.len() == 1 {
                if self.still.is_none() {
                    let mut px = vec![0; (WIDTH * HEIGHT * 3) as usize];
                    if codec::decode_into(pack.frame(0), &mut px, WIDTH as usize, HEIGHT as usize).is_ok() {
                        self.still = Some(px);
                    }
                }
                match &self.still {
                    Some(px) => {
                        self.canvas.px.copy_from_slice(px);
                        true
                    }
                    None => false,
                }
            } else {
                codec::decode_into(pack.frame(idx), &mut self.canvas.px, WIDTH as usize, HEIGHT as usize).is_ok()
            };
            self.scene.draw(&self.cfg, &mut self.canvas, ok, &self.sensors, &now_l, overlay);
        } else {
            self.scene.draw(&self.cfg, &mut self.canvas, false, &self.sensors, &now_l, overlay);
        }
        Some(Arc::new(self.codec.encode(&self.canvas, rot, brightness, q)))
    }

    fn send(&mut self, jpeg: Arc<Vec<u8>>) {
        let now = Instant::now();
        self.last_send = now;
        let fresh = self.last_jpeg.as_ref().is_none_or(|l| !Arc::ptr_eq(l, &jpeg));
        if let Some(dir) = &self.dry_run {
            if fresh {
                let _ = paths::write_atomic(&dir.join("frame.jpg"), &jpeg);
            }
        } else if let Some(p) = self.panel.as_mut()
            && let Err(e) = p.send(&jpeg)
        {
            self.panel = None;
            self.next_connect = now + Duration::from_millis(if crate::usb::present() { 500 } else { 2000 });
            self.set_error(Some(format!("panel lost: {e}")));
            self.last_key = None;
        }
        self.frames_sent += 1;
        self.sends.push_back(now);
        while self.sends.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(2)) {
            self.sends.pop_front();
        }
        if fresh {
            self.seq += 1;
            *self.shared.preview.lock().unwrap() = (jpeg.clone(), self.cfg.rotation, self.seq);
        }
        self.last_jpeg = Some(jpeg);
    }

    fn check_config_file(&mut self) {
        let m = config_mtime();
        let mut known = self.shared.config_mtime.lock().unwrap();
        if m.is_some() && m != *known {
            *known = m;
            drop(known);
            match Config::load(&paths::config_file()) {
                Ok(c) => {
                    log::info!("config file changed on disk, reloading");
                    *self.shared.config.lock().unwrap() = c;
                    self.apply_config();
                }
                Err(e) => self.set_error(Some(e)),
            }
        }
    }

    fn update_status(&mut self, night: bool) {
        let mut s = self.shared.status.lock().unwrap();
        s.version = env!("CARGO_PKG_VERSION").into();
        s.connected = self.panel.is_some();
        s.model = self.panel.as_ref().map(|p| p.info.model_name().to_string());
        s.pm = self.panel.as_ref().map(|p| p.info.pm);
        s.sub = self.panel.as_ref().map(|p| p.info.sub);
        s.dry_run = self.dry_run.is_some();
        s.fps = if self.sends.len() > 1 {
            let span = self.sends.back().unwrap().duration_since(*self.sends.front().unwrap()).as_secs_f32();
            if span > 0.0 { (self.sends.len() - 1) as f32 / span } else { 0.0 }
        } else {
            0.0
        };
        s.frames_sent = self.frames_sent;
        s.last_frame_bytes = self.last_jpeg.as_ref().map_or(0, |j| j.len() as u32);
        s.last_error = self.last_error.clone();
        s.uptime_s = self.started.elapsed().as_secs();
        s.night_active = night;
        s.alert_active = self.alert_on;
        s.media_frames = self.media.as_ref().map_or(0, |(_, p)| p.len());
    }
}
