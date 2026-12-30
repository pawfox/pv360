//! The frame loop. Each display has an engine of its own, on its own thread, with
//! its own settings, sensors and connection; they share nothing.
//!
//! An engine sleeps until the next thing that can change the picture (a clock
//! tick, a sensor sample, a GIF frame, a keepalive) and does the least work
//! possible when it wakes:
//!
//! * unchanged content → nothing is drawn or encoded; the cached JPEG is re-sent
//! * GIF/video with no overlay → stored JPEG frames are sent as-is
//! * otherwise → draw + encode one frame (~3–5 ms)

use crate::panel::{self, Panel};
use crate::port::Port;
use chrono::{Local, Timelike};
use pv360_core::config::{BackgroundKind, Config, NightAction};
use pv360_core::ipc::Status;
use pv360_core::media::MediaPack;
use pv360_core::render::{Canvas, Codec, JpegFormat, Overlay, Scene};
use pv360_core::sensors::{SensorInfo, Sensors};
use pv360_core::{Display, paths};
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

/// One display's state, shared between its engine and the IPC threads.
pub struct Shared {
    pub display: Display,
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
            display: cfg.display,
            config_mtime: Mutex::new(config_mtime(cfg.display)),
            config: Mutex::new(cfg),
            status: Mutex::new(Status { version: env!("CARGO_PKG_VERSION").into(), ..Status::default() }),
            preview: Mutex::new((Arc::new(Vec::new()), 0, 0)),
            sensors: Mutex::new(Vec::new()),
            sensors_wanted_until: Mutex::new(Instant::now()),
        }
    }
}

pub fn config_mtime(display: Display) -> Option<SystemTime> {
    std::fs::metadata(paths::config_file(display)).and_then(|m| m.modified()).ok()
}

/// Milliseconds until the next multiple of `period_ms` of wall-clock time.
fn ms_to_boundary(period_ms: u64) -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    // +2 ms so we land just after the boundary, never just before it.
    period_ms - (now % period_ms) + 2
}

/// Where `--dry-run` puts a display's frames.
pub fn dry_run_file(display: Display) -> &'static str {
    match display {
        Display::Cooler => "frame.jpg",
        Display::Screen => "screen.jpg",
    }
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
/// How often a pulsing alert is redrawn.
const PULSE_MS: u64 = 80;
/// How long a display without a backlight shows black before its port is switched
/// off, so that flicking "off" and "on" again doesn't restart it.
const DARK_AFTER: Duration = Duration::from_millis(1500);
/// How long it may take to start up again before that counts as an error.
const WAKE_TIME: Duration = Duration::from_secs(15);

pub struct Engine {
    display: Display,
    shared: Arc<Shared>,
    rx: Receiver<Event>,
    dry_run: Option<PathBuf>,
    cfg: Config,
    scene: Scene,
    sensors: Sensors,
    codec: Codec,
    canvas: Canvas,
    scratch: Vec<u8>,
    panel: Option<Box<dyn Panel>>,
    next_connect: Instant,
    /// The user asked for the next connection (see `panel::open`).
    rescue: bool,
    /// Backlight level this connection was last set to.
    backlight: Option<u8>,
    /// The display is off and this, its USB port, is too.
    dark: Option<Port>,
    /// Since when it has been showing black because it is off.
    black_since: Option<Instant>,
    /// Why "off" is only a black picture.
    dark_error: Option<String>,
    /// Its port was just switched on; until then it may be missing.
    waking_until: Instant,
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
    /// How long it takes to draw and encode a frame, in ms (a running average).
    work_ms: f32,
    sends: VecDeque<Instant>,
    frames_sent: u64,
    seq: u64,
    last_error: Option<String>,
    /// What is wrong with the background media. The display itself still works.
    media_error: Option<String>,
    started: Instant,
    next_config_check: Instant,
}

impl Engine {
    pub fn new(shared: Arc<Shared>, rx: Receiver<Event>, dry_run: Option<PathBuf>) -> Engine {
        let cfg = shared.config.lock().unwrap().clone();
        let now = Instant::now();
        let (w, h) = cfg.canvas();
        let mut e = Engine {
            display: shared.display,
            scene: Scene::new(&cfg),
            cfg,
            shared,
            rx,
            dry_run,
            sensors: Sensors::new(),
            codec: Codec::default(),
            canvas: Canvas::new(w, h),
            scratch: Vec::new(),
            panel: None,
            next_connect: now,
            rescue: false,
            backlight: None,
            dark: None,
            black_since: None,
            dark_error: None,
            waking_until: now,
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
            work_ms: 0.0,
            sends: VecDeque::new(),
            frames_sent: 0,
            seq: 0,
            last_error: None,
            media_error: None,
            started: now,
            next_config_check: now + Duration::from_secs(2),
        };
        if e.dry_run.is_none() {
            e.dark = panel::left_off(e.display);
        }
        e.load_media(false);
        e
    }

    fn set_error(&mut self, e: Option<String>) {
        if e != self.last_error {
            if let Some(msg) = &e {
                log::warn!("{}: {msg}", self.display);
            }
            self.last_error = e;
        }
    }

    /// The connection broke: drop it and try again shortly.
    fn lost(&mut self, e: String) {
        self.panel = None;
        let wait_ms = if panel::present(self.display, &self.cfg) { 500 } else { 2000 };
        self.next_connect = Instant::now() + Duration::from_millis(wait_ms);
        self.set_error(Some(format!("panel lost: {e}")));
        self.last_key = None;
    }

    fn load_media(&mut self, force: bool) {
        self.still = None;
        self.media_error = None;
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
        let pack = MediaPack::open(&paths::media_file(self.display, &name)).map_err(|e| e.to_string());
        match pack.and_then(|p| p.check_size(self.cfg.canvas()).map(|()| p)) {
            Ok(p) => {
                log::info!("{}: media '{name}': {} frame(s)", self.display, p.len());
                self.media_idx = 0;
                self.next_media = Instant::now();
                self.media = Some((name, p));
            }
            Err(e) => {
                let e = format!("media '{name}': {e}");
                log::warn!("{}: {e}", self.display);
                self.media_error = Some(e);
                self.media = None;
            }
        }
    }

    fn apply_config(&mut self) {
        let new = self.shared.config.lock().unwrap().clone();
        let media_changed = new.background.kind != self.cfg.background.kind || new.background.media != self.cfg.background.media;
        let interval_changed = new.sensor_interval_ms != self.cfg.sensor_interval_ms;
        if new.usb_id != self.cfg.usb_id {
            // Another device was picked as the screen.
            self.panel = None;
            self.next_connect = Instant::now();
        }
        self.cfg = new;
        let (w, h) = self.cfg.canvas();
        let turned = (w, h) != (self.canvas.w, self.canvas.h);
        if turned {
            self.canvas = Canvas::new(w, h);
        }
        self.scene.compile(&self.cfg);
        if media_changed || turned {
            self.load_media(turned);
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

    /// Runs until `Event::Quit`, which is handled between frames, so the panel
    /// never sees half of one.
    pub fn run(mut self) {
        self.update_status(false);
        loop {
            self.step();
            let wait = self.next_deadline().saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(wait) {
                Ok(ev) => {
                    // Coalesce bursts (e.g. dragging a widget in the editor).
                    let mut next = Some(ev);
                    while let Some(ev) = next {
                        if matches!(ev, Event::Quit) {
                            return;
                        }
                        self.handle(ev);
                        next = self.rx.try_recv().ok();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
            }
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Quit => {}
            Event::ConfigChanged => {
                self.apply_config();
                if self.dark.is_some() {
                    self.next_connect = Instant::now();
                }
            }
            Event::ReloadMedia => {
                self.load_media(true);
                self.last_key = None;
            }
            Event::Reconnect => {
                self.panel = None;
                self.next_connect = Instant::now();
                self.rescue = true;
                self.dark_error = None;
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
            if *self.shared.sensors_wanted_until.lock().unwrap() > now || self.keeps_history() {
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
            d = d.min(now + Duration::from_millis(PULSE_MS));
        }
        d = d.min(self.next_config_check);
        d.max(now + Duration::from_millis(1))
    }

    fn content_on(&self) -> bool {
        self.cfg.screen_on && !(night_active(&self.cfg) && self.cfg.night.action == NightAction::Off)
    }

    /// While the display is off its graphs go on, to be complete when it comes back.
    fn keeps_history(&self) -> bool {
        self.dark.is_some() && !self.scene.needs.graphs.is_empty()
    }

    /// Switch the port back on if the display is wanted again. False while there is
    /// no point in connecting.
    fn wake(&mut self, now: Instant) -> bool {
        let Some(port) = &self.dark else { return true };
        if !self.content_on() {
            // It may still turn up, for example plugged in elsewhere. Then connect
            // to switch that port off as well.
            return panel::present(self.display, &self.cfg);
        }
        match port.switch(true) {
            Ok(()) => {
                log::info!("{}: USB port switched on", self.display);
                self.dark = None;
                self.waking_until = now + WAKE_TIME;
                true
            }
            Err(e) => {
                self.set_error(Some(format!("can't turn the display back on: {e}")));
                false
            }
        }
    }

    /// Black isn't dark on an LCD. If the display has no backlight to turn off,
    /// switch off its USB port once it has shown black for a moment.
    fn darken(&mut self, now: Instant) {
        if self.content_on() {
            self.black_since = None;
            self.dark_error = None;
            return;
        }
        let since = *self.black_since.get_or_insert(now);
        if self.dark_error.is_some() || now.duration_since(since) < DARK_AFTER {
            return;
        }
        let Some(port) = self.panel.as_ref().and_then(|p| p.port()) else { return };
        let done = port.and_then(|port| {
            // Keep the connection if it can't be done.
            port.check()?;
            self.panel = None;
            port.switch(false)?;
            Ok(port)
        });
        match done {
            Ok(port) => {
                log::info!("{}: off, USB port switched off", self.display);
                self.dark = Some(port);
                self.black_since = None;
                self.sends.clear();
                self.set_error(None);
            }
            Err(e) => {
                let e = format!("off is only a black picture: {e}");
                log::warn!("{}: {e}", self.display);
                self.dark_error = Some(e);
            }
        }
        self.next_connect = now;
    }

    fn connect(&mut self, now: Instant) {
        match panel::open(self.display, &self.cfg, self.rescue) {
            Ok(p) => {
                self.panel = Some(p);
                self.dark = None;
                self.rescue = false;
                self.backlight = None;
                self.set_error(None);
                self.last_key = None;
            }
            Err(_) if now < self.waking_until => self.next_connect = now + Duration::from_millis(500),
            Err(e) => {
                self.set_error(Some(e));
                self.next_connect = now + Duration::from_secs(2);
            }
        }
    }

    fn sample(&mut self, now: Instant, all: bool) {
        let interval = self.cfg.sensor_interval_ms as u64;
        self.next_sample = now + Duration::from_millis(ms_to_boundary(interval.max(250)));
        if all {
            self.publish_sensors();
        } else {
            self.sensors.sample(&self.scene.needs.sensors);
        }
        if !self.scene.needs.graphs.is_empty() {
            self.sensors.record_history(&self.scene.needs.graphs);
        }
    }

    fn step(&mut self) {
        let now = Instant::now();

        if now >= self.next_config_check {
            self.next_config_check = now + Duration::from_secs(2);
            self.check_config_file();
        }

        // Connect / reconnect.
        if self.offline() && now >= self.next_connect {
            if !self.wake(now) {
                self.next_connect = now + Duration::from_secs(2);
            } else {
                self.connect(now);
            }
        }

        // Sensors.
        let wanted_all = *self.shared.sensors_wanted_until.lock().unwrap() > now;
        if self.offline() {
            // No panel: draw nothing, only keep the editor's sensor list fresh.
            if now >= self.next_sample && (wanted_all || self.keeps_history()) {
                self.sample(now, wanted_all);
            }
            self.update_status(night_active(&self.cfg));
            return;
        }
        if now >= self.next_sample {
            self.sample(now, wanted_all);
        }

        // Alert with 2-unit hysteresis so it doesn't flicker at the threshold.
        let a = &self.cfg.alert;
        self.alert_on = a.enabled
            && self.sensors.readings.value(&a.sensor).is_some_and(|v| {
                let v = v as f32;
                if self.alert_on { v >= a.threshold - 2.0 } else { v >= a.threshold }
            });

        // Advance animated media: usually by one frame, by more if frames take
        // longer to send than they last. Don't try to catch up after a stall.
        let mut frame_ms = None;
        if let Some((_, p)) = self.media.as_ref().filter(|(_, p)| p.len() > 1) {
            let min_ms = 1000.0 / self.cfg.max_fps as f32;
            let show_ms = |i: usize| (p.delay_ms(i) as f32 / self.cfg.background.speed).max(min_ms);
            for _ in 0..10 {
                if now < self.next_media {
                    break;
                }
                self.media_idx = (self.media_idx + 1) % p.len();
                self.next_media += Duration::from_micros((show_ms(self.media_idx) * 1000.0) as u64);
            }
            self.next_media = self.next_media.max(now);
            frame_ms = Some(show_ms(self.media_idx));
        }
        if self.alert_on && self.cfg.alert.pulse {
            frame_ms = Some(frame_ms.unwrap_or(f32::MAX).min(PULSE_MS as f32));
        }

        let night = night_active(&self.cfg);
        let mut brightness =
            if night && self.cfg.night.action == NightAction::Dim { self.cfg.brightness.min(self.cfg.night.brightness) } else { self.cfg.brightness };
        if self.display.has_backlight() {
            let level = if self.content_on() { brightness } else { 0 };
            if self.backlight.replace(level) != Some(level)
                && let Some(Err(e)) = self.panel.as_mut().map(|p| p.set_backlight(level))
            {
                self.lost(e);
                self.update_status(night);
                return;
            }
            // The panel does it; leave the pixels alone.
            brightness = 100;
        }
        // What drawing the frame takes is missing for sending it.
        let work = Instant::now();
        let frame = self.produce(night, brightness, frame_ms.map(|ms| ms - self.work_ms));
        if frame.is_some() {
            self.work_ms += (work.elapsed().as_secs_f32() * 1000.0 - self.work_ms) * 0.1;
        }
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
        self.darken(now);
        self.update_status(night);
    }

    /// Returns a new frame if the picture changed, None if the last one still
    /// applies. If something moves, there are `send_ms` to send it.
    fn produce(&mut self, night: bool, brightness: u8, send_ms: Option<f32>) -> Option<Arc<Vec<u8>>> {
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
                let cv = Canvas::new(self.canvas.w, self.canvas.h);
                let format = JpegFormat { quality: 80, ..self.cfg.jpeg_format(None) };
                Arc::new(Codec::default().encode(&cv, self.display.wire_rotation(self.cfg.rotation), 100, &format))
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

        let rot = self.display.wire_rotation(self.cfg.rotation);
        let format = self.cfg.jpeg_format(send_ms);
        let has_widgets = self.scene.has_widgets(&self.cfg);
        let overlay = Overlay { alert: alert_level, alert_color: self.cfg.alert.color };

        if let Some((_, pack)) = &self.media {
            let idx = self.media_idx % pack.len();
            // Fast path: media alone needs no drawing at all.
            if !has_widgets && alert_level == 0.0 && self.cfg.background.dim == 0 {
                if rot == pack.shape.turn && brightness == 100 {
                    return Some(Arc::new(pack.frame(idx).to_vec()));
                }
                let pk = {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (rot, brightness, format.quality).hash(&mut h);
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
                if pack.decode(idx, &mut self.canvas, &mut self.scratch).is_err() {
                    return None;
                }
                let f = Arc::new(self.codec.encode(&self.canvas, rot, brightness, &format));
                if self.prepared_bytes + f.len() <= PREPARED_BUDGET {
                    self.prepared_bytes += f.len();
                    self.prepared[idx] = Some(f.clone());
                }
                return Some(f);
            }
            // Overlay path: decode the frame under the widgets.
            let ok = if pack.len() == 1 {
                if self.still.is_none() && pack.decode(0, &mut self.canvas, &mut self.scratch).is_ok() {
                    self.still = Some(self.canvas.px.clone());
                }
                match &self.still {
                    Some(px) => {
                        self.canvas.px.copy_from_slice(px);
                        true
                    }
                    None => false,
                }
            } else {
                pack.decode(idx, &mut self.canvas, &mut self.scratch).is_ok()
            };
            self.scene.draw(&self.cfg, &mut self.canvas, ok, &self.sensors, &now_l, overlay);
        } else {
            self.scene.draw(&self.cfg, &mut self.canvas, false, &self.sensors, &now_l, overlay);
        }
        Some(Arc::new(self.codec.encode(&self.canvas, rot, brightness, &format)))
    }

    fn send(&mut self, jpeg: Arc<Vec<u8>>) {
        let now = Instant::now();
        self.last_send = now;
        let fresh = self.last_jpeg.as_ref().is_none_or(|l| !Arc::ptr_eq(l, &jpeg));
        if let Some(dir) = &self.dry_run {
            if fresh {
                let _ = paths::write_atomic(&dir.join(dry_run_file(self.display)), &jpeg);
            }
        } else if let Some(p) = self.panel.as_mut()
            && let Err(e) = p.send(&jpeg)
        {
            self.lost(e);
        }
        self.frames_sent += 1;
        self.sends.push_back(now);
        while self.sends.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(2)) {
            self.sends.pop_front();
        }
        if fresh {
            self.seq += 1;
            *self.shared.preview.lock().unwrap() = (jpeg.clone(), self.display.wire_rotation(self.cfg.rotation), self.seq);
        }
        self.last_jpeg = Some(jpeg);
    }

    fn check_config_file(&mut self) {
        let m = config_mtime(self.display);
        let mut known = self.shared.config_mtime.lock().unwrap();
        if m.is_some() && m != *known {
            *known = m;
            drop(known);
            match Config::load(self.display, &paths::config_file(self.display)) {
                Ok(c) => {
                    log::info!("{}: config file changed on disk, reloading", self.display);
                    *self.shared.config.lock().unwrap() = c;
                    self.apply_config();
                }
                Err(e) => self.set_error(Some(e)),
            }
        }
    }

    fn update_status(&mut self, night: bool) {
        let mut s = Status { version: env!("CARGO_PKG_VERSION").into(), ..Status::default() };
        if let Some(p) = &self.panel {
            s.connected = true;
            p.describe(&mut s);
        }
        s.dark = self.dark.is_some();
        s.dry_run = self.dry_run.is_some();
        s.fps = if self.sends.len() > 1 {
            let span = self.sends.back().unwrap().duration_since(*self.sends.front().unwrap()).as_secs_f32();
            if span > 0.0 { (self.sends.len() - 1) as f32 / span } else { 0.0 }
        } else {
            0.0
        };
        s.frames_sent = self.frames_sent;
        s.last_frame_bytes = self.last_jpeg.as_ref().map_or(0, |j| j.len() as u32);
        s.last_error = self.last_error.clone().or_else(|| self.dark_error.clone()).or_else(|| self.media_error.clone());
        s.uptime_s = self.started.elapsed().as_secs();
        s.night_active = night;
        s.alert_active = self.alert_on;
        s.media_frames = self.media.as_ref().map_or(0, |(_, p)| p.len());
        *self.shared.status.lock().unwrap() = s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::fake::{HARDWARE, Hardware};

    struct Rig {
        engine: Engine,
        disable: PathBuf,
        _tx: std::sync::mpsc::Sender<Event>,
    }

    impl Rig {
        fn new(name: &str, port: &str, hardware: Hardware, set: impl FnOnce(&mut Config)) -> Rig {
            let disable = std::env::temp_dir().join(format!("pv360-{name}-{}", std::process::id()));
            std::fs::write(&disable, port).unwrap();
            HARDWARE.set(Hardware { disable: disable.clone(), ..hardware });
            let mut cfg = Config::default_for(Display::Cooler);
            cfg.background.kind = BackgroundKind::Color;
            set(&mut cfg);
            let (tx, rx) = std::sync::mpsc::channel();
            let mut engine = Engine::new(Arc::new(Shared::new(cfg)), rx, None);
            // Leave the settings of whoever runs the tests alone.
            engine.next_config_check = Instant::now() + Duration::from_secs(3600);
            Rig { engine, disable, _tx: tx }
        }

        fn set(&mut self, f: impl FnOnce(&mut Config)) {
            f(&mut self.engine.shared.config.lock().unwrap());
            self.engine.handle(Event::ConfigChanged);
        }

        /// Run like `Engine::run` does.
        fn run(&mut self, ms: u64) -> Status {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                self.engine.step();
                std::thread::sleep(self.engine.next_deadline().min(end).saturating_duration_since(Instant::now()));
            }
            self.engine.shared.status.lock().unwrap().clone()
        }

        fn port_is_off(&self) -> bool {
            std::fs::read_to_string(&self.disable).unwrap().trim() == "1"
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.disable);
        }
    }

    fn opened() -> u32 {
        HARDWARE.with_borrow(|h| h.opened)
    }

    fn frames() -> usize {
        HARDWARE.with_borrow(|h| h.frames.len())
    }

    #[test]
    fn off_switches_the_port_off_and_on_brings_the_picture_back() {
        let mut r = Rig::new("off-on", "0", Hardware { start_up: Duration::from_millis(700), ..Hardware::default() }, |_| {});
        assert!(r.run(2300).connected);

        // A quick off and on is only a black picture.
        r.set(|c| c.screen_on = false);
        r.run(500);
        r.set(|c| c.screen_on = true);
        assert!(r.run(1800).connected && !r.port_is_off());
        assert_eq!(opened(), 1);

        r.set(|c| c.screen_on = false);
        let s = r.run(2200);
        assert!(s.dark && !s.connected && r.port_is_off());
        assert_eq!((s.last_error, s.fps), (None, 0.0));
        // The editor's preview is black as well.
        let black = r.engine.black.clone().unwrap();
        assert_eq!(*r.engine.shared.preview.lock().unwrap().0, *black);
        let sent = frames();
        r.run(2500);
        assert_eq!((frames(), opened()), (sent, 1), "it is left alone while it is off");

        r.set(|c| c.screen_on = true);
        let s = r.run(300);
        assert!(!r.port_is_off() && !s.dark && !s.connected);
        assert_eq!(s.last_error, None, "starting up is no error");
        let s = r.run(1500);
        assert!(s.connected && frames() > sent);
        assert_ne!(*r.engine.shared.preview.lock().unwrap().0, *black);
    }

    #[test]
    fn night_mode_uses_the_port_too() {
        let mut r = Rig::new("night", "0", Hardware::default(), |c| {
            c.night.enabled = true;
            c.night.action = NightAction::Off;
            (c.night.start, c.night.end) = ("00:00".into(), "23:59".into());
        });
        // Not for the one minute a day this night doesn't cover.
        if night_active(&r.engine.cfg) {
            assert!(r.run(2200).dark && r.port_is_off());
            r.set(|c| c.night.action = NightAction::Dim);
            assert!(r.run(600).connected && !r.port_is_off());
        }
    }

    #[test]
    fn a_new_daemon_takes_over_a_port_that_is_off() {
        let mut r = Rig::new("left-on", "1", Hardware::default(), |_| {});
        assert!(r.run(700).connected && !r.port_is_off(), "it should be on, so it is switched on");
        let mut r = Rig::new("left-off", "1", Hardware::default(), |c| c.screen_on = false);
        let s = r.run(700);
        assert!(s.dark && r.port_is_off());
        assert_eq!((s.last_error, opened()), (None, 0));

        // Something else switches it on: off again.
        std::fs::write(&r.disable, "0").unwrap();
        assert!(r.run(4500).dark && r.port_is_off());
        assert_eq!(opened(), 1);
    }

    #[test]
    fn without_a_switch_off_is_black_and_says_why() {
        let mut r = Rig::new("no-switch", "0", Hardware { no_switch: true, ..Hardware::default() }, |c| c.screen_on = false);
        let s = r.run(2500);
        assert!(s.connected && !s.dark && !r.port_is_off());
        assert_eq!(s.last_error.as_deref(), Some("off is only a black picture: no switch"));
        assert_eq!(opened(), 1, "the connection is kept");
        r.set(|c| c.screen_on = true);
        assert_eq!(r.run(300).last_error, None);
    }
}
