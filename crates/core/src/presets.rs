//! Built-in layouts. Applying one replaces the background and widgets but
//! keeps device settings (brightness, rotation, schedule, …).

use crate::config::{Align, Background, BackgroundKind, Color2, Config, FontKind, Rgba, Widget, WidgetKind};

pub const NAMES: &[&str] = &["Dashboard", "Big Clock", "Analog", "Temps", "Graphs", "Media + Clock", "Minimal"];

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

/// Widgets and background of a preset, or None for an unknown name.
pub fn build(name: &str) -> Option<(Background, Vec<Widget>)> {
    const DIM: &str = "#8f9bc4";
    Some(match name {
        "Dashboard" => (
            gradient("#1a2347", "#070a16", 90.0, true),
            vec![
                text(240.0, 74.0, "{time:%H:%M}", 68.0, FontKind::Bold, "#ffffff"),
                text(240.0, 122.0, "{time:%A, %d %B}", 20.0, FontKind::Regular, DIM),
                temp_thresholds(ring(128.0, 296.0, 92.0, 16.0, "cpu.temp", "{cpu.temp:n}°", 46.0, "#22d3ee", "#a855f7")),
                text(128.0, 344.0, "CPU", 17.0, FontKind::Bold, DIM),
                text(128.0, 392.0, "{cpu.usage}", 18.0, FontKind::Regular, "#e2e8f0"),
                temp_thresholds(ring(352.0, 296.0, 92.0, 16.0, "gpu.temp", "{gpu.temp:n}°", 46.0, "#34d399", "#22d3ee")),
                text(352.0, 344.0, "GPU", 17.0, FontKind::Bold, DIM),
                text(352.0, 392.0, "{gpu.usage}", 18.0, FontKind::Regular, "#e2e8f0"),
                text(240.0, 448.0, "RAM {ram.usage}   ·   NET {net.down}", 16.0, FontKind::Regular, DIM),
            ],
        ),
        "Big Clock" => (
            gradient("#3b0764", "#0f172a", 135.0, false),
            vec![
                text(240.0, 200.0, "{time:%H:%M}", 150.0, FontKind::Bold, "#ffffff"),
                text(240.0, 300.0, "{time:%A · %d %B}", 26.0, FontKind::Regular, "#d8b4fe"),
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
                text(240.0, 458.0, "{time:%H:%M}", 18.0, FontKind::Regular, DIM),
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
                text(240.0, 390.0, "{time:%H:%M}", 56.0, FontKind::Bold, "#ffffff"),
                text(240.0, 434.0, "CPU {cpu.temp}  ·  GPU {gpu.temp}", 16.0, FontKind::Regular, "#e2e8f0"),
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
                text(240.0, 330.0, "{time:%H:%M}", 28.0, FontKind::Regular, "#71717a"),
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
    let Some((mut bg, widgets)) = build(name) else { return false };
    if bg.kind == BackgroundKind::Media {
        bg.media = cfg.background.media.clone();
    }
    cfg.background = bg;
    cfg.widgets = widgets;
    cfg.theme_name = name.to_string();
    true
}
