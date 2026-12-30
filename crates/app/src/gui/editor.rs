//! The editor of one display: a live preview (drag widgets around) next to the
//! settings tabs. The preview is rendered locally with the same renderer the
//! daemon uses, so it is pixel-identical and reacts instantly; config changes
//! are streamed to the daemon, which updates the display.

use super::link::{Cmd, Link};
use super::{style, tabs};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use pv360_core::config::{Align, BackgroundKind, Config, Widget, WidgetKind};
use pv360_core::import::ImportOptions;
use pv360_core::media::{MediaInfo, MediaPack};
use pv360_core::probe::{self, Finding, Level};
use pv360_core::render::{Canvas, Fonts, Overlay, Scene};
use pv360_core::sensors::{SensorInfo, Sensors};
use pv360_core::template::Template;
use pv360_core::{Display, d92, paths, presets};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Layout,
    Background,
    Themes,
    Sensors,
    Schedule,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Layout, Tab::Background, Tab::Themes, Tab::Sensors, Tab::Schedule, Tab::Settings];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Layout => "Layout",
            Tab::Background => "Background",
            Tab::Themes => "Themes",
            Tab::Sensors => "Sensors",
            Tab::Schedule => "Schedule & Alerts",
            Tab::Settings => "Settings",
        }
    }
}

pub struct ImportJob {
    pub progress: f32,
    pub result: Option<Result<MediaInfo, String>>,
}

pub enum FileTask {
    ImportMedia,
    ImportTheme,
    ExportTheme(String),
}

pub struct Editor {
    pub display: Display,
    pub link: Link,
    pub cfg: Config,
    /// Last config pushed live / saved to disk.
    pushed: Config,
    saved: Config,
    last_edit: Instant,
    got_daemon_config: bool,
    pub tab: Tab,
    pub selected: Option<usize>,

    // Local preview renderer.
    scene: Scene,
    canvas: Canvas,
    scratch: Vec<u8>,
    pub(super) sensors: Sensors,
    rendered_cfg: Option<Config>,
    preview: Option<TextureHandle>,
    preview_key: Option<u64>,
    next_sample: Instant,
    pub(super) media: Option<(String, MediaPack)>,
    media_idx: usize,
    next_media: Instant,
    fonts: Fonts,
    drag: Option<(usize, Vec2)>,

    // Sensors list.
    pub(super) sensor_list: Vec<SensorInfo>,
    pub(super) sensor_list_at: Option<Instant>,
    pub(super) sensor_filter: String,

    // Media library.
    pub(super) media_list: Vec<MediaInfo>,
    pub(super) thumbs: HashMap<String, TextureHandle>,
    pub(super) import_job: Option<Arc<Mutex<ImportJob>>>,
    pub(super) import_opts: ImportOptions,
    file_task: Option<(FileTask, Receiver<Option<PathBuf>>)>,

    // Themes.
    /// Built-in layouts, drawn for a canvas of this size.
    pub(super) preset_thumbs: ((usize, usize), Vec<(String, TextureHandle)>),
    pub(super) user_themes: Vec<String>,
    pub(super) new_theme_name: String,

    pub(super) autostart: Option<bool>,
    toast: Option<(String, Instant, bool)>,

    // The screen's USB check.
    probe_job: Option<Receiver<Vec<Finding>>>,
    findings: Option<Vec<Finding>>,
    /// Why the screen wasn't connected when USB was last checked (as the daemon put
    /// it) and the USB id set then. None if it was.
    checked: Option<(String, String)>,
}

impl Editor {
    pub fn new(ctx: &egui::Context, display: Display) -> Editor {
        let cfg = Config::load_or_default(display, &paths::config_file(display));
        let (w, h) = cfg.canvas();
        let usb_id = cfg.usb_id.clone();
        let mut editor = Editor {
            display,
            link: Link::start(ctx.clone(), display),
            pushed: cfg.clone(),
            saved: cfg.clone(),
            scene: Scene::new(&cfg),
            cfg,
            last_edit: Instant::now(),
            got_daemon_config: false,
            tab: Tab::Layout,
            selected: None,
            canvas: Canvas::new(w, h),
            scratch: Vec::new(),
            sensors: Sensors::new(),
            rendered_cfg: None,
            preview: None,
            preview_key: None,
            next_sample: Instant::now(),
            media: None,
            media_idx: 0,
            next_media: Instant::now(),
            fonts: Fonts::default(),
            drag: None,
            sensor_list: Vec::new(),
            sensor_list_at: None,
            sensor_filter: String::new(),
            media_list: pv360_core::media::list(display),
            thumbs: HashMap::new(),
            import_job: None,
            import_opts: ImportOptions::new(display, 0),
            file_task: None,
            preset_thumbs: ((0, 0), Vec::new()),
            user_themes: Vec::new(),
            new_theme_name: String::new(),
            autostart: tabs::autostart_enabled(),
            toast: None,
            probe_job: None,
            findings: None,
            // Until the daemon has answered, there is nothing to look into.
            checked: Some((String::new(), usb_id)),
        };
        editor.refresh_themes();
        editor
    }

    /// Width and height of the picture, in its own pixels.
    pub(super) fn size(&self) -> Vec2 {
        let (w, h) = self.cfg.canvas();
        Vec2::new(w as f32, h as f32)
    }

    /// The state of the connection: a colour for it and a few words.
    pub fn connection(&self) -> (Color32, String) {
        let st = self.link.state.lock().unwrap();
        match &st.status {
            _ if !st.daemon_up => (style::BAD, "Daemon not running".into()),
            Some(s) if s.connected => {
                let model = s.model.clone().unwrap_or_default();
                (style::OK, if self.display.is_cooler() { format!("{model}  ·  PM {} / SUB {}", s.pm.unwrap_or(0), s.sub.unwrap_or(0)) } else { model })
            }
            Some(s) if s.dark => (style::MUTED, "Off".into()),
            Some(s) if s.dry_run => (style::WARN, "Dry run (no USB)".into()),
            Some(_) => (style::WARN, "Not connected".into()),
            None => (style::WARN, "Not driven by this pv360d".into()),
        }
    }

    pub fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), Instant::now(), error));
    }

    /// Adopt the daemon's config once (it is the source of truth).
    pub fn adopt_daemon_config(&mut self) {
        if !self.got_daemon_config {
            let init = self.link.state.lock().unwrap().initial_config.take();
            if let Some(c) = init {
                self.cfg = c.clone();
                self.pushed = c.clone();
                self.saved = c;
                self.got_daemon_config = true;
            }
        }
    }

    /// Stream edits to the daemon: live immediately, saved once editing pauses.
    pub fn sync_config(&mut self) {
        self.cfg.sanitize();
        if self.cfg != self.pushed {
            self.pushed = self.cfg.clone();
            self.last_edit = Instant::now();
            self.link.send(Cmd::Config(Box::new(self.cfg.clone()), false));
        }
        if self.cfg != self.saved && self.last_edit.elapsed() > Duration::from_millis(600) && self.drag.is_none() {
            self.saved = self.cfg.clone();
            self.link.send(Cmd::Config(Box::new(self.cfg.clone()), true));
        }
    }

    fn load_preview_media(&mut self) {
        let bg = &self.cfg.background;
        if bg.kind != BackgroundKind::Media || bg.media.is_empty() {
            self.media = None;
            return;
        }
        let fits = |p: &MediaPack| p.check_size(self.cfg.canvas()).is_ok();
        if self.media.as_ref().is_some_and(|(n, p)| *n == bg.media && fits(p)) {
            return;
        }
        self.media = MediaPack::open(&paths::media_file(self.display, &bg.media)).ok().filter(fits).map(|p| (bg.media.clone(), p));
        self.media_idx = 0;
    }

    /// Re-render the preview if anything visible changed.
    pub fn update_preview(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.rendered_cfg.as_ref() != Some(&self.cfg) {
            let (w, h) = self.cfg.canvas();
            if (w, h) != (self.canvas.w, self.canvas.h) {
                self.canvas = Canvas::new(w, h);
            }
            self.scene.compile(&self.cfg);
            self.load_preview_media();
            self.sensors.sample(&self.scene.needs.sensors);
            self.rendered_cfg = Some(self.cfg.clone());
            self.preview_key = None;
        }
        if now >= self.next_sample {
            self.next_sample = now + Duration::from_millis(self.cfg.sensor_interval_ms as u64);
            self.sensors.sample(&self.scene.needs.sensors);
            if !self.scene.needs.graphs.is_empty() {
                self.sensors.record_history(&self.scene.needs.graphs);
            }
        }
        if let Some((_, p)) = &self.media
            && p.len() > 1
            && now >= self.next_media
        {
            self.media_idx = (self.media_idx + 1) % p.len();
            // Preview animations are capped at 20 fps to keep the editor light.
            let ms = (p.delay_ms(self.media_idx) as f32 / self.cfg.background.speed).max(50.0);
            self.next_media = now + Duration::from_millis(ms as u64);
        }
        let local = chrono::Local::now();
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.scene.prepare(&self.cfg, &self.sensors.readings, &self.sensors, &local).hash(&mut h);
            self.media_idx.hash(&mut h);
            h.finish()
        };
        if self.preview_key == Some(key) && self.preview.is_some() {
            return;
        }
        self.preview_key = Some(key);
        let base = match &self.media {
            Some((_, p)) => p.decode(self.media_idx, &mut self.canvas, &mut self.scratch).is_ok(),
            None => false,
        };
        self.scene.draw(&self.cfg, &mut self.canvas, base, &self.sensors, &local, Overlay::default());
        let img = egui::ColorImage::from_rgb([self.canvas.w, self.canvas.h], &self.canvas.px);
        match &mut self.preview {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.preview = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
        }
    }

    /// How soon this editor has something to do even while it isn't shown.
    pub fn next_chore(&self) -> Duration {
        if self.import_job.is_some() || self.file_task.is_some() || self.probe_job.is_some() {
            Duration::from_millis(100)
        } else if self.cfg != self.saved {
            Duration::from_millis(650)
        } else {
            Duration::from_secs(2)
        }
    }

    pub fn next_wake(&self) -> Duration {
        let now = Instant::now();
        let mut d = self.next_sample.saturating_duration_since(now);
        if self.media.as_ref().is_some_and(|(_, p)| p.len() > 1) {
            d = d.min(self.next_media.saturating_duration_since(now));
        }
        if self.scene.needs.time_step == Some(1) {
            let ms = chrono::Local::now().timestamp_subsec_millis() as u64;
            d = d.min(Duration::from_millis(1002 - ms.min(1000)));
        }
        d.min(self.next_chore()).max(Duration::from_millis(16))
    }

    /// Approximate on-screen rect of a widget in panel coordinates.
    fn widget_rect(&mut self, w: &Widget) -> Rect {
        match w.kind {
            WidgetKind::Text => {
                let mut s = String::new();
                Template::parse(&w.text).render(&mut s, &self.sensors.readings, &chrono::Local::now(), self.cfg.temp_unit);
                let width = self.fonts.measure(w.font, w.size, &s).max(8.0);
                let h = w.size * 0.95;
                let x0 = match w.align {
                    Align::Left => w.x,
                    Align::Center => w.x - width / 2.0,
                    Align::Right => w.x - width,
                };
                Rect::from_min_size(Pos2::new(x0, w.y - h / 2.0), Vec2::new(width, h))
            }
            WidgetKind::Ring => Rect::from_center_size(Pos2::new(w.x, w.y), Vec2::splat(2.0 * w.radius + w.thickness)),
            WidgetKind::AnalogClock => Rect::from_center_size(Pos2::new(w.x, w.y), Vec2::splat(2.0 * w.radius)),
            WidgetKind::Bar | WidgetKind::Graph | WidgetKind::Panel => Rect::from_center_size(Pos2::new(w.x, w.y), Vec2::new(w.width, w.height.max(10.0))),
        }
    }

    fn hit(&mut self, p: Pos2) -> Option<usize> {
        let widgets = self.cfg.widgets.clone();
        // Topmost first; panels last so the content on top of them wins.
        let mut best: Option<(usize, f32)> = None;
        for (i, w) in widgets.iter().enumerate().rev() {
            if !w.visible {
                continue;
            }
            let r = self.widget_rect(w).expand(4.0);
            if r.contains(p) {
                let area = r.area() * if w.kind == WidgetKind::Panel { 10.0 } else { 1.0 };
                if best.is_none_or(|b| area < b.1) {
                    best = Some((i, area));
                }
            }
        }
        best.map(|b| b.0)
    }

    /// The preview, `scale` screen points to a pixel of the display.
    fn preview_ui(&mut self, ui: &mut egui::Ui, scale: f32) {
        let mid = self.size() / 2.0;
        let (rect, resp) = ui.allocate_exact_size(self.size() * scale, Sense::click_and_drag());
        let to_panel = |p: Pos2| Pos2::new((p.x - rect.min.x) / scale, (p.y - rect.min.y) / scale);
        let to_screen = |r: Rect| Rect::from_min_max(rect.min + r.min.to_vec2() * scale, rect.min + r.max.to_vec2() * scale);
        let painter = ui.painter_at(rect.expand(6.0));

        // Bezel.
        painter.rect_filled(rect.expand(6.0), CornerRadius::same(18), Color32::from_rgb(6, 7, 10));
        if let Some(t) = &self.preview {
            let b = self.cfg.brightness as f32 / 100.0;
            let tint = if self.cfg.screen_on { Color32::from_gray((60.0 + 195.0 * b) as u8) } else { Color32::from_gray(25) };
            egui::Image::new(t).corner_radius(CornerRadius::same(12)).tint(tint).paint_at(ui, rect);
        }
        if !self.cfg.screen_on {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Screen off", style::bold(22.0), style::MUTED);
        }

        // Interaction.
        if (resp.drag_started() || resp.clicked())
            && let Some(p) = resp.interact_pointer_pos()
        {
            let hit = self.hit(to_panel(p));
            if resp.clicked() || hit.is_some() {
                self.selected = hit;
            }
            if resp.drag_started() {
                self.drag = hit.map(|i| (i, Vec2::ZERO));
                if hit.is_some() {
                    self.tab = Tab::Layout;
                }
            }
        }
        if let Some((i, mut acc)) = self.drag {
            if resp.dragged() && i < self.cfg.widgets.len() {
                acc += resp.drag_delta() / scale;
                let (dx, dy) = (acc.x.trunc(), acc.y.trunc());
                acc.x -= dx;
                acc.y -= dy;
                self.cfg.widgets[i].x += dx;
                self.cfg.widgets[i].y += dy;
                // Snap to the centre lines.
                let near = (4.0 / scale).max(4.0);
                let r = self.widget_rect_snapshot(i);
                let w = &mut self.cfg.widgets[i];
                if (r.center().x - mid.x).abs() < near {
                    w.x = mid.x - (r.center().x - w.x);
                }
                if (r.center().y - mid.y).abs() < near {
                    w.y = mid.y - (r.center().y - w.y);
                }
                self.drag = Some((i, acc));
            }
            if resp.drag_stopped() {
                self.drag = None;
            }
        }

        // Guides while dragging.
        if let Some((i, _)) = self.drag {
            let r = self.widget_rect_snapshot(i);
            let guide = Stroke::new(1.0, style::ACCENT2);
            if (r.center().x - mid.x).abs() < 0.6 {
                painter.vline(rect.center().x, rect.y_range(), guide);
            }
            if (r.center().y - mid.y).abs() < 0.6 {
                painter.hline(rect.x_range(), rect.center().y, guide);
            }
        }

        // Hover + selection outlines.
        if let Some(p) = resp.hover_pos() {
            if self.drag.is_none() {
                if let Some(h) = self.hit(to_panel(p)) {
                    if Some(h) != self.selected {
                        let r = to_screen(self.widget_rect_snapshot(h)).expand(3.0);
                        painter.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, Color32::from_white_alpha(90)), egui::StrokeKind::Outside);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
        if let Some(sel) = self.selected.filter(|s| *s < self.cfg.widgets.len()) {
            let r = to_screen(self.widget_rect_snapshot(sel)).expand(3.0);
            painter.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.5, style::ACCENT), egui::StrokeKind::Outside);
            // Arrow-key nudging while hovering the preview.
            if resp.hovered() {
                let step = if ui.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
                let (mut dx, mut dy) = (0.0, 0.0);
                ui.input(|i| {
                    if i.key_pressed(egui::Key::ArrowLeft) {
                        dx -= step;
                    }
                    if i.key_pressed(egui::Key::ArrowRight) {
                        dx += step;
                    }
                    if i.key_pressed(egui::Key::ArrowUp) {
                        dy -= step;
                    }
                    if i.key_pressed(egui::Key::ArrowDown) {
                        dy += step;
                    }
                });
                let w = &mut self.cfg.widgets[sel];
                w.x += dx;
                w.y += dy;
                if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                    self.cfg.widgets.remove(sel);
                    self.selected = None;
                }
            }
        }
    }

    fn widget_rect_snapshot(&mut self, i: usize) -> Rect {
        match self.cfg.widgets.get(i).cloned() {
            Some(w) => self.widget_rect(&w),
            None => Rect::NOTHING,
        }
    }

    fn quick_controls(&mut self, ui: &mut egui::Ui) {
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("quick").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label("Brightness");
                ui.add(egui::Slider::new(&mut self.cfg.brightness, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Rotation");
                ui.horizontal(|ui| {
                    for r in [0u16, 90, 180, 270] {
                        if ui.selectable_label(self.cfg.rotation == r, format!("{r}°")).clicked() && self.cfg.rotation != r {
                            self.rotate(r);
                        }
                    }
                });
                ui.end_row();
            });
            if !self.cfg.theme_name.is_empty() {
                ui.label(egui::RichText::new(format!("Theme: {}", self.cfg.theme_name)).color(style::MUTED).small());
            }
        });
    }

    fn rotate(&mut self, rotation: u16) {
        let (canvas, widgets) = (self.cfg.canvas(), self.cfg.widgets.clone());
        presets::rotate(&mut self.cfg, rotation);
        if self.cfg.canvas() != canvas {
            self.selected = None;
            if self.cfg.widgets == widgets && !widgets.is_empty() {
                self.toast("This layout was made for the other direction. Move its widgets, or pick one that fits under Themes.", true);
            }
        }
    }

    /// Look for the screen on USB, in the background: a device that doesn't answer
    /// takes its time.
    fn check_usb(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        let chosen = d92::parse_usb_id(&self.cfg.usb_id);
        let busy = self.link.state.lock().unwrap().status.as_ref().and_then(|s| s.usb_id.clone());
        std::thread::spawn(move || tx.send(probe::run(chosen, busy.as_deref())));
        self.probe_job = Some(rx);
    }

    /// Whether the screen is connected, and help if it isn't.
    fn connection_card(&mut self, ui: &mut egui::Ui) {
        let (daemon_up, status) = {
            let st = self.link.state.lock().unwrap();
            (st.daemon_up, st.status.clone())
        };
        let connected = status.as_ref().is_some_and(|s| s.connected);
        let trouble = match &status {
            Some(s) if s.connected || s.dry_run => None,
            Some(s) => Some((s.last_error.clone().unwrap_or_default(), self.cfg.usb_id.clone())),
            None => Some((String::new(), self.cfg.usb_id.clone())),
        };
        if trouble != self.checked {
            self.findings = None;
            self.probe_job = None;
            if trouble.is_some() {
                self.check_usb();
            }
            self.checked = trouble;
        }
        if let Some(found) = self.probe_job.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.findings = Some(found);
            self.probe_job = None;
        }
        // If USB looks fine, only the daemon can say what is wrong.
        let explained = self.probe_job.is_some() || self.findings.as_ref().is_some_and(|f| f.iter().all(|f| f.level != Level::Good));
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            match status {
                Some(s) if s.connected => {
                    ui.label(egui::RichText::new("Connected").font(style::bold(14.0)));
                    let firmware = s.firmware.as_deref().unwrap_or("unknown");
                    ui.label(egui::RichText::new(format!("USB {}\nFirmware {firmware}", s.usb_id.unwrap_or_default())).color(style::MUTED).small());
                    if let Some(e) = s.last_error {
                        ui.label(egui::RichText::new(e).color(style::WARN));
                    }
                }
                Some(s) if !s.dry_run => {
                    ui.label(egui::RichText::new("The screen isn't connected").font(style::bold(14.0)));
                    if let Some(e) = s.last_error.filter(|_| !explained) {
                        ui.label(egui::RichText::new(e).color(style::MUTED).small());
                    }
                }
                Some(_) => _ = ui.label("Dry run (no USB)"),
                None if daemon_up => _ = ui.label("pv360d doesn't know the screen yet. Restart it."),
                None => _ = ui.label("pv360d isn't running."),
            }
            ui.horizontal(|ui| {
                let idle = self.probe_job.is_none();
                if ui.add_enabled(idle, egui::Button::new("🔍 Check USB")).on_hover_text("Look for the screen and say what is wrong").clicked() {
                    self.check_usb();
                }
                if connected && ui.button("🔌 Reconnect").on_hover_text("Try this if the screen stays dark or shows the wrong picture").clicked() {
                    self.link.send(Cmd::Reconnect);
                }
            });
            if !self.cfg.usb_id.is_empty() {
                ui.label(egui::RichText::new(format!("Set to use {} only.", self.cfg.usb_id)).color(style::MUTED).small());
                if ui.button("Find it automatically").clicked() {
                    self.cfg.usb_id.clear();
                }
            }
            if let Some(found) = &self.findings {
                ui.separator();
                if found.is_empty() {
                    ui.label("Nothing on USB looks like the screen. Is it plugged into this PC with a cable that carries data? Many USB-C cables only charge.");
                }
                for f in found {
                    let color = match f.level {
                        Level::Good => style::OK,
                        Level::Problem => style::WARN,
                        Level::Info => style::TEXT,
                    };
                    ui.label(egui::RichText::new(&f.text).color(color));
                    if let Some(id) = &f.candidate
                        && ui.button(format!("Use {id} as the screen")).clicked()
                    {
                        self.cfg.usb_id = id.clone();
                    }
                }
            }
        });
    }

    /// Everything below the top bar. The preview goes where it has the most room.
    pub fn body(&mut self, ui: &mut egui::Ui) {
        const MARGIN: f32 = 18.0;
        let frame = || egui::Frame::new().fill(style::BG).inner_margin(egui::Margin::same(MARGIN as i8));
        let size = self.size();
        if size.x == size.y {
            egui::Panel::left("preview").exact_size(560.0).resizable(false).frame(frame()).show(ui, |ui| {
                let side = ui.available_width().min(ui.available_height() - 150.0).clamp(240.0, 540.0);
                ui.vertical_centered(|ui| self.preview_ui(ui, side / size.x));
                ui.add_space(14.0);
                self.quick_controls(ui);
            });
        } else {
            let room = ui.available_size() - Vec2::splat(2.0 * MARGIN);
            if size.x > size.y {
                let scale = (room.x / size.x).min(room.y * 0.45 / size.y);
                egui::Panel::top("preview-wide").exact_size(size.y * scale + 2.0 * MARGIN).resizable(false).frame(frame()).show(ui, |ui| {
                    ui.vertical_centered(|ui| self.preview_ui(ui, scale));
                });
            } else {
                let scale = room.y / size.y;
                egui::Panel::left("preview-tall").exact_size(size.x * scale + 2.0 * MARGIN).resizable(false).frame(frame()).show(ui, |ui| {
                    self.preview_ui(ui, scale);
                });
            }
            egui::Panel::left("controls").exact_size(360.0).resizable(false).frame(frame()).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().slider_width = 130.0;
                    self.quick_controls(ui);
                    ui.add_space(8.0);
                    self.connection_card(ui);
                });
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(style::PANEL).inner_margin(egui::Margin::same(16))).show(ui, |ui| {
            ui.horizontal(|ui| {
                for t in Tab::ALL {
                    let sel = self.tab == t;
                    let txt = egui::RichText::new(t.label()).font(if sel { style::bold(14.0) } else { egui::FontId::proportional(14.0) });
                    if ui.selectable_label(sel, txt).clicked() {
                        self.tab = t;
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                Tab::Layout => self.tab_layout(ui),
                Tab::Background => self.tab_background(ui),
                Tab::Themes => self.tab_themes(ui),
                Tab::Sensors => self.tab_sensors(ui),
                Tab::Schedule => self.tab_schedule(ui),
                Tab::Settings => self.tab_settings(ui),
            });
        });
    }

    /// Take files dropped onto the window.
    pub fn take_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(p) = dropped.into_iter().next() {
            if p.extension().is_some_and(|e| e == "toml") {
                self.import_theme_file(&p);
            } else {
                self.start_import(p);
            }
        }
    }

    /// Act on finished file dialogs and imports.
    pub fn finish_jobs(&mut self) {
        if let Some((_, rx)) = &self.file_task
            && let Ok(res) = rx.try_recv()
        {
            let (task, _) = self.file_task.take().unwrap();
            if let Some(path) = res {
                match task {
                    FileTask::ImportMedia => self.start_import(path),
                    FileTask::ImportTheme => self.import_theme_file(&path),
                    FileTask::ExportTheme(name) => self.export_theme(&name, &path),
                }
            }
        }
        let done = self.import_job.as_ref().and_then(|j| j.lock().unwrap().result.clone());
        if let Some(res) = done {
            self.import_job = None;
            match res {
                Ok(info) => {
                    self.media_list = pv360_core::media::list(self.display);
                    self.thumbs.remove(&info.name);
                    self.cfg.background.kind = BackgroundKind::Media;
                    self.cfg.background.media = info.name.clone();
                    self.media = None;
                    self.link.send(Cmd::ReloadMedia);
                    self.toast(format!("Imported “{}” ({} frame{})", info.name, info.frames, if info.frames == 1 { "" } else { "s" }), false);
                }
                Err(e) => self.toast(format!("Import failed: {e}"), true),
            }
        }
    }

    pub(super) fn pick_file(&mut self, task: FileTask, filters: &[(&str, &[&str])], save_name: Option<&str>) {
        if self.file_task.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let filters: Vec<(String, Vec<String>)> = filters.iter().map(|(n, e)| (n.to_string(), e.iter().map(|s| s.to_string()).collect())).collect();
        let save_name = save_name.map(str::to_string);
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            for (n, e) in &filters {
                d = d.add_filter(n, e);
            }
            let r = match save_name {
                Some(n) => d.set_file_name(n).save_file(),
                None => d.pick_file(),
            };
            let _ = tx.send(r);
        });
        self.file_task = Some((task, rx));
    }

    fn start_import(&mut self, path: PathBuf) {
        if self.import_job.is_some() {
            self.toast("An import is already running", true);
            return;
        }
        let job = Arc::new(Mutex::new(ImportJob { progress: 0.0, result: None }));
        let j = job.clone();
        let opts = ImportOptions { rotation: self.cfg.rotation, ..self.import_opts.clone() };
        let name = pv360_core::import::suggest_name(self.display, &path);
        std::thread::spawn(move || {
            let jp = j.clone();
            let r = pv360_core::import::import(&path, &name, &opts, &mut |p| jp.lock().unwrap().progress = p);
            j.lock().unwrap().result = Some(r);
        });
        self.import_job = Some(job);
    }

    pub fn show_toast(&mut self, ctx: &egui::Context) {
        let Some((msg, at, err)) = self.toast.clone() else { return };
        if at.elapsed() > Duration::from_secs(5) {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::unique("toast")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0]).show(ctx, |ui| {
            egui::Frame::new()
                .fill(if err { Color32::from_rgb(0x4a, 0x16, 0x1c) } else { Color32::from_rgb(0x12, 0x3a, 0x33) })
                .corner_radius(CornerRadius::same(12))
                .stroke(Stroke::new(1.0, if err { style::BAD } else { style::OK }))
                .inner_margin(egui::Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.label(msg);
                });
        });
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
