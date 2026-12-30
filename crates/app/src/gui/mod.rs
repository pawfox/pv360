//! The editor window. The AIO cooler and the YEAH MAGIC screen each have a
//! section of their own: an `Editor` with its own settings, preview, media and
//! connection to the daemon. This file is the frame around them, with the switch
//! between the two at the top.

mod editor;
mod link;
mod style;
mod tabs;

use editor::{Editor, Tab};
use eframe::egui::{self, Color32, Sense, Stroke, Vec2};
use pv360_core::Display;
use pv360_core::render::Canvas;
use std::path::PathBuf;
use std::sync::Arc;

struct App {
    /// In the order of `Display::ALL`.
    editors: [Editor; 2],
    /// Which of them is on show.
    shown: usize,
    /// `PV360_SCREENSHOT=<dir>`: capture every tab to PNGs and quit (docs/testing).
    shots: Option<Shots>,
}

struct Shots {
    dir: PathBuf,
    /// Counts through the tabs of both editors.
    tab: usize,
    frame: u32,
    done: Arc<std::sync::atomic::AtomicBool>,
    waiting: bool,
}

/// One half of the switch between the sections, with a dot for its connection.
fn section_button(ui: &mut egui::Ui, d: Display, dot: Color32, selected: bool) -> bool {
    let name = match d {
        Display::Cooler => "AIO cooler",
        Display::Screen => "YEAH MAGIC screen",
    };
    // The spaces leave room for the dot.
    let text = egui::RichText::new(format!("     {name}")).font(style::bold(14.0)).color(if selected { style::TEXT } else { style::MUTED });
    let r = ui.add(egui::Button::selectable(selected, text).min_size(Vec2::new(0.0, 32.0)));
    ui.painter().circle_filled(egui::pos2(r.rect.left() + 15.0, r.rect.center().y), 4.5, dot);
    r.clicked()
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> App {
        style::apply(&cc.egui_ctx);
        App {
            editors: Display::ALL.map(|d| Editor::new(&cc.egui_ctx, d)),
            shown: 0,
            shots: std::env::var_os("PV360_SCREENSHOT").map(|d| Shots { dir: PathBuf::from(d), tab: 0, frame: 0, done: Default::default(), waiting: false }),
        }
    }

    fn show(&mut self, i: usize) {
        if i != self.shown {
            self.shown = i;
            // There is one service for both, so the other section may have changed it.
            self.editors[i].autostart = tabs::autostart_enabled();
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            let p = ui.painter();
            p.circle_stroke(r.center(), 10.0, Stroke::new(4.0, style::ACCENT));
            p.circle_filled(r.center(), 3.5, style::ACCENT2);
            ui.label(egui::RichText::new("PV360").font(style::bold(19.0)));
            ui.add_space(12.0);

            for (i, d) in Display::ALL.into_iter().enumerate() {
                if section_button(ui, d, self.editors[i].connection().0, self.shown == i) {
                    self.show(i);
                }
            }
            ui.add_space(8.0);

            let ed = &mut self.editors[self.shown];
            let (_, text) = ed.connection();
            let (daemon_up, status, err) = {
                let st = ed.link.state.lock().unwrap();
                (st.daemon_up, st.status.clone(), st.last_error.clone())
            };
            ui.label(egui::RichText::new(text).color(style::MUTED))
                .on_hover_text(status.as_ref().and_then(|s| s.last_error.clone()).or(err).unwrap_or_else(|| "All good".into()));

            if !daemon_up && ui.button("Start daemon").clicked() {
                match tabs::start_daemon() {
                    Ok(m) => ed.toast(m, false),
                    Err(e) => ed.toast(e, true),
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                let label = if ed.cfg.screen_on { "Screen on" } else { "Screen off" };
                ui.toggle_value(&mut ed.cfg.screen_on, label);
                let Some(s) = &status else { return };
                if ui.available_width() > 230.0 {
                    ui.label(
                        egui::RichText::new(format!("daemon {:.1}% CPU · {:.1} MB · {:.1} fps", s.cpu_percent, s.rss_kb as f32 / 1024.0, s.fps))
                            .color(style::MUTED)
                            .small(),
                    );
                }
                if s.night_active {
                    ui.label(egui::RichText::new("🌙 night").color(style::ACCENT2));
                }
                if s.alert_active {
                    ui.label(egui::RichText::new("⚠ alert").color(style::BAD));
                }
            });
        });
    }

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
        let Some(ed) = self.editors.get_mut(s.tab / Tab::ALL.len()) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        self.shown = s.tab / Tab::ALL.len();
        let n = s.tab % Tab::ALL.len();
        ed.tab = Tab::ALL[n];
        if ed.tab == Tab::Layout && ed.selected.is_none() && ed.cfg.widgets.len() > 2 {
            ed.selected = Some(2);
        }
        s.frame += 1;
        // Let the tab settle (sensor list, thumbnails) before capturing.
        if s.frame < 45 {
            return;
        }
        s.waiting = true;
        let prefix = if ed.display.is_cooler() { "" } else { "screen-" };
        let path = s.dir.join(format!("{prefix}{}-{}.png", n + 1, ed.tab.label().to_lowercase()));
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        for ed in &mut self.editors {
            ed.adopt_daemon_config();
            ed.finish_jobs();
        }

        egui::Panel::top("top").exact_size(54.0).frame(egui::Frame::new().fill(style::BG).inner_margin(egui::Margin::symmetric(10, 6))).show(ui, |ui| {
            self.top_bar(ui);
        });
        let ed = &mut self.editors[self.shown];
        ed.take_dropped_files(&ctx);
        ed.update_preview(&ctx);
        // The sections use the same widgets: keep their scroll positions etc. apart.
        ui.push_id(self.shown, |ui| ed.body(ui));
        ed.show_toast(&ctx);

        // Edits are saved a moment later, by which time the other section may be on show.
        let mut wake = std::time::Duration::MAX;
        for ed in &mut self.editors {
            ed.sync_config();
            wake = wake.min(ed.next_chore());
        }
        ctx.request_repaint_after(wake.min(self.editors[self.shown].next_wake()));
        self.screenshots(&ctx);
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
