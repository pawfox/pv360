//! Built-in layouts of the YEAH MAGIC bar. Most are a row of roughly square
//! blocks, drawn around (0, 0) and then placed along the bar: side by side when
//! it lies flat, stacked when it stands upright.

use super::{Aligned, bar, gradient, graph, hex, ring, temp_thresholds, text};
use crate::config::{Align, Background, BackgroundKind, Color2, FontKind, Rgba, Widget, WidgetKind};
use crate::d92::{HEIGHT, WIDTH};

pub const NAMES: &[&str] = &["Dashboard", "Big Clock", "Temps", "Graphs", "Media + Clock", "Minimal", "Test Card"];

const DIM: &str = "#8f9bc4";
const SOFT: &str = "#e2e8f0";
const CPU: (&str, &str) = ("#22d3ee", "#a855f7");
const GPU: (&str, &str) = ("#34d399", "#22d3ee");

type Block = Vec<Widget>;

fn along(upright: bool, blocks: Vec<Block>) -> Vec<Widget> {
    let pitch = WIDTH as f32 / blocks.len() as f32;
    let across = HEIGHT as f32 / 2.0;
    let place = |(i, block): (usize, Block)| {
        let at = (i as f32 + 0.5) * pitch;
        let (dx, dy) = if upright { (across, at) } else { (at, across) };
        block.into_iter().map(move |w| Widget { x: w.x + dx, y: w.y + dy, ..w })
    };
    blocks.into_iter().enumerate().flat_map(place).collect()
}

fn panel(x: f32, y: f32, width: f32, height: f32, track: Rgba) -> Widget {
    Widget { kind: WidgetKind::Panel, x, y, width, height, radius: 30.0, track, ..Default::default() }
}

/// A block on a translucent card. There are four to the bar, 480 px apart.
fn card(upright: bool, content: Block) -> Block {
    let (w, h) = if upright { (434.0, 456.0) } else { (456.0, 434.0) };
    let mut v = vec![panel(0.0, 0.0, w, h, Rgba(255, 255, 255, 13))];
    v.extend(content);
    v
}

fn clock() -> Block {
    vec![
        text(0.0, -128.0, "{time:%A}", 46.0, FontKind::Bold, "#a5b4fc"),
        text(0.0, 0.0, "{time:%-I:%M}", 156.0, FontKind::Bold, "#ffffff"),
        text(0.0, 128.0, "{time:%B %-d}", 46.0, FontKind::Bold, SOFT),
    ]
}

fn gauge(label: &str, id: &str, (a, b): (&str, &str)) -> Block {
    vec![
        ring(0.0, -6.0, 164.0, 26.0, &format!("{id}.usage"), &format!("{{{id}.usage}}"), 92.0, a, b),
        text(0.0, 76.0, label, 38.0, FontKind::Bold, DIM),
        text(0.0, 152.0, &format!("{{{id}.temp}}"), 48.0, FontKind::Bold, SOFT),
    ]
}

/// Rows of "label … value", each with a bar underneath if it has a sensor.
fn rows(items: &[(&str, &str, &str)], (a, b): (&str, &str)) -> Block {
    let pitch = 400.0 / items.len() as f32;
    let mut v = Vec::new();
    for (i, (label, value, sensor)) in items.iter().enumerate() {
        let y = -200.0 + (i as f32 + 0.5) * pitch;
        let line = if sensor.is_empty() { y } else { y - 14.0 };
        v.push(text(-190.0, line, label, 32.0, FontKind::Bold, DIM).aligned(Align::Left));
        v.push(text(190.0, line, value, 36.0, FontKind::Bold, "#ffffff").aligned(Align::Right));
        if !sensor.is_empty() {
            v.push(bar(0.0, y + 24.0, 380.0, 12.0, sensor, a, b));
        }
    }
    v
}

fn trace(label: &str, value: &str, sensor: &str, color: &str, (min, max): (f32, f32)) -> Block {
    vec![
        text(-196.0, -164.0, label, 34.0, FontKind::Bold, color).aligned(Align::Left),
        text(196.0, -164.0, value, 46.0, FontKind::Bold, "#ffffff").aligned(Align::Right),
        Widget { thickness: 4.0, samples: 90, ..graph(0.0, 38.0, 396.0, 312.0, sensor, color, min, max) },
    ]
}

fn degrees(label: &str, id: &str, (a, b): (&str, &str)) -> Block {
    vec![
        text(0.0, -160.0, label, 44.0, FontKind::Bold, a),
        // The degree sign hangs over on the right; the digits should look centred.
        text(12.0, -6.0, &format!("{{{id}.temp:n}}°"), 200.0, FontKind::Bold, "#ffffff"),
        temp_thresholds(bar(0.0, 158.0, 380.0, 18.0, &format!("{id}.temp"), a, b)),
    ]
}

/// To check a newly mounted screen: which way up it is, that nothing is cut off,
/// that lines are straight and red, green and blue are what they claim to be.
fn test_card(w: f32, h: f32) -> Vec<Widget> {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let mut v = Vec::new();
    // A thin frame right at the edge.
    for (x, y, fw, fh) in [(cx, 2.0, w, 4.0), (cx, h - 2.0, w, 4.0), (2.0, cy, 4.0, h), (w - 2.0, cy, 4.0, h)] {
        v.push(Widget { radius: 0.0, ..panel(x, y, fw, fh, Rgba::WHITE) });
    }
    let bars = [("RED", "#ff0000"), ("GREEN", "#00ff00"), ("BLUE", "#0000ff"), ("WHITE", "#ffffff"), ("GREY", "#808080")];
    let bw = (w - 80.0) / bars.len() as f32;
    for (i, (name, color)) in bars.into_iter().enumerate() {
        let x = 40.0 + (i as f32 + 0.5) * bw;
        v.push(Widget { radius: 0.0, ..panel(x, cy + 70.0, bw, 90.0, hex(color)) });
        v.push(text(x, cy + 140.0, name, if w > h { 26.0 } else { 18.0 }, FontKind::Bold, SOFT));
    }
    v.push(text(cx, cy - 104.0, "THIS WAY UP", 56.0, FontKind::Bold, "#fbbf24"));
    v.push(text(cx, cy - 24.0, "{time:%-I:%M:%S %p}", 40.0, FontKind::Mono, "#ffffff"));
    for (x, y, align, name) in [
        (24.0, 36.0, Align::Left, "TOP LEFT"),
        (w - 24.0, 36.0, Align::Right, "TOP RIGHT"),
        (24.0, h - 36.0, Align::Left, "BOTTOM LEFT"),
        (w - 24.0, h - 36.0, Align::Right, "BOTTOM RIGHT"),
    ] {
        v.push(text(x, y, name, 26.0, FontKind::Bold, "#ffffff").aligned(align));
    }
    v
}

pub fn build(upright: bool, name: &str) -> Option<(Background, Vec<Widget>)> {
    let night = || gradient("#111a38", "#070a16", if upright { 90.0 } else { 0.0 }, false);
    let usage = (0.0, 100.0);
    Some(match name {
        "Dashboard" => {
            let system = [
                ("RAM", "{ram.used:n} / {ram.total:0}", "ram.usage"),
                ("VRAM", "{gpu.vram.used:n} / {gpu.vram.total:0}", "gpu.vram.usage"),
                ("DISK", "{disk.root}", "disk.root"),
                ("NET", "{net.down}", ""),
            ];
            let blocks = vec![clock(), gauge("CPU", "cpu", CPU), gauge("GPU", "gpu", GPU), rows(&system, ("#818cf8", "#22d3ee"))];
            (night(), along(upright, blocks.into_iter().map(|b| card(upright, b)).collect()))
        }
        "Big Clock" => {
            let widgets = if upright {
                vec![
                    text(231.0, 500.0, "{time:%-I}", 350.0, FontKind::Bold, "#ffffff"),
                    text(231.0, 830.0, "{time:%M}", 350.0, FontKind::Bold, "#c4b5fd"),
                    text(231.0, 1090.0, "{time:%A}", 62.0, FontKind::Bold, "#ffffff"),
                    text(231.0, 1174.0, "{time:%B %-d}", 50.0, FontKind::Regular, "#d8b4fe"),
                    panel(231.0, 1420.0, 380.0, 190.0, Rgba(255, 255, 255, 20)),
                    text(231.0, 1376.0, "CPU {cpu.temp}", 48.0, FontKind::Bold, "#f5f3ff"),
                    text(231.0, 1464.0, "GPU {gpu.temp}", 48.0, FontKind::Bold, "#f5f3ff"),
                ]
            } else {
                vec![
                    text(610.0, 231.0, "{time:%-I:%M}", 390.0, FontKind::Bold, "#ffffff"),
                    text(1240.0, 122.0, "{time:%A}", 84.0, FontKind::Bold, "#ffffff").aligned(Align::Left),
                    text(1240.0, 216.0, "{time:%B %-d}", 60.0, FontKind::Regular, "#d8b4fe").aligned(Align::Left),
                    panel(1520.0, 338.0, 560.0, 96.0, Rgba(255, 255, 255, 20)),
                    text(1376.0, 338.0, "CPU {cpu.temp}", 42.0, FontKind::Bold, "#f5f3ff"),
                    text(1664.0, 338.0, "GPU {gpu.temp}", 42.0, FontKind::Bold, "#f5f3ff"),
                ]
            };
            (gradient("#3b0764", "#0f172a", if upright { 80.0 } else { 10.0 }, false), widgets)
        }
        "Temps" => {
            let cpu = [("LOAD", "{cpu.usage}", "cpu.usage"), ("CLOCK", "{cpu.freq.max}", ""), ("RAM", "{ram.usage}", "ram.usage")];
            let gpu = [("LOAD", "{gpu.usage}", "gpu.usage"), ("POWER", "{gpu.power}", ""), ("VRAM", "{gpu.vram.usage}", "gpu.vram.usage")];
            let blocks = vec![degrees("CPU", "cpu", CPU), rows(&cpu, CPU), degrees("GPU", "gpu", GPU), rows(&gpu, GPU)];
            (gradient("#0b1120", "#111c3a", if upright { 90.0 } else { 0.0 }, false), along(upright, blocks))
        }
        "Graphs" => {
            let blocks = vec![
                trace("CPU", "{cpu.usage}", "cpu.usage", "#22d3ee", usage),
                trace("CPU TEMP", "{cpu.temp}", "cpu.temp", "#a78bfa", (20.0, 100.0)),
                trace("GPU", "{gpu.usage}", "gpu.usage", "#34d399", usage),
                trace("GPU TEMP", "{gpu.temp}", "gpu.temp", "#fbbf24", (20.0, 100.0)),
            ];
            (gradient("#0a0f1e", "#0a0f1e", 0.0, false), along(upright, blocks))
        }
        "Media + Clock" => {
            let mut last = card(upright, vec![]);
            last[0].track = Rgba(0, 0, 0, 150);
            last.extend([
                text(0.0, -52.0, "{time:%-I:%M}", 150.0, FontKind::Bold, "#ffffff"),
                text(0.0, 62.0, "{time:%A, %B %-d}", 32.0, FontKind::Bold, SOFT),
                text(0.0, 136.0, "CPU {cpu.temp}  ·  GPU {gpu.temp}", 32.0, FontKind::Bold, SOFT),
            ]);
            let bg = Background { kind: BackgroundKind::Media, ..gradient("#1e1b4b", "#000000", if upright { 90.0 } else { 0.0 }, false) };
            (bg, along(upright, vec![vec![], vec![], vec![], last]))
        }
        "Minimal" => {
            let temp = |label: &str, id: &str| {
                let color = Color2::solid(Rgba::WHITE);
                let line =
                    Widget { accent: color, track: Rgba(255, 255, 255, 24), ..temp_thresholds(bar(0.0, 120.0, 300.0, 6.0, &format!("{id}.temp"), "", "")) };
                vec![
                    text(0.0, -120.0, label, 34.0, FontKind::Regular, "#71717a"),
                    text(8.0, 0.0, &format!("{{{id}.temp:n}}°"), 170.0, FontKind::Bold, "#ffffff"),
                    line,
                ]
            };
            let time = vec![
                text(0.0, 0.0, "{time:%-I:%M}", 170.0, FontKind::Bold, "#ffffff"),
                text(0.0, 120.0, "{time:%a %-d %b}", 34.0, FontKind::Regular, "#71717a"),
            ];
            let bg = Background { kind: BackgroundKind::Color, color: Rgba::BLACK, ..Default::default() };
            (bg, along(upright, vec![temp("CPU", "cpu"), time, temp("GPU", "gpu")]))
        }
        "Test Card" => {
            let (w, h) = if upright { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) };
            (gradient("#0f172a", "#1e293b", 0.0, false), test_card(w as f32, h as f32))
        }
        _ => return None,
    })
}
