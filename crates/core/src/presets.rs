//! Built-in layouts. Applying one replaces the background and widgets but
//! keeps device settings (brightness, rotation, schedule, …). This file has the
//! cooler's; the bar's are in `screen`.

mod screen;

use crate::Display;
use crate::config::{Align, Background, BackgroundKind, Color2, Config, FontKind, Rgba, Widget, WidgetKind};

const COOLER: &[&str] = &["Dashboard", "Big Clock", "Analog", "Temps", "Graphs", "Media + Clock", "Minimal"];

/// Names of a display's built-in layouts.
pub fn names(display: Display) -> &'static [&'static str] {
    match display {
        Display::Cooler => COOLER,
        Display::Screen => screen::NAMES,
    }
}

fn hex(s: &str) -> Rgba {
    Rgba::parse(s).unwrap_or(Rgba::WHITE)
}

fn text(x: f32, y: f32, t: &str, size: f32, font: FontKind, color: &str) -> Widget {
    Widget { kind: WidgetKind::Text, x, y, text: t.into(), size, font, color: hex(color), ..Default::default() }
}

#[allow(clippy::too_many_arguments)]
fn ring(x: f32, y: f32, r: f32, th: f32, sensor: &str, txt: &str, size: f32, a: &str, b: &str) -> Widget {
    Widget {
        kind: WidgetKind::Ring,
        x,
        y,
        radius: r,
        thickness: th,
        sensor: sensor.into(),
        text: txt.into(),
        size,
        accent: Color2::grad(hex(a), hex(b)),
        ..Default::default()
    }
}

fn temp_thresholds(mut w: Widget) -> Widget {
    w.min = 20.0;
    w.max = 100.0;
    w.warn = Some(80.0);
    w.crit = Some(90.0);
    w
}

fn bar(x: f32, y: f32, w: f32, h: f32, sensor: &str, a: &str, b: &str) -> Widget {
    Widget { kind: WidgetKind::Bar, x, y, width: w, height: h, sensor: sensor.into(), accent: Color2::grad(hex(a), hex(b)), ..Default::default() }
}

fn graph(x: f32, y: f32, w: f32, h: f32, sensor: &str, color: &str, min: f32, max: f32) -> Widget {
    Widget {
        kind: WidgetKind::Graph,
        x,
        y,
        width: w,
        height: h,
        sensor: sensor.into(),
        accent: Color2::solid(hex(color)),
        track: Rgba(255, 255, 255, 14),
        min,
        max,
        thickness: 3.0,
        samples: 60,
        ..Default::default()
    }
}

fn gradient(a: &str, b: &str, angle: f32, radial: bool) -> Background {
    Background { kind: BackgroundKind::Gradient, color: hex(a), color2: hex(b), angle, radial, ..Default::default() }
}

/// Widgets and background of a preset for a display mounted at `rotation`, or
/// None for an unknown name.
pub fn build(display: Display, rotation: u16, name: &str) -> Option<(Background, Vec<Widget>)> {
    match display {
        Display::Cooler => cooler(name),
        Display::Screen => screen::build(rotation % 180 == 90, name),
    }
}

fn cooler(name: &str) -> Option<(Background, Vec<Widget>)> {
    const DIM: &str = "#8f9bc4";
    Some(match name {
        "Dashboard" => (
            gradient("#1a2347", "#070a16", 90.0, true),
            vec![
                text(240.0, 74.0, "{time:%-I:%M %p}", 68.0, FontKind::Bold, "#ffffff"),
                text(240.0, 122.0, "{time:%A, %B %-d}", 26.0, FontKind::Bold, "#ffffff"),
                ring(128.0, 296.0, 92.0, 16.0, "cpu.usage", "{cpu.usage}", 46.0, "#22d3ee", "#a855f7"),
                text(128.0, 344.0, "CPU", 22.0, FontKind::Bold, DIM),
                text(128.0, 392.0, "{cpu.temp}", 24.0, FontKind::Regular, "#e2e8f0"),
                ring(352.0, 296.0, 92.0, 16.0, "gpu.usage", "{gpu.usage}", 46.0, "#34d399", "#22d3ee"),
                text(352.0, 344.0, "GPU", 22.0, FontKind::Bold, DIM),
                text(352.0, 392.0, "{gpu.temp}", 24.0, FontKind::Regular, "#e2e8f0"),
                text(240.0, 448.0, "RAM {ram.usage}   ·   NET {net.down}", 21.0, FontKind::Regular, DIM),
            ],
        ),
        "Big Clock" => (
            gradient("#3b0764", "#0f172a", 135.0, false),
            vec![
                text(240.0, 200.0, "{time:%-I:%M}", 150.0, FontKind::Bold, "#ffffff"),
                text(240.0, 300.0, "{time:%A · %B %-d}", 26.0, FontKind::Regular, "#d8b4fe"),
                Widget {
                    kind: WidgetKind::Panel,
                    x: 240.0,
                    y: 410.0,
                    width: 320.0,
                    height: 56.0,
                    radius: 28.0,
                    track: Rgba(255, 255, 255, 22),
                    ..Default::default()
                },
                text(240.0, 410.0, "CPU {cpu.temp}    GPU {gpu.temp}", 20.0, FontKind::Bold, "#f5f3ff"),
            ],
        ),
        "Analog" => (
            gradient("#111827", "#000000", 90.0, true),
            vec![
                Widget {
                    kind: WidgetKind::AnalogClock,
                    x: 240.0,
                    y: 212.0,
                    radius: 178.0,
                    color: hex("#f1f5f9"),
                    track: Rgba(255, 255, 255, 12),
                    accent: Color2::grad(hex("#f59e0b"), hex("#ef4444")),
                    ..Default::default()
                },
                text(240.0, 300.0, "{time:%a %d}", 20.0, FontKind::Bold, "#94a3b8"),
                text(240.0, 440.0, "CPU {cpu.temp}  ·  GPU {gpu.temp}", 19.0, FontKind::Regular, "#cbd5e1"),
            ],
        ),
        "Temps" => (
            gradient("#0b1120", "#111c3a", 90.0, false),
            vec![
                text(60.0, 60.0, "CPU", 24.0, FontKind::Bold, "#22d3ee").aligned(Align::Left),
                text(420.0, 60.0, "{cpu.usage} · {cpu.freq.max:n} MHz", 18.0, FontKind::Regular, DIM).aligned(Align::Right),
                text(60.0, 140.0, "{cpu.temp:n}°", 104.0, FontKind::Bold, "#ffffff").aligned(Align::Left),
                temp_thresholds(bar(240.0, 212.0, 360.0, 12.0, "cpu.temp", "#22d3ee", "#a855f7")),
                text(60.0, 280.0, "GPU", 24.0, FontKind::Bold, "#34d399").aligned(Align::Left),
                text(420.0, 280.0, "{gpu.usage} · {gpu.power}", 18.0, FontKind::Regular, DIM).aligned(Align::Right),
                text(60.0, 360.0, "{gpu.temp:n}°", 104.0, FontKind::Bold, "#ffffff").aligned(Align::Left),
                temp_thresholds(bar(240.0, 432.0, 360.0, 12.0, "gpu.temp", "#34d399", "#22d3ee")),
            ],
        ),
        "Graphs" => (
            gradient("#0a0f1e", "#0a0f1e", 0.0, false),
            vec![
                text(40.0, 40.0, "CPU", 20.0, FontKind::Bold, "#22d3ee").aligned(Align::Left),
                text(440.0, 40.0, "{cpu.temp}  {cpu.usage}", 20.0, FontKind::Mono, "#ffffff").aligned(Align::Right),
                graph(240.0, 140.0, 400.0, 150.0, "cpu.temp", "#22d3ee", 0.0, 0.0),
                text(40.0, 260.0, "GPU", 20.0, FontKind::Bold, "#34d399").aligned(Align::Left),
                text(440.0, 260.0, "{gpu.temp}  {gpu.usage}", 20.0, FontKind::Mono, "#ffffff").aligned(Align::Right),
                graph(240.0, 360.0, 400.0, 150.0, "gpu.usage", "#34d399", 0.0, 100.0),
                text(240.0, 458.0, "{time:%-I:%M %p}", 18.0, FontKind::Regular, DIM),
            ],
        ),
        "Media + Clock" => (
            Background { kind: BackgroundKind::Media, ..gradient("#000000", "#1e1b4b", 90.0, true) },
            vec![
                Widget {
                    kind: WidgetKind::Panel,
                    x: 240.0,
                    y: 404.0,
                    width: 300.0,
                    height: 104.0,
                    radius: 28.0,
                    track: Rgba(0, 0, 0, 150),
                    ..Default::default()
                },
                text(240.0, 390.0, "{time:%-I:%M %p}", 56.0, FontKind::Bold, "#ffffff"),
                text(240.0, 434.0, "CPU {cpu.temp}  ·  GPU {gpu.temp}", 21.0, FontKind::Regular, "#e2e8f0"),
            ],
        ),
        "Minimal" => (
            Background { kind: BackgroundKind::Color, color: Rgba::BLACK, ..Default::default() },
            vec![
                Widget {
                    sweep: 360.0,
                    start_angle: 0.0,
                    track: Rgba(255, 255, 255, 18),
                    ..temp_thresholds(ring(240.0, 240.0, 200.0, 6.0, "cpu.temp", "", 20.0, "#ffffff", "#ffffff"))
                },
                text(240.0, 225.0, "{cpu.temp:n}°", 140.0, FontKind::Bold, "#ffffff"),
                text(240.0, 330.0, "{time:%-I:%M %p}", 28.0, FontKind::Regular, "#71717a"),
            ],
        ),
        _ => return None,
    })
}

trait Aligned {
    fn aligned(self, a: Align) -> Self;
}

impl Aligned for Widget {
    fn aligned(mut self, a: Align) -> Self {
        self.align = a;
        self
    }
}

/// Apply a preset by name. Keeps the current media selection for media presets.
pub fn apply(cfg: &mut Config, name: &str) -> bool {
    let Some((mut bg, widgets)) = build(cfg.display, cfg.rotation, name) else { return false };
    if bg.kind == BackgroundKind::Media {
        bg.media = cfg.background.media.clone();
    }
    cfg.background = bg;
    cfg.widgets = widgets;
    cfg.theme_name = name.to_string();
    true
}

/// Change the rotation. If that stands the bar upright (or lays it down) while
/// it shows a built-in layout nobody has edited, the widgets move along.
pub fn rotate(cfg: &mut Config, rotation: u16) {
    let before = build(cfg.display, cfg.rotation, &cfg.theme_name);
    cfg.rotation = rotation;
    if before.is_some_and(|(_, w)| w == cfg.widgets)
        && let Some((_, widgets)) = build(cfg.display, rotation, &cfg.theme_name)
    {
        cfg.widgets = widgets;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Canvas, Fonts, Overlay, Scene};
    use crate::sensors::{Reading, Sensors, Unit};

    /// Readings about as wide as they get.
    fn busy_sensors() -> Sensors {
        const GIB: f64 = (1u64 << 30) as f64;
        let mut s = Sensors::new();
        for (id, value, unit) in [
            ("cpu.temp", 100.0, Unit::Celsius),
            ("gpu.temp", 100.0, Unit::Celsius),
            ("cpu.usage", 100.0, Unit::Percent),
            ("gpu.usage", 100.0, Unit::Percent),
            ("ram.usage", 100.0, Unit::Percent),
            ("gpu.vram.usage", 100.0, Unit::Percent),
            ("disk.root", 100.0, Unit::Percent),
            ("ram.used", 188.8 * GIB, Unit::Bytes),
            ("ram.total", 192.0 * GIB, Unit::Bytes),
            ("gpu.vram.used", 28.8 * GIB, Unit::Bytes),
            ("gpu.vram.total", 32.0 * GIB, Unit::Bytes),
            ("net.down", 888.0 * 1024.0 * 1024.0, Unit::BytesPerSec),
            ("cpu.freq.max", 5888.0, Unit::MHz),
            ("gpu.power", 588.0, Unit::Watts),
        ] {
            s.readings.insert(id, Reading { value, unit });
        }
        s
    }

    /// Every built-in layout fits its display, with the widest values and dates.
    /// The bar's blocks have to fit across it both lying and standing, so they
    /// can't run into each other either.
    #[test]
    fn layouts_fit() {
        let sensors = busy_sensors();
        let mut fonts = Fonts::default();
        // A Wednesday in September at 12:58: the longest names and widest digits.
        let now = chrono::NaiveDate::from_ymd_opt(2026, 9, 30).unwrap().and_hms_opt(12, 58, 58).unwrap().and_local_timezone(chrono::Local).unwrap();
        for display in Display::ALL {
            for rotation in [0, 90] {
                let mut cfg = Config::default_for(display);
                cfg.rotation = rotation;
                let (w, h) = cfg.canvas();
                for name in names(display) {
                    assert!(apply(&mut cfg, name), "{name}");
                    let mut out = String::new();
                    for wd in &cfg.widgets {
                        let half = match wd.kind {
                            WidgetKind::Text => {
                                crate::template::Template::parse(&wd.text).render(&mut out, &sensors.readings, &now, cfg.temp_unit);
                                let tw = fonts.measure(wd.font, wd.size, &out);
                                let left = match wd.align {
                                    Align::Left => wd.x,
                                    Align::Center => wd.x - tw / 2.0,
                                    Align::Right => wd.x - tw,
                                };
                                assert!(left >= 0.0 && left + tw <= w as f32, "{display} {rotation}° {name}: “{out}” is cut off ({left}..{})", left + tw);
                                (0.0, wd.size * 0.36)
                            }
                            WidgetKind::Ring => (wd.radius + wd.thickness / 2.0, wd.radius + wd.thickness / 2.0),
                            WidgetKind::AnalogClock => (wd.radius, wd.radius),
                            _ => (wd.width / 2.0, wd.height / 2.0),
                        };
                        let inside = wd.x - half.0 >= 0.0 && wd.x + half.0 <= w as f32 && wd.y - half.1 >= 0.0 && wd.y + half.1 <= h as f32;
                        assert!(inside, "{display} {rotation}° {name}: {} sticks out", wd.display_name());
                    }
                    let mut scene = Scene::new(&cfg);
                    let mut cv = Canvas::new(w, h);
                    scene.prepare(&cfg, &sensors.readings, &sensors, &now);
                    scene.draw(&cfg, &mut cv, false, &sensors, &now, Overlay::default());
                }
            }
        }
    }

    #[test]
    fn only_untouched_layouts_follow_the_rotation() {
        for name in names(Display::Screen) {
            let mut c = Config::default_for(Display::Screen);
            apply(&mut c, name);
            let flat = c.clone();
            rotate(&mut c, 90);
            assert_eq!(c.widgets, build(Display::Screen, 90, name).unwrap().1);
            rotate(&mut c, 180);
            assert_eq!(c, Config { rotation: 180, ..flat.clone() });
            // An edited one is the user's: leave it alone.
            c.widgets[0].x += 1.0;
            let edited = c.widgets.clone();
            rotate(&mut c, 270);
            assert_eq!((c.rotation, c.widgets), (270, edited));
        }
        let mut c = Config::default();
        rotate(&mut c, 90);
        assert_eq!(c, Config { rotation: 90, ..Config::default() });
    }

    #[test]
    fn unknown_names_change_nothing() {
        let mut c = Config::default_for(Display::Screen);
        let before = c.clone();
        assert!(!apply(&mut c, "Analog") && !apply(&mut c, ""));
        assert_eq!(c, before);
    }
}
