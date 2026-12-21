//! Turns a `Config` plus live data into pixels.
//!
//! `Scene::prepare` computes everything that can change between ticks (text,
//! gauge values, clock hands) and returns a fingerprint. If the fingerprint
//! matches the last frame the caller skips drawing and encoding entirely, so
//! a "HH:MM" clock re-renders once a minute, not once a second.

use super::canvas::Canvas;
use super::text::Fonts;
use crate::config::{Align, Background, BackgroundKind, Config, Rgba, Widget, WidgetKind};
use crate::sensors::{Readings, Sensors};
use crate::template::Template;
use chrono::{DateTime, Local, Timelike};
use std::hash::{Hash, Hasher};

struct Compiled {
    template: Template,
    /// Text produced by `prepare` for this tick.
    text: String,
    /// Gauge position 0..1 and raw value.
    t: f32,
    value: Option<f64>,
}

/// What the daemon must provide for this layout.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Needs {
    pub sensors: Vec<String>,
    /// (sensor, samples) for graph widgets.
    pub graphs: Vec<(String, usize)>,
    /// Smallest time step visible on screen: 1 s, 60 s, or None.
    pub time_step: Option<u32>,
}

pub struct Scene {
    widgets: Vec<Compiled>,
    pub needs: Needs,
    fonts: Fonts,
    bg_cache: Option<(Background, Vec<u8>)>,
}

#[derive(Clone, Copy, Default)]
pub struct Overlay {
    /// Alert border strength 0..1 (0 = none).
    pub alert: f32,
    pub alert_color: Rgba,
}

impl Scene {
    pub fn new(cfg: &Config) -> Scene {
        let mut s = Scene { widgets: Vec::new(), needs: Needs::default(), fonts: Fonts::default(), bg_cache: None };
        s.compile(cfg);
        s
    }

    /// Re-parse templates and collect required sensors after a config change.
    pub fn compile(&mut self, cfg: &Config) {
        let mut needs = Needs::default();
        let push = |v: &mut Vec<String>, s: &str| {
            if !s.is_empty() && !v.iter().any(|x| x == s) {
                v.push(s.to_string());
            }
        };
        self.widgets = cfg
            .widgets
            .iter()
            .map(|w| {
                let template = Template::parse(&w.text);
                if w.visible {
                    for s in template.sensors() {
                        push(&mut needs.sensors, s);
                    }
                    if let Some(step) = template.time_resolution() {
                        needs.time_step = Some(needs.time_step.map_or(step, |s| s.min(step)));
                    }
                    match w.kind {
                        WidgetKind::Ring | WidgetKind::Bar => push(&mut needs.sensors, &w.sensor),
                        WidgetKind::Graph => {
                            push(&mut needs.sensors, &w.sensor);
                            match needs.graphs.iter_mut().find(|g| g.0 == w.sensor) {
                                Some(g) => g.1 = g.1.max(w.samples as usize),
                                None => needs.graphs.push((w.sensor.clone(), w.samples as usize)),
                            }
                        }
                        WidgetKind::AnalogClock => {
                            let step = if w.seconds { 1 } else { 60 };
                            needs.time_step = Some(needs.time_step.map_or(step, |s| s.min(step)));
                        }
                        _ => {}
                    }
                }
                Compiled { template, text: String::new(), t: 0.0, value: None }
            })
            .collect();
        if cfg.alert.enabled {
            push(&mut needs.sensors, &cfg.alert.sensor);
        }
        self.needs = needs;
    }

    /// True when nothing on screen changes over time except via sensors.
    pub fn has_widgets(&self, cfg: &Config) -> bool {
        cfg.widgets.iter().any(|w| w.visible)
    }

    /// Compute this tick's dynamic content; returns its fingerprint.
    pub fn prepare(&mut self, cfg: &Config, readings: &Readings, sensors: &Sensors, now: &DateTime<Local>) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (w, c) in cfg.widgets.iter().zip(self.widgets.iter_mut()) {
            if !w.visible {
                continue;
            }
            c.template.render(&mut c.text, readings, now, cfg.temp_unit);
            c.text.hash(&mut h);
            match w.kind {
                WidgetKind::Ring | WidgetKind::Bar => {
                    c.value = readings.value(&w.sensor);
                    let span = (w.max - w.min).max(1e-6);
                    c.t = c.value.map_or(0.0, |v| ((v as f32 - w.min) / span).clamp(0.0, 1.0));
                    // Quantise to the resolution the gauge can actually show.
                    ((c.t * 400.0) as u32).hash(&mut h);
                    let warn = w.warn.is_some_and(|x| c.value.is_some_and(|v| v as f32 >= x));
                    let crit = w.crit.is_some_and(|x| c.value.is_some_and(|v| v as f32 >= x));
                    (warn, crit).hash(&mut h);
                }
                WidgetKind::Graph => {
                    if let Some(hist) = sensors.history(&w.sensor) {
                        hist.len().hash(&mut h);
                        for v in hist.iter().rev().take(3) {
                            v.to_bits().hash(&mut h);
                        }
                    }
                }
                WidgetKind::AnalogClock => {
                    let s = now.num_seconds_from_midnight();
                    (if w.seconds { s } else { s / 60 }).hash(&mut h);
                }
                _ => {}
            }
        }
        h.finish()
    }

    fn background(&mut self, cv: &mut Canvas, bg: &Background) {
        if let Some((key, px)) = &self.bg_cache
            && key == bg
            && px.len() == cv.px.len()
        {
            cv.px.copy_from_slice(px);
            return;
        }
        match bg.kind {
            BackgroundKind::Color => cv.fill(bg.color),
            _ => cv.gradient(bg.color, bg.color2, bg.angle, bg.radial),
        }
        self.bg_cache = Some((bg.clone(), cv.px.clone()));
    }

    /// Draw the frame. With `base_ready` the canvas already holds a decoded
    /// media frame; otherwise the configured colour/gradient is painted.
    pub fn draw(&mut self, cfg: &Config, cv: &mut Canvas, base_ready: bool, sensors: &Sensors, now: &DateTime<Local>, ov: Overlay) {
        if base_ready {
            if cfg.background.dim > 0 {
                cv.dim(1.0 - cfg.background.dim as f32 / 100.0);
            }
        } else {
            let bg = if cfg.background.kind == BackgroundKind::Media {
                // Media missing: fall back to the gradient colours.
                Background { kind: BackgroundKind::Gradient, ..cfg.background.clone() }
            } else {
                cfg.background.clone()
            };
            self.background(cv, &bg);
        }
        self.fonts.outline = cfg.text_outline && cfg.background.kind == BackgroundKind::Media;
        for (i, w) in cfg.widgets.iter().enumerate() {
            if !w.visible {
                continue;
            }
            self.draw_widget(cfg, cv, i, w, sensors, now);
        }
        if ov.alert > 0.0 {
            cv.glow_border(22.0, ov.alert_color.with_alpha((ov.alert.clamp(0.0, 1.0) * 255.0) as u8));
        }
    }

    fn draw_widget(&mut self, cfg: &Config, cv: &mut Canvas, i: usize, w: &Widget, sensors: &Sensors, now: &DateTime<Local>) {
        let (warn_c, crit_c) = (cfg.warn_color, cfg.crit_color);
        let c = &self.widgets[i];
        let (t, value) = (c.t, c.value);
        match w.kind {
            WidgetKind::Text => {
                let text = std::mem::take(&mut self.widgets[i].text);
                self.fonts.draw(cv, &text, w.x, w.y, w.size, w.font, w.align, w.color);
                self.widgets[i].text = text;
            }
            WidgetKind::Panel => {
                let track = w.track;
                cv.rounded_rect(w.x, w.y, w.width, w.height, w.radius, |_| track);
            }
            WidgetKind::Ring => {
                let track = w.track;
                cv.arc(w.x, w.y, w.radius, w.thickness, w.start_angle, w.sweep, true, |_| track);
                if t > 0.0 {
                    let solid = w.accent_for(value, t, warn_c, crit_c);
                    let thresholds = solid != w.accent.at(t) || !w.accent.gradient;
                    let accent = w.accent;
                    cv.arc(w.x, w.y, w.radius, w.thickness, w.start_angle, w.sweep * t, true, |u| if thresholds { solid } else { accent.at(u * t) });
                }
                let text = std::mem::take(&mut self.widgets[i].text);
                self.fonts.draw(cv, &text, w.x, w.y, w.size, w.font, Align::Center, w.color);
                self.widgets[i].text = text;
            }
            WidgetKind::Bar => {
                let r = w.height / 2.0;
                let track = w.track;
                cv.rounded_rect(w.x, w.y, w.width, w.height, r, |_| track);
                if t > 0.0 {
                    let fw = (w.width * t).max(w.height);
                    let solid = w.accent_for(value, t, warn_c, crit_c);
                    let thresholds = solid != w.accent.at(t) || !w.accent.gradient;
                    let accent = w.accent;
                    let left = w.x - w.width / 2.0;
                    cv.rounded_rect(left + fw / 2.0, w.y, fw, w.height, r, |u| if thresholds { solid } else { accent.at(u * t) });
                }
                if !self.widgets[i].text.is_empty() {
                    let text = std::mem::take(&mut self.widgets[i].text);
                    let ty = w.y - w.height / 2.0 - w.size * 0.75;
                    self.fonts.draw(cv, &text, w.x - w.width / 2.0, ty, w.size, w.font, Align::Left, w.color);
                    self.widgets[i].text = text;
                }
            }
            WidgetKind::Graph => self.draw_graph(cv, w, sensors, warn_c, crit_c),
            WidgetKind::AnalogClock => draw_analog(cv, w, now),
        }
    }

    fn draw_graph(&mut self, cv: &mut Canvas, w: &Widget, sensors: &Sensors, warn: Rgba, crit: Rgba) {
        let (l, top) = (w.x - w.width / 2.0, w.y - w.height / 2.0);
        let track = w.track;
        cv.rounded_rect(w.x, w.y, w.width, w.height, 8.0f32.min(w.height / 4.0), |_| track);
        let Some(hist) = sensors.history(&w.sensor) else { return };
        let n = w.samples.max(2) as usize;
        let vals: Vec<f32> = hist.iter().rev().take(n).rev().copied().collect();
        let finite: Vec<f32> = vals.iter().copied().filter(|v| v.is_finite()).collect();
        if finite.len() < 2 {
            return;
        }
        let (mut lo, mut hi) = (w.min, w.max);
        if hi <= lo {
            lo = finite.iter().copied().fold(f32::MAX, f32::min);
            hi = finite.iter().copied().fold(f32::MIN, f32::max);
            let pad = ((hi - lo) * 0.15).max(1.0);
            lo -= pad;
            hi += pad;
        }
        let pad = 6.0;
        let (gw, gh) = (w.width - 2.0 * pad, w.height - 2.0 * pad);
        let step = gw / (n - 1) as f32;
        let x0 = l + pad + step * (n - vals.len()) as f32;
        let pts: Vec<(f32, f32)> = vals
            .iter()
            .enumerate()
            .filter(|(_, v)| v.is_finite())
            .map(|(i, v)| {
                let tt = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                (x0 + i as f32 * step, top + pad + gh * (1.0 - tt))
            })
            .collect();
        let last = *finite.last().unwrap() as f64;
        let color = w.accent_for(Some(last), 1.0, warn, crit);
        cv.area(&pts, top + pad + gh, color.with_alpha(70));
        for s in pts.windows(2) {
            cv.line(s[0].0, s[0].1, s[1].0, s[1].1, w.thickness.min(6.0).max(1.5), color);
        }
        if let Some(p) = pts.last() {
            cv.circle(p.0, p.1, w.thickness.min(6.0).max(1.5) + 1.5, color);
        }
    }
}

fn draw_analog(cv: &mut Canvas, w: &Widget, now: &DateTime<Local>) {
    let (cx, cy, r) = (w.x, w.y, w.radius);
    let track = w.track;
    cv.circle(cx, cy, r, track);
    for i in 0..60 {
        let a = (i as f32 * 6.0).to_radians();
        let major = i % 5 == 0;
        let (r0, r1) = if major { (r * 0.80, r * 0.93) } else { (r * 0.88, r * 0.93) };
        let width = if major { (r * 0.035).max(2.0) } else { (r * 0.012).max(1.0) };
        let c = if major { w.color } else { w.color.with_alpha(110) };
        cv.line(cx + r0 * a.sin(), cy - r0 * a.cos(), cx + r1 * a.sin(), cy - r1 * a.cos(), width, c);
    }
    let secs = now.num_seconds_from_midnight() as f32;
    let hand = |cv: &mut Canvas, deg: f32, len: f32, width: f32, c: Rgba| {
        let a = deg.to_radians();
        let tail = len * 0.15;
        cv.line(cx - tail * a.sin(), cy + tail * a.cos(), cx + len * a.sin(), cy - len * a.cos(), width, c);
    };
    let accent = w.accent.from;
    hand(cv, (secs / 3600.0 % 12.0) * 30.0, r * 0.52, (r * 0.06).max(3.0), w.color);
    hand(cv, (secs / 60.0 % 60.0) * 6.0, r * 0.76, (r * 0.04).max(2.5), w.color);
    if w.seconds {
        hand(cv, (secs % 60.0) * 6.0, r * 0.84, (r * 0.016).max(1.5), w.accent.to);
    }
    cv.circle(cx, cy, (r * 0.05).max(3.0), accent);
}
