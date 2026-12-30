//! The tabs of the editor.

use super::editor::{Editor, FileTask, Tab};
use super::link::Cmd;
use super::style::{self, section};
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, TextureOptions, Vec2};
use pv360_core::config::{Align, BackgroundKind, Color2, Config, FontKind, NightAction, Rgba, TempUnit, Widget, WidgetKind};
use pv360_core::import::Fit;
use pv360_core::media::MediaPack;
use pv360_core::render::{Canvas, Overlay, Scene};
use pv360_core::{Display, paths, presets};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const MEDIA_EXT: &[&str] = &["gif", "png", "jpg", "jpeg", "webp", "bmp", "apng", "mp4", "mkv", "webm", "mov", "avi", "m4v"];

/// Ready-made widgets for the "Add" menu.
fn widget_templates() -> Vec<(&'static str, Widget)> {
    let t = |text: &str, size: f32, font: FontKind| Widget { kind: WidgetKind::Text, text: text.into(), size, font, ..Default::default() };
    vec![
        ("🕑 Clock", t("{time:%-I:%M %p}", 64.0, FontKind::Bold)),
        ("🕑 Clock with seconds", t("{time:%-I:%M:%S %p}", 48.0, FontKind::Mono)),
        ("📅 Date", t("{time:%A, %B %-d}", 22.0, FontKind::Regular)),
        ("🌡 Sensor value", t("{cpu.temp}", 40.0, FontKind::Bold)),
        ("🔤 Label", t("Label", 22.0, FontKind::Bold)),
        (
            "◔ Ring gauge",
            Widget {
                kind: WidgetKind::Ring,
                text: "{cpu.temp:n}°".into(),
                size: 36.0,
                min: 20.0,
                max: 100.0,
                warn: Some(80.0),
                crit: Some(90.0),
                ..Default::default()
            },
        ),
        ("▭ Bar gauge", Widget { kind: WidgetKind::Bar, sensor: "cpu.usage".into(), width: 300.0, height: 14.0, size: 16.0, ..Default::default() }),
        (
            "📈 Graph",
            Widget {
                kind: WidgetKind::Graph,
                width: 360.0,
                height: 120.0,
                min: 0.0,
                max: 0.0,
                thickness: 3.0,
                track: Rgba(255, 255, 255, 14),
                accent: Color2::solid(Rgba::rgb(0x22, 0xd3, 0xee)),
                ..Default::default()
            },
        ),
        (
            "🕒 Analog clock",
            Widget {
                kind: WidgetKind::AnalogClock,
                radius: 120.0,
                track: Rgba(255, 255, 255, 14),
                accent: Color2::grad(Rgba::rgb(0xf5, 0x9e, 0x0b), Rgba::rgb(0xef, 0x44, 0x44)),
                ..Default::default()
            },
        ),
        ("▢ Card / panel", Widget { kind: WidgetKind::Panel, width: 300.0, height: 100.0, radius: 22.0, track: Rgba(0, 0, 0, 140), ..Default::default() }),
    ]
}

const TIME_FORMATS: &[(&str, &str)] = &[
    ("{time:%-I:%M %p}", "12-hour clock"),
    ("{time:%-I:%M:%S %p}", "with seconds"),
    ("{time:%H:%M}", "24-hour clock"),
    ("{time:%A}", "weekday"),
    ("{time:%B %-d, %Y}", "date"),
    ("{time:%d/%m}", "day/month"),
];

impl Editor {
    /// Put a new widget in the middle of the picture. The bar has finer pixels
    /// than the cooler's LCD, so everything starts out bigger there.
    fn add_widget(&mut self, mut w: Widget) {
        let k = if self.display.is_cooler() { 1.0 } else { 1.6 };
        for v in [&mut w.size, &mut w.width, &mut w.height, &mut w.radius, &mut w.thickness] {
            *v = (*v * k).round();
        }
        let mid = self.size() / 2.0;
        (w.x, w.y) = (mid.x, mid.y);
        self.cfg.widgets.push(w);
        self.selected = Some(self.cfg.widgets.len() - 1);
    }

    /// Size of the picture on a thumbnail tile; `side` is that of a square one.
    fn thumb_size(&self, side: f32) -> Vec2 {
        let s = self.size();
        match s.x.total_cmp(&s.y) {
            std::cmp::Ordering::Equal => Vec2::splat(side),
            std::cmp::Ordering::Greater => s * (288.0 / s.x),
            std::cmp::Ordering::Less => s * (72.0 / s.x),
        }
    }

    fn ensure_sensor_list(&mut self) {
        if self.sensor_list_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.sensor_list = self.sensors.list_all();
            self.sensor_list_at = Some(Instant::now());
        }
    }

    fn sensor_picker(&mut self, ui: &mut egui::Ui, id: &str, value: &mut String) -> bool {
        self.ensure_sensor_list();
        let mut changed = false;
        let label = self.sensor_list.iter().find(|s| &s.id == value).map(|s| s.label.clone()).unwrap_or_else(|| value.clone());
        egui::ComboBox::from_id_salt(id).width(260.0).selected_text(label).height(400.0).show_ui(ui, |ui| {
            for s in &self.sensor_list {
                let txt = format!("{}  —  {}", s.label, s.id);
                if ui.selectable_label(*value == s.id, txt).clicked() {
                    *value = s.id.clone();
                    changed = true;
                }
            }
        });
        changed
    }

    // ── Layout ────────────────────────────────────────────────────────────

    pub(super) fn tab_layout(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.menu_button(RichText::new("➕ Add widget").font(style::bold(14.0)), |ui| {
                for (name, w) in widget_templates() {
                    if ui.button(name).clicked() {
                        self.add_widget(w);
                        ui.close();
                    }
                }
            });
            ui.label(RichText::new("Drag widgets on the preview · arrow keys nudge (Shift = 10 px) · Del removes").color(style::MUTED).small());
        });
        ui.add_space(6.0);

        // Layer list.
        section(ui, "Layers (bottom → top)");
        let mut action: Option<(usize, &str)> = None;
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.cfg.widgets.is_empty() {
                ui.label(RichText::new("No widgets yet — add one above or pick a theme.").color(style::MUTED));
            }
            for i in 0..self.cfg.widgets.len() {
                let sel = self.selected == Some(i);
                let w = &mut self.cfg.widgets[i];
                ui.horizontal(|ui| {
                    let eye = if w.visible { "👁" } else { "—" };
                    if ui.small_button(eye).on_hover_text("Show / hide").clicked() {
                        w.visible = !w.visible;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("🗑").on_hover_text("Delete").clicked() {
                            action = Some((i, "del"));
                        }
                        if ui.small_button("🗐").on_hover_text("Duplicate").clicked() {
                            action = Some((i, "dup"));
                        }
                        if ui.small_button("⬇").on_hover_text("Send backward").clicked() {
                            action = Some((i, "down"));
                        }
                        if ui.small_button("⬆").on_hover_text("Bring forward").clicked() {
                            action = Some((i, "up"));
                        }
                        let name = RichText::new(w.display_name()).color(if w.visible { style::TEXT } else { style::MUTED });
                        let btn = egui::Button::selectable(sel, name).right_text("").truncate().min_size(Vec2::new(ui.available_width(), 26.0));
                        if ui.add(btn).clicked() {
                            self.selected = if sel { None } else { Some(i) };
                        }
                    });
                });
            }
        });
        if let Some((i, a)) = action {
            let n = self.cfg.widgets.len();
            match a {
                "up" if i + 1 < n => {
                    self.cfg.widgets.swap(i, i + 1);
                    self.selected = Some(i + 1);
                }
                "down" if i > 0 => {
                    self.cfg.widgets.swap(i, i - 1);
                    self.selected = Some(i - 1);
                }
                "dup" => {
                    let mut w = self.cfg.widgets[i].clone();
                    w.x += 12.0;
                    w.y += 12.0;
                    self.cfg.widgets.insert(i + 1, w);
                    self.selected = Some(i + 1);
                }
                "del" => {
                    self.cfg.widgets.remove(i);
                    self.selected = None;
                }
                _ => {}
            }
        }

        let Some(sel) = self.selected.filter(|s| *s < self.cfg.widgets.len()) else { return };
        ui.add_space(8.0);
        section(ui, "Properties");
        let mut w = self.cfg.widgets[sel].clone();
        let size = self.size();
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("props").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label("Name");
                let hint = w.display_name();
                ui.add(egui::TextEdit::singleline(&mut w.name).hint_text(hint).desired_width(260.0));
                ui.end_row();

                ui.label("Type");
                egui::ComboBox::from_id_salt("kind").selected_text(w.kind.label()).show_ui(ui, |ui| {
                    for k in WidgetKind::ALL {
                        ui.selectable_value(&mut w.kind, k, k.label());
                    }
                });
                ui.end_row();

                ui.label("Position");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut w.x).range(-200.0..=size.x + 200.0).prefix("x ").speed(1.0));
                    ui.add(egui::DragValue::new(&mut w.y).range(-200.0..=size.y + 200.0).prefix("y ").speed(1.0));
                    if ui.small_button("Center H").clicked() {
                        w.x = size.x / 2.0;
                        w.align = if w.kind == WidgetKind::Text { Align::Center } else { w.align };
                    }
                });
                ui.end_row();

                let has_text = matches!(w.kind, WidgetKind::Text | WidgetKind::Ring | WidgetKind::Bar);
                if has_text {
                    ui.label("Text");
                    ui.vertical(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut w.text).desired_width(320.0).font(egui::TextStyle::Monospace));
                        ui.horizontal(|ui| {
                            ui.menu_button("Insert sensor", |ui| {
                                self.ensure_sensor_list();
                                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                    for s in &self.sensor_list {
                                        if ui.button(format!("{}  —  {}", s.label, s.id)).clicked() {
                                            w.text.push_str(&format!("{{{}}}", s.id));
                                            ui.close();
                                        }
                                    }
                                });
                            });
                            ui.menu_button("Insert time", |ui| {
                                for (f, d) in TIME_FORMATS {
                                    if ui.button(format!("{d}  {f}")).clicked() {
                                        w.text.push_str(f);
                                        ui.close();
                                    }
                                }
                            });
                            ui.label(RichText::new("ℹ").color(style::MUTED)).on_hover_text(
                                "{cpu.temp} value with unit · {cpu.temp:1} one decimal · {cpu.temp:n} no unit\n\
                                 {time:%H:%M} any strftime format · {{ and }} for literal braces",
                            );
                        });
                    });
                    ui.end_row();

                    ui.label("Font");
                    ui.horizontal(|ui| {
                        let biggest = if self.display.is_cooler() { 300.0 } else { 400.0 };
                        ui.add(egui::DragValue::new(&mut w.size).range(6.0..=biggest).suffix(" px"));
                        for f in FontKind::ALL {
                            ui.selectable_value(&mut w.font, f, f.label());
                        }
                    });
                    ui.end_row();
                }
                if w.kind == WidgetKind::Text {
                    ui.label("Align");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut w.align, Align::Left, "Left");
                        ui.selectable_value(&mut w.align, Align::Center, "Center");
                        ui.selectable_value(&mut w.align, Align::Right, "Right");
                    });
                    ui.end_row();
                }
                if w.kind != WidgetKind::Panel {
                    ui.label(if w.kind == WidgetKind::AnalogClock { "Hands / ticks" } else { "Text colour" });
                    style::color_edit(ui, &mut w.color);
                    ui.end_row();
                }

                if matches!(w.kind, WidgetKind::Ring | WidgetKind::Bar | WidgetKind::Graph) {
                    ui.label("Sensor");
                    let mut s = w.sensor.clone();
                    if self.sensor_picker(ui, "sensor", &mut s) {
                        w.sensor = s;
                    }
                    ui.end_row();
                    ui.label("Range");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut w.min).prefix("min ").speed(0.5));
                        ui.add(egui::DragValue::new(&mut w.max).prefix("max ").speed(0.5));
                        if w.kind == WidgetKind::Graph {
                            ui.label(RichText::new("(min = max → auto)").color(style::MUTED).small());
                        }
                    });
                    ui.end_row();
                    ui.label("Thresholds");
                    ui.horizontal(|ui| {
                        opt_value(ui, "warn", &mut w.warn, 80.0);
                        opt_value(ui, "crit", &mut w.crit, 90.0);
                    });
                    ui.end_row();
                }
                if matches!(w.kind, WidgetKind::Ring | WidgetKind::Bar | WidgetKind::Graph | WidgetKind::AnalogClock) {
                    ui.label("Accent");
                    ui.horizontal(|ui| {
                        style::color_edit(ui, &mut w.accent.from);
                        ui.checkbox(&mut w.accent.gradient, "gradient →");
                        if w.accent.gradient || w.kind == WidgetKind::AnalogClock {
                            style::color_edit(ui, &mut w.accent.to);
                        }
                    });
                    ui.end_row();
                }
                if w.kind != WidgetKind::Text {
                    ui.label(if w.kind == WidgetKind::Panel { "Fill" } else { "Track" });
                    style::color_edit(ui, &mut w.track);
                    ui.end_row();
                }
                match w.kind {
                    WidgetKind::Ring => {
                        ui.label("Geometry");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut w.radius).range(10.0..=240.0).prefix("radius "));
                            ui.add(egui::DragValue::new(&mut w.thickness).range(1.0..=80.0).prefix("width "));
                        });
                        ui.end_row();
                        ui.label("Arc");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut w.start_angle).range(0.0..=360.0).prefix("start ").suffix("°"));
                            ui.add(egui::DragValue::new(&mut w.sweep).range(10.0..=360.0).prefix("sweep ").suffix("°"));
                        });
                        ui.end_row();
                    }
                    WidgetKind::Bar | WidgetKind::Graph | WidgetKind::Panel => {
                        ui.label("Size");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut w.width).range(4.0..=size.x).prefix("w "));
                            ui.add(egui::DragValue::new(&mut w.height).range(2.0..=size.y).prefix("h "));
                            if w.kind == WidgetKind::Panel {
                                ui.add(egui::DragValue::new(&mut w.radius).range(0.0..=240.0).prefix("corner "));
                            }
                        });
                        ui.end_row();
                        if w.kind == WidgetKind::Graph {
                            ui.label("History");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut w.samples).range(2..=600).suffix(" samples"));
                                ui.add(egui::DragValue::new(&mut w.thickness).range(1.0..=6.0).prefix("line "));
                            });
                            ui.end_row();
                        }
                    }
                    WidgetKind::AnalogClock => {
                        ui.label("Radius");
                        ui.add(egui::DragValue::new(&mut w.radius).range(20.0..=240.0));
                        ui.end_row();
                        ui.label("Seconds hand");
                        ui.checkbox(&mut w.seconds, "");
                        ui.end_row();
                    }
                    WidgetKind::Text => {}
                }
            });
        });
        self.cfg.widgets[sel] = w;
    }

    // ── Background ────────────────────────────────────────────────────────

    pub(super) fn tab_background(&mut self, ui: &mut egui::Ui) {
        let bg = &mut self.cfg.background;
        let text_outline = &mut self.cfg.text_outline;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut bg.kind, BackgroundKind::Color, "Solid colour");
            ui.selectable_value(&mut bg.kind, BackgroundKind::Gradient, "Gradient");
            ui.selectable_value(&mut bg.kind, BackgroundKind::Media, "Image / GIF / Video");
        });
        ui.add_space(6.0);
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("bg").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| match bg.kind {
                BackgroundKind::Color => {
                    ui.label("Colour");
                    style::color_edit(ui, &mut bg.color);
                    ui.end_row();
                }
                BackgroundKind::Gradient => {
                    ui.label("Colours");
                    ui.horizontal(|ui| {
                        style::color_edit(ui, &mut bg.color);
                        ui.label("→");
                        style::color_edit(ui, &mut bg.color2);
                        if ui.small_button("⇄").on_hover_text("Swap").clicked() {
                            std::mem::swap(&mut bg.color, &mut bg.color2);
                        }
                    });
                    ui.end_row();
                    ui.label("Style");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut bg.radial, false, "Linear");
                        ui.selectable_value(&mut bg.radial, true, "Radial");
                    });
                    ui.end_row();
                    if !bg.radial {
                        ui.label("Angle");
                        ui.add(egui::Slider::new(&mut bg.angle, 0.0..=360.0).suffix("°"));
                        ui.end_row();
                    }
                }
                BackgroundKind::Media => {
                    ui.label("Speed");
                    ui.add(egui::Slider::new(&mut bg.speed, 0.25..=4.0).suffix("×").logarithmic(true));
                    ui.end_row();
                    ui.label("Darken");
                    ui.add(egui::Slider::new(&mut bg.dim, 0..=90).suffix("%")).on_hover_text("Keeps text readable on busy GIFs");
                    ui.end_row();
                    ui.label("Text outline");
                    ui.checkbox(text_outline, "").on_hover_text("Dark edge around text so it stands out from the picture");
                    ui.end_row();
                }
            });
        });
        if self.cfg.background.kind != BackgroundKind::Media {
            return;
        }

        ui.add_space(8.0);
        section(ui, "Media library");
        ui.horizontal(|ui| {
            let busy = self.import_job.is_some();
            if ui.add_enabled(!busy, egui::Button::new(RichText::new("⬆ Import image, GIF or video…").font(style::bold(14.0)))).clicked() {
                self.pick_file(FileTask::ImportMedia, &[("Media", MEDIA_EXT)], None);
            }
            egui::ComboBox::from_id_salt("fit").selected_text(self.import_opts.fit.label()).show_ui(ui, |ui| {
                for f in Fit::ALL {
                    ui.selectable_value(&mut self.import_opts.fit, f, f.label());
                }
            });
            ui.add(egui::DragValue::new(&mut self.import_opts.video_fps).range(5..=60).suffix(" fps (video)"));
            ui.checkbox(&mut self.import_opts.smooth, "Smooth GIFs").on_hover_text("Removes the dot pattern of dithered GIFs while importing");
        });
        ui.label(
            RichText::new(format!(
                "Tip: you can also drop files onto the window. Frames are pre-scaled to {}×{} once, so playback is nearly free.",
                self.size().x,
                self.size().y
            ))
            .color(style::MUTED)
            .small(),
        );
        if let Some(job) = &self.import_job {
            let p = job.lock().unwrap().progress;
            ui.add(egui::ProgressBar::new(p).text("Importing…").animate(true));
        }
        ui.add_space(6.0);

        let list = self.media_list.clone();
        if list.is_empty() {
            ui.label(RichText::new("Nothing imported yet.").color(style::MUTED));
        }
        let mut delete: Option<String> = None;
        // Frames can't wrap themselves (their size is unknown up front), so lay out rows by hand.
        let thumb = self.thumb_size(132.0);
        let tile = thumb.x.max(132.0);
        let cols = ((ui.available_width() + 8.0) / (tile + 28.0)).floor().max(1.0) as usize;
        for row in list.chunks(cols) {
            ui.horizontal(|ui| {
                for m in row {
                    let selected = self.cfg.background.media == m.name;
                    // The bar's media is imported either for lying flat or for standing upright.
                    let fits = m.canvas == self.cfg.canvas();
                    let tex = self.media_thumb(ui.ctx(), &m.name);
                    let frame = egui::Frame::new()
                        .fill(if selected { style::CARD_HI } else { style::CARD })
                        .stroke(egui::Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { style::ACCENT } else { style::STROKE }))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(8));
                    let r = frame.show(ui, |ui| {
                        ui.set_width(tile);
                        ui.vertical(|ui| {
                            match &tex {
                                Some(t) => {
                                    ui.add(egui::Image::new(t).fit_to_exact_size(thumb).corner_radius(CornerRadius::same(8)));
                                }
                                None => {
                                    ui.allocate_exact_size(thumb, Sense::hover());
                                }
                            }
                            ui.label(RichText::new(&m.name).font(style::bold(13.0)));
                            let kind = if m.frames > 1 { format!("{} frames · {:.1}s", m.frames, m.duration_ms as f32 / 1000.0) } else { "Image".into() };
                            ui.label(RichText::new(format!("{kind} · {:.1} MB", m.bytes as f32 / 1048576.0)).color(style::MUTED).small());
                            if !fits {
                                ui.label(RichText::new("Made for the other direction").color(style::WARN).small());
                            }
                        });
                    });
                    let resp = ui.interact(r.response.rect, egui::Id::unique(("media", &m.name)), Sense::click());
                    if resp.clicked() && fits {
                        self.cfg.background.media = m.name.clone();
                    } else if resp.clicked() {
                        self.toast(format!("“{}” was imported with the screen turned the other way. Import it again to use it like this.", m.name), true);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("🗑 Delete").clicked() {
                            delete = Some(m.name.clone());
                            ui.close();
                        }
                    });
                }
            });
        }
        if let Some(name) = delete {
            match pv360_core::media::delete(self.display, &name) {
                Ok(()) => {
                    self.thumbs.remove(&name);
                    self.media_list = pv360_core::media::list(self.display);
                    if self.cfg.background.media == name {
                        self.cfg.background.media.clear();
                    }
                    self.toast(format!("Deleted “{name}”"), false);
                }
                Err(e) => self.toast(format!("Delete failed: {e}"), true),
            }
        }
        if !list.is_empty() {
            ui.label(RichText::new("Right-click a tile to delete it.").color(style::MUTED).small());
        }
    }

    fn media_thumb(&mut self, ctx: &egui::Context, name: &str) -> Option<egui::TextureHandle> {
        if let Some(t) = self.thumbs.get(name) {
            return Some(t.clone());
        }
        let pack = MediaPack::open(&paths::media_file(self.display, name)).ok()?;
        let (w, h) = pack.shape.canvas();
        let mut cv = Canvas::new(w, h);
        pack.decode(0, &mut cv, &mut Vec::new()).ok()?;
        let t = ctx.load_texture(format!("{}-thumb-{name}", self.display), thumbnail(&cv), TextureOptions::LINEAR);
        self.thumbs.insert(name.to_string(), t.clone());
        Some(t)
    }

    // ── Themes ────────────────────────────────────────────────────────────

    pub(super) fn refresh_themes(&mut self) {
        let mut v: Vec<String> = std::fs::read_dir(paths::themes_dir(self.display))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.extension()? != "toml" {
                    return None;
                }
                Some(p.file_stem()?.to_string_lossy().into_owned())
            })
            .collect();
        v.sort();
        self.user_themes = v;
    }

    pub(super) fn import_theme_file(&mut self, path: &Path) {
        match Config::load(self.display, path) {
            Ok(_) => {
                let name = paths::sanitize_name(&path.file_stem().unwrap_or_default().to_string_lossy());
                let dst = paths::theme_file(self.display, &name);
                match std::fs::create_dir_all(paths::themes_dir(self.display)).and_then(|_| std::fs::copy(path, &dst)) {
                    Ok(_) => {
                        self.refresh_themes();
                        self.toast(format!("Theme “{name}” imported"), false);
                    }
                    Err(e) => self.toast(format!("Import failed: {e}"), true),
                }
            }
            Err(e) => self.toast(format!("Not a theme for the {}: {e}", self.display), true),
        }
    }

    pub(super) fn export_theme(&mut self, name: &str, dst: &Path) {
        match std::fs::copy(paths::theme_file(self.display, name), dst) {
            Ok(_) => self.toast(format!("Exported to {}", dst.display()), false),
            Err(e) => self.toast(format!("Export failed: {e}"), true),
        }
    }

    fn render_preset_thumbs(&mut self, ctx: &egui::Context) {
        let (w, h) = self.cfg.canvas();
        self.preset_thumbs = ((w, h), Vec::new());
        let mut cv = Canvas::new(w, h);
        let now = chrono::Local::now();
        for name in presets::names(self.display) {
            let mut c = self.cfg.clone();
            presets::apply(&mut c, name);
            let mut scene = Scene::new(&c);
            self.sensors.sample(&scene.needs.sensors);
            // Graphs would be empty in a fresh thumbnail: show a plausible sample trace.
            let mut saved = Vec::new();
            for w in c.widgets.iter().filter(|w| w.kind == pv360_core::config::WidgetKind::Graph) {
                let (lo, hi) = if w.max > w.min { (w.min, w.max) } else { (0.0, 100.0) };
                let n = w.samples.max(2) as usize;
                let fake = (0..n)
                    .map(|i| {
                        let x = i as f32 / n as f32 * std::f32::consts::TAU;
                        lo + (hi - lo) * (0.45 + 0.2 * (x * 2.0).sin() + 0.1 * (x * 7.0).cos())
                    })
                    .collect();
                saved.push((w.sensor.clone(), self.sensors.replace_history(&w.sensor, Some(fake))));
            }
            scene.prepare(&c, &self.sensors.readings, &self.sensors, &now);
            let base = c.background.kind == BackgroundKind::Media && self.media.as_ref().is_some_and(|(_, p)| p.decode(0, &mut cv, &mut Vec::new()).is_ok());
            scene.draw(&c, &mut cv, base, &self.sensors, &now, Overlay::default());
            for (id, h) in saved.into_iter().rev() {
                self.sensors.replace_history(&id, h);
            }
            let texture = ctx.load_texture(format!("{}-preset-{name}", self.display), thumbnail(&cv), TextureOptions::LINEAR);
            self.preset_thumbs.1.push((name.to_string(), texture));
        }
    }

    pub(super) fn tab_themes(&mut self, ui: &mut egui::Ui) {
        if self.preset_thumbs.0 != self.cfg.canvas() {
            self.render_preset_thumbs(ui.ctx());
        }
        section(ui, "Built-in layouts");
        let mut apply: Option<String> = None;
        let thumb = self.thumb_size(150.0);
        let tile = thumb.x.max(110.0);
        let cols = ((ui.available_width() + 8.0) / (tile + 28.0)).floor().max(1.0) as usize;
        for row in self.preset_thumbs.1.chunks(cols) {
            ui.horizontal(|ui| {
                for (name, tex) in row {
                    let active = self.cfg.theme_name == *name;
                    let r = egui::Frame::new()
                        .fill(style::CARD)
                        .stroke(egui::Stroke::new(if active { 2.0 } else { 1.0 }, if active { style::ACCENT } else { style::STROKE }))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(tile);
                                ui.add(egui::Image::new(tex).fit_to_exact_size(thumb).corner_radius(CornerRadius::same(8)));
                                ui.label(RichText::new(name).font(style::bold(13.0)));
                            });
                        });
                    if ui.interact(r.response.rect, egui::Id::unique(("preset", name)), Sense::click()).on_hover_text("Apply").clicked() {
                        apply = Some(name.clone());
                    }
                }
            });
        }
        if let Some(n) = apply {
            presets::apply(&mut self.cfg, &n);
            self.selected = None;
        }

        ui.add_space(10.0);
        section(ui, "Your themes");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_theme_name).hint_text("Theme name").desired_width(220.0));
                if ui.button("💾 Save current layout").clicked() {
                    let name = paths::sanitize_name(if self.new_theme_name.is_empty() { "My theme" } else { &self.new_theme_name });
                    let mut t = self.cfg.clone();
                    t.theme_name = name.clone();
                    match t.save(&paths::theme_file(self.display, &name)) {
                        Ok(()) => {
                            self.cfg.theme_name = name.clone();
                            self.refresh_themes();
                            self.toast(format!("Saved theme “{name}”"), false);
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                if ui.button("📂 Import theme…").clicked() {
                    self.pick_file(FileTask::ImportTheme, &[("pv360 theme", &["toml"])], None);
                }
            });
            ui.add_space(4.0);
            let mut action: Option<(String, &str)> = None;
            for name in &self.user_themes {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).font(style::bold(14.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("🗑").on_hover_text("Delete").clicked() {
                            action = Some((name.clone(), "del"));
                        }
                        if ui.small_button("Export…").clicked() {
                            action = Some((name.clone(), "export"));
                        }
                        if ui.button("Apply").clicked() {
                            action = Some((name.clone(), "apply"));
                        }
                    });
                });
            }
            if self.user_themes.is_empty() {
                ui.label(RichText::new("Saved themes appear here. Themes are plain TOML files you can share.").color(style::MUTED));
            }
            if let Some((name, a)) = action {
                let path = paths::theme_file(self.display, &name);
                match a {
                    "apply" => match Config::load(self.display, &path) {
                        Ok(t) => {
                            self.cfg.apply_theme(t, &name);
                            self.selected = None;
                        }
                        Err(e) => self.toast(e, true),
                    },
                    "export" => self.pick_file(FileTask::ExportTheme(name.clone()), &[("pv360 theme", &["toml"])], Some(&format!("{name}.toml"))),
                    _ => {
                        let _ = std::fs::remove_file(&path);
                        self.refresh_themes();
                    }
                }
            }
        });
    }

    // ── Sensors ───────────────────────────────────────────────────────────

    pub(super) fn tab_sensors(&mut self, ui: &mut egui::Ui) {
        self.ensure_sensor_list();
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.sensor_filter).hint_text("🔍 Filter").desired_width(240.0));
            ui.label(RichText::new("Click an id to copy it; use it in text as {id}.").color(style::MUTED).small());
        });
        ui.add_space(6.0);
        let filter = self.sensor_filter.to_lowercase();
        let list: Vec<_> = self
            .sensor_list
            .iter()
            .filter(|s| filter.is_empty() || s.id.to_lowercase().contains(&filter) || s.label.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let mut add: Option<(String, bool)> = None;
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("sensors").num_columns(4).striped(true).spacing([18.0, 8.0]).show(ui, |ui| {
                ui.label(RichText::new("Sensor").color(style::MUTED));
                ui.label(RichText::new("Id").color(style::MUTED));
                ui.label(RichText::new("Value").color(style::MUTED));
                ui.label("");
                ui.end_row();
                for s in &list {
                    ui.label(&s.label);
                    if ui.add(egui::Label::new(RichText::new(&s.id).monospace().color(style::ACCENT)).sense(Sense::click())).on_hover_text("Copy").clicked() {
                        ui.ctx().copy_text(format!("{{{}}}", s.id));
                    }
                    let mut v = String::new();
                    match s.value {
                        Some(x) => pv360_core::template::format_value(&mut v, x, s.unit, None, true, self.cfg.temp_unit),
                        None => v.push('—'),
                    }
                    ui.label(RichText::new(v).monospace());
                    ui.horizontal(|ui| {
                        if ui.small_button("+ text").clicked() {
                            add = Some((s.id.clone(), false));
                        }
                        if ui.small_button("+ ring").clicked() {
                            add = Some((s.id.clone(), true));
                        }
                    });
                    ui.end_row();
                }
            });
        });
        ui.label(
            RichText::new("Pump / fan speeds appear as hwmon/<chip>/fanN when the motherboard's Super-I/O driver is loaded (Gigabyte X870: it87).")
                .color(style::MUTED)
                .small(),
        );
        if let Some((id, ring)) = add {
            let w = if ring {
                Widget { kind: WidgetKind::Ring, sensor: id.clone(), text: format!("{{{id}}}"), size: 30.0, ..Default::default() }
            } else {
                Widget { kind: WidgetKind::Text, text: format!("{{{id}}}"), size: 36.0, ..Default::default() }
            };
            self.add_widget(w);
            self.tab = Tab::Layout;
        }
    }

    // ── Schedule & alerts ─────────────────────────────────────────────────

    pub(super) fn tab_schedule(&mut self, ui: &mut egui::Ui) {
        section(ui, "Night mode");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let n = &mut self.cfg.night;
            ui.checkbox(&mut n.enabled, "Change the screen at night");
            ui.add_enabled_ui(n.enabled, |ui| {
                egui::Grid::new("night").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("From");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut n.start).desired_width(60.0));
                        ui.label("to");
                        ui.add(egui::TextEdit::singleline(&mut n.end).desired_width(60.0));
                        ui.label(RichText::new("(HH:MM, local time)").color(style::MUTED).small());
                    });
                    ui.end_row();
                    ui.label("Action");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut n.action, NightAction::Dim, "Dim");
                        ui.selectable_value(&mut n.action, NightAction::Off, "Turn off");
                    });
                    ui.end_row();
                    if n.action == NightAction::Dim {
                        ui.label("Brightness");
                        ui.add(egui::Slider::new(&mut n.brightness, 0..=100).suffix("%"));
                        ui.end_row();
                    }
                });
            });
        });

        ui.add_space(8.0);
        section(ui, "Temperature alert");
        let mut sensor = self.cfg.alert.sensor.clone();
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(&mut self.cfg.alert.enabled, "Glow the screen edge when a sensor gets too hot");
            let enabled = self.cfg.alert.enabled;
            ui.add_enabled_ui(enabled, |ui| {
                egui::Grid::new("alert").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Sensor");
                    self.sensor_picker(ui, "alert-sensor", &mut sensor);
                    ui.end_row();
                    ui.label("Threshold");
                    ui.add(egui::DragValue::new(&mut self.cfg.alert.threshold).range(0.0..=150.0).speed(0.5));
                    ui.end_row();
                    ui.label("Colour");
                    ui.horizontal(|ui| {
                        style::color_edit(ui, &mut self.cfg.alert.color);
                        ui.checkbox(&mut self.cfg.alert.pulse, "pulse");
                    });
                    ui.end_row();
                });
            });
        });
        self.cfg.alert.sensor = sensor;

        ui.add_space(8.0);
        section(ui, "Gauge threshold colours");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label("Warn");
                style::color_edit(ui, &mut self.cfg.warn_color);
                ui.add_space(20.0);
                ui.label("Critical");
                style::color_edit(ui, &mut self.cfg.crit_color);
            });
        });
    }

    // ── Settings ──────────────────────────────────────────────────────────

    pub(super) fn tab_settings(&mut self, ui: &mut egui::Ui) {
        section(ui, "Display");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("settings").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label("Temperature unit");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.cfg.temp_unit, TempUnit::Celsius, "°C");
                    ui.selectable_value(&mut self.cfg.temp_unit, TempUnit::Fahrenheit, "°F");
                });
                ui.end_row();
                ui.label("JPEG quality");
                ui.add(egui::Slider::new(&mut self.cfg.jpeg_quality, 50..=100)).on_hover_text("Higher = sharper text, more USB traffic");
                ui.end_row();
                if self.display == Display::Screen {
                    ui.label("Colour");
                    ui.checkbox(&mut self.cfg.full_chroma, "at full resolution").on_hover_text(
                        "Sharper edges on coloured text, for bigger frames. Not confirmed on every model: if the picture breaks up, turn it off.",
                    );
                    ui.end_row();
                }
                ui.label("Max animation fps");
                ui.add(egui::Slider::new(&mut self.cfg.max_fps, 5..=60));
                ui.end_row();
                ui.label("Sensor interval");
                ui.add(egui::Slider::new(&mut self.cfg.sensor_interval_ms, 250..=5000).suffix(" ms").logarithmic(true));
                ui.end_row();
                ui.label("Keepalive");
                ui.add(egui::Slider::new(&mut self.cfg.keepalive_ms, 200..=1500).suffix(" ms")).on_hover_text(match self.display {
                    Display::Cooler => "The cooler shows its logo again ~2 s after the last frame, so a still picture is re-sent this often.",
                    Display::Screen => "How often a still picture is sent again, in case one gets lost on the way.",
                });
                ui.end_row();
            });
        });

        ui.add_space(8.0);
        section(ui, "Background service");
        style::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| match self.autostart {
                Some(on) => {
                    let mut v = on;
                    if ui.checkbox(&mut v, "Start pv360d automatically when I log in").changed() {
                        let verb = if v { ["enable", "--now"] } else { ["disable", "--now"] };
                        match Command::new("systemctl").arg("--user").args(verb).arg("pv360d.service").status() {
                            Ok(s) if s.success() => self.autostart = Some(v),
                            _ => self.toast("systemctl failed — is pv360d.service installed? (see README)", true),
                        }
                    }
                }
                None => {
                    ui.label(RichText::new("pv360d.service is not installed (run install.sh).").color(style::MUTED));
                }
            });
            ui.horizontal(|ui| {
                if ui.button(format!("🔌 Reconnect {}", self.display)).on_hover_text("Try this if it stays dark or shows the wrong picture").clicked() {
                    self.link.send(Cmd::Reconnect);
                }
                if ui.button("📁 Open config folder").clicked() {
                    let dir = paths::config_dir(self.display);
                    // Nothing has been saved yet the first time.
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = Command::new("xdg-open").arg(dir).spawn();
                }
            });
            let st = self.link.state.lock().unwrap();
            if let Some(s) = &st.status {
                ui.label(
                    RichText::new(format!(
                        "pv360d {} · up {}s · {} frames sent · last frame {:.1} KB",
                        s.version,
                        s.uptime_s,
                        s.frames_sent,
                        s.last_frame_bytes as f32 / 1024.0
                    ))
                    .color(style::MUTED)
                    .small(),
                );
                if let Some(e) = &s.last_error {
                    ui.label(RichText::new(e).color(style::WARN).small());
                }
            }
        });

        ui.add_space(8.0);
        section(ui, "About");
        ui.label(
            RichText::new(match self.display {
                Display::Cooler => {
                    "pv360 drives the 480×480 LCD of the Thermalright Peerless Vision 360 (USB 87ad:70db) directly. \
                     Protocol reverse-engineered by the thermalright-trcc-linux project. Fans, pump and ARGB are wired to the \
                     motherboard; control them in the BIOS or with OpenRGB."
                }
                Display::Screen => {
                    "The YEAH MAGIC screen is no monitor, so it never shows up in the system's display settings: pv360 draws a \
                     1920×462 picture and sends it over USB. Protocol reverse-engineered by the sub-screen-player, CleanD92, \
                     U-Sidecar, d92_driver, SubScreen and MiraLite projects."
                }
            })
            .color(style::MUTED)
            .small(),
        );
    }
}

fn opt_value(ui: &mut egui::Ui, label: &str, v: &mut Option<f32>, default: f32) {
    let mut on = v.is_some();
    if ui.checkbox(&mut on, label).changed() {
        *v = if on { Some(default) } else { None };
    }
    if let Some(x) = v.as_mut() {
        ui.add(egui::DragValue::new(x).speed(0.5));
    }
}

/// A picture at the size it has on a thumbnail tile, or a little more.
fn thumbnail(cv: &Canvas) -> egui::ColorImage {
    downscale(&cv.px, cv.w, cv.h, if cv.w == cv.h { 3 } else { 5 })
}

/// Box-filter downscale of packed RGB by an integer factor.
fn downscale(px: &[u8], w: usize, h: usize, f: usize) -> egui::ColorImage {
    let (ow, oh) = (w / f, h / f);
    let mut out = Vec::with_capacity(ow * oh);
    for y in 0..oh {
        for x in 0..ow {
            let mut acc = [0u32; 3];
            for dy in 0..f {
                for dx in 0..f {
                    let i = ((y * f + dy) * w + x * f + dx) * 3;
                    acc[0] += px[i] as u32;
                    acc[1] += px[i + 1] as u32;
                    acc[2] += px[i + 2] as u32;
                }
            }
            let n = (f * f) as u32;
            out.push(Color32::from_rgb((acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8));
        }
    }
    egui::ColorImage::new([ow, oh], out)
}

pub fn autostart_enabled() -> Option<bool> {
    let out = Command::new("systemctl").args(["--user", "is-enabled", "pv360d.service"]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    match s.trim() {
        "enabled" | "enabled-runtime" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}

/// Start the daemon via systemd if installed, else spawn it next to this binary.
pub fn start_daemon() -> Result<String, String> {
    if autostart_enabled().is_some() {
        let ok = Command::new("systemctl").args(["--user", "start", "pv360d.service"]).status().is_ok_and(|s| s.success());
        if ok {
            return Ok("Started pv360d.service".into());
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let d = exe.with_file_name("pv360d");
    let bin = if d.exists() { d } else { "pv360d".into() };
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(&bin);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().map(|_| format!("Started {}", bin.display())).map_err(|e| format!("could not start pv360d: {e}"))
}
