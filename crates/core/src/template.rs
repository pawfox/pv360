//! Text templates: `"CPU {cpu.temp}"`, `"{gpu.usage:1}"`, `"{ram.used:n}"`,
//! `"{time:%H:%M}"`. Parsed once per config change, rendered every tick.

use crate::config::TempUnit;
use crate::sensors::{Readings, Unit};
use chrono::{DateTime, Local};
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Lit(String),
    Sensor { id: String, decimals: Option<u8>, unit: bool },
    Time(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template {
    pub segments: Vec<Segment>,
}

impl Template {
    pub fn parse(src: &str) -> Template {
        let mut segments = Vec::new();
        let mut lit = String::new();
        let mut chars = src.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    lit.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    lit.push('}');
                }
                '{' => {
                    let mut inner = String::new();
                    let mut closed = false;
                    for c in chars.by_ref() {
                        if c == '}' {
                            closed = true;
                            break;
                        }
                        inner.push(c);
                    }
                    if !closed {
                        lit.push('{');
                        lit.push_str(&inner);
                        continue;
                    }
                    if !lit.is_empty() {
                        segments.push(Segment::Lit(std::mem::take(&mut lit)));
                    }
                    segments.push(parse_placeholder(&inner));
                }
                c => lit.push(c),
            }
        }
        if !lit.is_empty() {
            segments.push(Segment::Lit(lit));
        }
        Template { segments }
    }

    /// Sensor ids this template reads.
    pub fn sensors(&self) -> impl Iterator<Item = &str> {
        self.segments.iter().filter_map(|s| match s {
            Segment::Sensor { id, .. } => Some(id.as_str()),
            _ => None,
        })
    }

    /// Finest time resolution the template shows, in seconds (None = no time).
    pub fn time_resolution(&self) -> Option<u32> {
        self.segments
            .iter()
            .filter_map(|s| match s {
                Segment::Time(f) => Some(if ["%S", "%T", "%X", "%r", "%s", "%c"].iter().any(|t| f.contains(t)) { 1 } else { 60 }),
                _ => None,
            })
            .min()
    }

    pub fn render(&self, out: &mut String, readings: &Readings, now: &DateTime<Local>, tu: TempUnit) {
        out.clear();
        for seg in &self.segments {
            match seg {
                Segment::Lit(s) => out.push_str(s),
                Segment::Time(f) => {
                    // chrono panics on invalid format strings when Display'd; use write! and ignore errors.
                    let mut tmp = String::new();
                    if write!(tmp, "{}", now.format(f)).is_ok() {
                        out.push_str(&tmp);
                    } else {
                        out.push_str("??");
                    }
                }
                Segment::Sensor { id, decimals, unit } => match readings.get(id) {
                    Some(r) => format_value(out, r.value, r.unit, *decimals, *unit, tu),
                    None => out.push_str("--"),
                },
            }
        }
    }
}

fn parse_placeholder(inner: &str) -> Segment {
    let inner = inner.trim();
    if let Some(fmt) = inner.strip_prefix("time:") {
        return Segment::Time(fmt.to_string());
    }
    if inner == "time" {
        return Segment::Time("%-I:%M %p".into());
    }
    if inner == "date" {
        return Segment::Time("%a %d %b".into());
    }
    let (id, opts) = match inner.split_once(':') {
        Some((a, b)) => (a, b),
        None => (inner, ""),
    };
    let mut decimals = None;
    let mut unit = true;
    let digits: String = opts.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        decimals = digits.parse().ok().map(|d: u8| d.min(4));
    }
    if opts.contains('n') {
        unit = false;
    }
    Segment::Sensor { id: id.trim().to_string(), decimals, unit }
}

/// Human formatting of a sensor value with its unit.
pub fn format_value(out: &mut String, v: f64, unit: Unit, decimals: Option<u8>, show_unit: bool, tu: TempUnit) {
    let (v, suffix, def) = match unit {
        Unit::Celsius => match tu {
            TempUnit::Celsius => (v, "°C", 0),
            TempUnit::Fahrenheit => (v * 9.0 / 5.0 + 32.0, "°F", 0),
        },
        Unit::Percent => (v, "%", 0),
        Unit::MHz => (v, " MHz", 0),
        Unit::Watts => (v, " W", 0),
        Unit::Rpm => (v, " RPM", 0),
        Unit::Volts => (v, " V", 2),
        Unit::Load => (v, "", 2),
        Unit::None => (v, "", 0),
        Unit::Bytes => {
            let (v, s) = scale_bytes(v);
            (v, s, 1)
        }
        Unit::BytesPerSec => {
            let (v, s) = scale_bytes(v);
            let s = match s {
                " B" => " B/s",
                " KB" => " KB/s",
                " MB" => " MB/s",
                " GB" => " GB/s",
                _ => " TB/s",
            };
            (v, s, if v < 10.0 { 1 } else { 0 })
        }
        Unit::Seconds => {
            let s = v as u64;
            let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
            if d > 0 {
                let _ = write!(out, "{d}d {h}h");
            } else if h > 0 {
                let _ = write!(out, "{h}h {m}m");
            } else {
                let _ = write!(out, "{m}m");
            }
            return;
        }
    };
    let d = decimals.unwrap_or(def) as usize;
    let _ = write!(out, "{v:.d$}");
    if show_unit {
        out.push_str(suffix);
    }
}

fn scale_bytes(v: f64) -> (f64, &'static str) {
    const K: f64 = 1024.0;
    if v < K {
        (v, " B")
    } else if v < K * K {
        (v / K, " KB")
    } else if v < K * K * K {
        (v / (K * K), " MB")
    } else if v < K * K * K * K {
        (v / (K * K * K), " GB")
    } else {
        (v / (K * K * K * K), " TB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Reading;

    #[test]
    fn parse_and_render() {
        let t = Template::parse("CPU {cpu.temp} · {gpu.usage:1} {ram.used:n} {{x}} {time:%H}");
        assert_eq!(t.sensors().collect::<Vec<_>>(), vec!["cpu.temp", "gpu.usage", "ram.used"]);
        let mut r = Readings::default();
        r.insert("cpu.temp", Reading { value: 61.6, unit: Unit::Celsius });
        r.insert("gpu.usage", Reading { value: 42.25, unit: Unit::Percent });
        r.insert("ram.used", Reading { value: 8.0 * 1024.0 * 1024.0 * 1024.0, unit: Unit::Bytes });
        let now = Local::now();
        let mut s = String::new();
        t.render(&mut s, &r, &now, TempUnit::Celsius);
        assert!(s.starts_with("CPU 62°C · 42.2% 8.0 {x} "), "{s}");
        assert_eq!(t.time_resolution(), Some(60));
        assert_eq!(Template::parse("{time:%H:%M:%S}").time_resolution(), Some(1));
        let mut s2 = String::new();
        Template::parse("{missing}").render(&mut s2, &r, &now, TempUnit::Celsius);
        assert_eq!(s2, "--");
        Template::parse("{cpu.temp}").render(&mut s2, &r, &now, TempUnit::Fahrenheit);
        assert_eq!(s2, "143°F");
    }
}
