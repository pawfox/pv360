//! The editor: live preview on the left (drag widgets around), settings tabs
//! on the right. The preview is rendered locally with the same renderer the
//! daemon uses, so it is pixel-identical and reacts instantly; config changes
//! are streamed to the daemon, which updates the cooler.

mod link;
mod style;
mod tabs;

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use link::{Cmd, Link};
use pv360_core::config::{Align, BackgroundKind, Config, Widget, WidgetKind};
use pv360_core::import::ImportOptions;
use pv360_core::media::{MediaInfo, MediaPack};
use pv360_core::render::{Canvas, Fonts, Overlay, Scene, codec};
use pv360_core::sensors::{SensorInfo, Sensors};
use pv360_core::template::Template;
use pv360_core::{HEIGHT, WIDTH, paths};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SIZE: f32 = WIDTH as f32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Layout,
    Background,
    Themes,
    Sensors,
    Schedule,
    Settings,
}

impl Tab {
    const ALL: [Tab; 6] = [Tab::Layout, Tab::Background, Tab::Themes, Tab::Sensors, Tab::Schedule, Tab::Settings];
    fn label(self) -> &'static str {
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

enum FileTask {
    ImportMedia,
    ImportTheme,
    ExportTheme(String),
}

pub struct App {
    link: Link,
    cfg: Config,
    /// Last config pushed live / saved to disk.
    pushed: Config,
    saved: Config,
    last_edit: Instant,
    got_daemon_config: bool,
    tab: Tab,
    selected: Option<usize>,

    // Local preview renderer.
    scene: Scene,
    canvas: Canvas,
    sensors: Sensors,
    rendered_cfg: Option<Config>,
    preview: Option<TextureHandle>,
    preview_key: Option<u64>,
    next_sample: Instant,
    media: Option<(String, MediaPack)>,
    media_idx: usize,
    next_media: Instant,
    fonts: Fonts,
    drag: Option<(usize, Vec2)>,

    // Sensors list.
    sensor_list: Vec<SensorInfo>,
    sensor_list_at: Option<Instant>,
    sensor_filter: String,

    // Media library.
    media_list: Vec<MediaInfo>,
    thumbs: HashMap<String, TextureHandle>,
    import_job: Option<Arc<Mutex<ImportJob>>>,
    import_opts: ImportOptions,
    file_task: Option<(FileTask, Receiver<Option<PathBuf>>)>,

    // Themes.
    preset_thumbs: Vec<(String, TextureHandle)>,
    user_themes: Vec<String>,
    new_theme_name: String,

    autostart: Option<bool>,
    toast: Option<(String, Instant, bool)>,

    /// `PV360_SCREENSHOT=<dir>`: capture every tab to PNGs and quit (docs/testing).
    shots: Option<Shots>,
}

struct Shots {
    dir: PathBuf,
    tab: usize,
    frame: u32,
    done: Arc<std::sync::atomic::AtomicBool>,
    waiting: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> App {
        style::apply(&cc.egui_ctx);
        let cfg = Config::load_or_default(&paths::config_file());
        let mut app = App {
            link: Link::start(cc.egui_ctx.clone()),
            pushed: cfg.clone(),
            saved: cfg.clone(),
            scene: Scene::new(&cfg),
            cfg,
            last_edit: Instant::now(),
            got_daemon_config: false,
            tab: Tab::Layout,
            selected: None,
            canvas: Canvas::new(WIDTH as usize, HEIGHT as usize),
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
            media_list: pv360_core::media::list(),
            thumbs: HashMap::new(),
            import_job: None,
            import_opts: ImportOptions::default(),
            file_task: None,
            preset_thumbs: Vec::new(),
            user_themes: Vec::new(),
            new_theme_name: String::new(),
            autostart: tabs::autostart_enabled(),
            toast: None,
            shots: std::env::var_os("PV360_SCREENSHOT").map(|d| Shots { dir: PathBuf::from(d), tab: 0, frame: 0, done: Default::default(), waiting: false }),
        };
        app.refresh_themes();
        app
    }

    fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), Instant::now(), error));
    }

    /// Stream edits to the daemon: live immediately, saved once editing pauses.
    fn sync_config(&mut self) {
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
        if self.media.as_ref().is_some_and(|(n, _)| *n == bg.media) {
            return;
        }
        self.media = MediaPack::open(&paths::media_file(&bg.media)).ok().map(|p| (bg.media.clone(), p));
        self.media_idx = 0;
    }

    /// Re-render the preview if anything visible changed.
    fn update_preview(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.rendered_cfg.as_ref() != Some(&self.cfg) {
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
            Some((_, p)) => codec::decode_into(p.frame(self.media_idx), &mut self.canvas.px, WIDTH as usize, HEIGHT as usize).is_ok(),
            None => false,
        };
        self.scene.draw(&self.cfg, &mut self.canvas, base, &self.sensors, &local, Overlay::default());
        let img = egui::ColorImage::from_rgb([WIDTH as usize, HEIGHT as usize], &self.canvas.px);
        match &mut self.preview {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.preview = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
        }
    }

    fn next_wake(&self) -> Duration {
        let now = Instant::now();
        let mut d = self.next_sample.saturating_duration_since(now);
        if self.media.as_ref().is_some_and(|(_, p)| p.len() > 1) {
            d = d.min(self.next_media.saturating_duration_since(now));
        }
        if self.scene.needs.time_step == Some(1) {
            let ms = chrono::Local::now().timestamp_subsec_millis() as u64;
            d = d.min(Duration::from_millis(1002 - ms.min(1000)));
        }
        if self.import_job.is_some() || self.file_task.is_some() {
            d = d.min(Duration::from_millis(100));
        }
        d.clamp(Duration::from_millis(16), Duration::from_secs(2))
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

    fn preview_ui(&mut self, ui: &mut egui::Ui) {
        let side = ui.available_width().min(ui.available_height() - 150.0).clamp(240.0, 540.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
        let scale = side / SIZE;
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
                let mid = SIZE / 2.0;
                let r = self.widget_rect_snapshot(i);
                let w = &mut self.cfg.widgets[i];
                if (r.center().x - mid).abs() < 4.0 {
                    w.x = mid - (r.center().x - w.x);
                }
                if (r.center().y - mid).abs() < 4.0 {
                    w.y = mid - (r.center().y - w.y);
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
            if (r.center().x - SIZE / 2.0).abs() < 0.6 {
                painter.vline(rect.center().x, rect.y_range(), guide);
            }
            if (r.center().y - SIZE / 2.0).abs() < 0.6 {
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

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.link.state.lock().unwrap();
        let (daemon_up, status, err) = (st.daemon_up, st.status.clone(), st.last_error.clone());
        drop(st);
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            let p = ui.painter();
            p.circle_stroke(r.center(), 10.0, Stroke::new(4.0, style::ACCENT));
            p.circle_filled(r.center(), 3.5, style::ACCENT2);
            ui.label(egui::RichText::new("PV360").font(style::bold(19.0)));
            ui.label(egui::RichText::new("Peerless Vision 360 control").color(style::MUTED));
            ui.add_space(16.0);

            let (dot, text) = match (&status, daemon_up) {
                (_, false) => (style::BAD, "Daemon not running".to_string()),
                (Some(s), true) if s.connected => {
                    (style::OK, format!("{}  ·  PM {} / SUB {}", s.model.clone().unwrap_or_default(), s.pm.unwrap_or(0), s.sub.unwrap_or(0)))
                }
                (Some(s), true) if s.dry_run => (style::WARN, "Dry run (no USB)".into()),
                _ => (style::WARN, "Cooler not connected".into()),
            };
            egui::Frame::new()
                .fill(style::CARD)
                .corner_radius(CornerRadius::same(20))
                .inner_margin(egui::Margin::symmetric(12, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, dot);
                        ui.label(text);
                    });
                })
                .response
                .on_hover_text(status.as_ref().and_then(|s| s.last_error.clone()).or(err).unwrap_or_else(|| "All good".into()));

            if !daemon_up && ui.button("Start daemon").clicked() {
                match tabs::start_daemon() {
                    Ok(m) => self.toast(m, false),
                    Err(e) => self.toast(e, true),
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                let label = if self.cfg.screen_on { "Screen on" } else { "Screen off" };
                ui.toggle_value(&mut self.cfg.screen_on, label);
                if let Some(s) = &status {
                    ui.label(
                        egui::RichText::new(format!("daemon {:.1}% CPU · {:.1} MB · {:.1} fps", s.cpu_percent, s.rss_kb as f32 / 1024.0, s.fps))
                            .color(style::MUTED)
                            .small(),
                    );
                    if s.night_active {
                        ui.label(egui::RichText::new("🌙 night").color(style::ACCENT2));
                    }
                    if s.alert_active {
                        ui.label(egui::RichText::new("⚠ alert").color(style::BAD));
                    }
                }
            });
        });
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
                        ui.selectable_value(&mut self.cfg.rotation, r, format!("{r}°"));
                    }
                });
                ui.end_row();
            });
            if !self.cfg.theme_name.is_empty() {
                ui.label(egui::RichText::new(format!("Theme: {}", self.cfg.theme_name)).color(style::MUTED).small());
            }
        });
    }

    fn handle_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(p) = dropped.into_iter().next() {
            if p.extension().is_some_and(|e| e == "toml") {
                self.import_theme_file(&p);
            } else {
                self.start_import(p);
            }
        }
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
                    self.media_list = pv360_core::media::list();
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

    fn pick_file(&mut self, task: FileTask, filters: &[(&str, &[&str])], save_name: Option<&str>) {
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
        let opts = self.import_opts.clone();
        let name = pv360_core::import::suggest_name(&path);
        std::thread::spawn(move || {
            let jp = j.clone();
            let r = pv360_core::import::import(&path, &name, &opts, &mut |p| jp.lock().unwrap().progress = p);
            j.lock().unwrap().result = Some(r);
        });
        self.import_job = Some(job);
    }

    fn show_toast(&mut self, ctx: &egui::Context) {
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Adopt the daemon's config once (it is the source of truth).
        if !self.got_daemon_config {
            let init = self.link.state.lock().unwrap().initial_config.take();
            if let Some(c) = init {
                self.cfg = c.clone();
                self.pushed = c.clone();
                self.saved = c;
                self.got_daemon_config = true;
            }
        }

        self.handle_files(&ctx);
        self.update_preview(&ctx);

        egui::Panel::top("top").exact_size(54.0).frame(egui::Frame::new().fill(style::BG).inner_margin(egui::Margin::symmetric(10, 6))).show(ui, |ui| {
            self.top_bar(ui);
        });
        egui::Panel::left("preview").exact_size(560.0).resizable(false).frame(egui::Frame::new().fill(style::BG).inner_margin(egui::Margin::same(18))).show(
            ui,
            |ui| {
                ui.vertical_centered(|ui| self.preview_ui(ui));
                ui.add_space(14.0);
                self.quick_controls(ui);
            },
        );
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

        self.show_toast(&ctx);
        self.sync_config();
        ctx.request_repaint_after(self.next_wake());
        self.screenshots(&ctx);
    }
}

impl App {
    fn screenshots(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::Ordering;
        let Some(s) = self.shots.as_mut() else { return };
        ctx.request_repaint();
        if s.waiting {
            if !s.done.load(Ordering::Acquire) {
                return;
            }
            s.waiting = false;
            s.done.store(false, Ordering::Release);
            s.tab += 1;
            s.frame = 0;
        }
        let Some(&tab) = Tab::ALL.get(s.tab) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        self.tab = tab;
        if tab == Tab::Layout && self.selected.is_none() && self.cfg.widgets.len() > 2 {
            self.selected = Some(2);
        }
        s.frame += 1;
        // Let the tab settle (sensor list, thumbnails) before capturing.
        if s.frame < 45 {
            return;
        }
        s.waiting = true;
        let path = s.dir.join(format!("{}-{}.png", s.tab + 1, tab.label().to_lowercase()));
        let done = s.done.clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
            let [w, h] = img.resolution();
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
            if let Err(e) = pv360_core::image::save_buffer(&path, &rgba, w as u32, h as u32, pv360_core::image::ColorType::Rgba8) {
                eprintln!("screenshot {}: {e}", path.display());
            }
            done.store(true, Ordering::Release);
        })));
    }
}

/// App icon drawn with the panel renderer (a gradient ring).
fn icon() -> egui::IconData {
    let mut cv = Canvas::new(128, 128);
    cv.fill(pv360_core::config::Rgba::rgb(13, 16, 24));
    let (a, b) = (pv360_core::config::Rgba::rgb(0x22, 0xd3, 0xee), pv360_core::config::Rgba::rgb(0xa8, 0x55, 0xf7));
    cv.arc(64.0, 64.0, 42.0, 18.0, 225.0, 270.0, true, |t| a.lerp(b, t));
    cv.circle(64.0, 64.0, 10.0, b);
    let rgba: Vec<u8> = cv.px.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    egui::IconData { rgba, width: 128, height: 128 }
}

pub fn run() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PV360")
            .with_app_id("pv360")
            .with_inner_size([1240.0, 800.0])
            .with_min_inner_size([980.0, 640.0])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native("PV360", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
