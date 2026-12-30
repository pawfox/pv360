//! User configuration: what a display shows and how. Each display has its own
//! TOML file (see `paths::config_file`); saved themes are the same format.

use crate::display::Display;
use crate::render::JpegFormat;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;

/// An sRGB colour with alpha, written as `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b, 255)
    }
    pub const WHITE: Rgba = Rgba::rgb(255, 255, 255);
    pub const BLACK: Rgba = Rgba::rgb(0, 0, 0);

    pub fn to_hex(self) -> String {
        if self.3 == 255 {
            format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.0, self.1, self.2, self.3)
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            6 => Some(Rgba(byte(0)?, byte(2)?, byte(4)?, 255)),
            8 => Some(Rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            3 => {
                let n = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|v| v * 17);
                Some(Rgba(n(0)?, n(1)?, n(2)?, 255))
            }
            _ => None,
        }
    }

    /// Linear blend towards `other` by `t` (0..=1).
    pub fn lerp(self, other: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgba(l(self.0, other.0), l(self.1, other.1), l(self.2, other.2), l(self.3, other.3))
    }

    pub fn with_alpha(self, a: u8) -> Rgba {
        Rgba(self.0, self.1, self.2, a)
    }
}

impl Serialize for Rgba {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgba::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("bad colour {s:?}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    Color,
    #[default]
    Gradient,
    /// An imported image, GIF or video (see `media`).
    Media,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Background {
    pub kind: BackgroundKind,
    pub color: Rgba,
    pub color2: Rgba,
    /// Gradient direction in degrees (0 = left→right, 90 = top→bottom).
    pub angle: f32,
    /// Radial gradient instead of linear.
    pub radial: bool,
    /// Name of the imported media pack.
    pub media: String,
    /// Playback speed multiplier for animated media.
    pub speed: f32,
    /// Darken media by this much (0–100 %), handy to keep overlays readable.
    pub dim: u8,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            kind: BackgroundKind::Gradient,
            color: Rgba::rgb(0x0b, 0x10, 0x20),
            color2: Rgba::rgb(0x1d, 0x26, 0x4a),
            angle: 90.0,
            radial: true,
            media: String::new(),
            speed: 1.0,
            dim: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WidgetKind {
    /// Text with `{sensor}` / `{time:%H:%M}` placeholders (clock, date, labels, values).
    #[default]
    Text,
    /// Circular gauge driven by a sensor.
    Ring,
    /// Horizontal bar gauge driven by a sensor.
    Bar,
    /// Line graph of a sensor's recent history.
    Graph,
    /// Analog clock face.
    AnalogClock,
    /// Rounded rectangle, used as a card behind other widgets.
    Panel,
}

impl WidgetKind {
    pub const ALL: [WidgetKind; 6] = [WidgetKind::Text, WidgetKind::Ring, WidgetKind::Bar, WidgetKind::Graph, WidgetKind::AnalogClock, WidgetKind::Panel];
    pub fn label(self) -> &'static str {
        match self {
            WidgetKind::Text => "Text",
            WidgetKind::Ring => "Ring gauge",
            WidgetKind::Bar => "Bar gauge",
            WidgetKind::Graph => "Graph",
            WidgetKind::AnalogClock => "Analog clock",
            WidgetKind::Panel => "Panel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FontKind {
    Regular,
    #[default]
    Bold,
    /// Monospaced digits: numbers don't jiggle when they change.
    Mono,
}

impl FontKind {
    pub const ALL: [FontKind; 3] = [FontKind::Regular, FontKind::Bold, FontKind::Mono];
    pub fn label(self) -> &'static str {
        match self {
            FontKind::Regular => "Regular",
            FontKind::Bold => "Bold",
            FontKind::Mono => "Mono",
        }
    }
}

/// One element drawn on the panel. All widgets are positioned by their
/// centre (`x`, `y`), except left/right aligned text which anchors on that edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Widget {
    pub kind: WidgetKind,
    /// Shown in the editor's layer list.
    pub name: String,
    pub visible: bool,
    pub x: f32,
    pub y: f32,
    /// Text template. `{cpu.temp}`, `{gpu.usage:1}` (1 decimal),
    /// `{ram.used:n}` (no unit), `{time:%H:%M}` (strftime).
    /// For rings it is drawn in the centre.
    pub text: String,
    /// Sensor id for gauges and graphs.
    pub sensor: String,
    pub size: f32,
    pub font: FontKind,
    pub align: Align,
    pub color: Rgba,
    /// Fill colour of gauges / graph line / clock hands.
    pub accent: Color2,
    /// Background track of gauges, fill of panels.
    pub track: Rgba,
    pub min: f32,
    pub max: f32,
    /// Above this the accent turns `warn_color`; above `crit` it turns `crit_color`.
    pub warn: Option<f32>,
    pub crit: Option<f32>,
    pub radius: f32,
    pub thickness: f32,
    pub width: f32,
    pub height: f32,
    /// Ring start angle (degrees, 0 = 12 o'clock, clockwise) and sweep.
    pub start_angle: f32,
    pub sweep: f32,
    /// Number of history samples a graph shows.
    pub samples: u32,
    /// Analog clock: draw the seconds hand.
    pub seconds: bool,
}

/// Gauge fill: a solid colour or a two-stop gradient along the gauge.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Color2 {
    pub from: Rgba,
    pub to: Rgba,
    pub gradient: bool,
}

impl Default for Color2 {
    fn default() -> Self {
        Color2 { from: Rgba::rgb(0x3d, 0xd6, 0xf5), to: Rgba::rgb(0x8b, 0x5c, 0xf6), gradient: true }
    }
}

impl Color2 {
    pub fn solid(c: Rgba) -> Self {
        Color2 { from: c, to: c, gradient: false }
    }
    pub fn grad(a: Rgba, b: Rgba) -> Self {
        Color2 { from: a, to: b, gradient: true }
    }
    pub fn at(&self, t: f32) -> Rgba {
        if self.gradient { self.from.lerp(self.to, t) } else { self.from }
    }
}

impl Default for Widget {
    fn default() -> Self {
        Widget {
            kind: WidgetKind::Text,
            name: String::new(),
            visible: true,
            x: 240.0,
            y: 240.0,
            text: String::new(),
            sensor: "cpu.temp".into(),
            size: 32.0,
            font: FontKind::Bold,
            align: Align::Center,
            color: Rgba::WHITE,
            accent: Color2::default(),
            track: Rgba(255, 255, 255, 28),
            min: 0.0,
            max: 100.0,
            warn: None,
            crit: None,
            radius: 90.0,
            thickness: 14.0,
            width: 300.0,
            height: 14.0,
            start_angle: 225.0,
            sweep: 270.0,
            samples: 60,
            seconds: true,
        }
    }
}

impl Widget {
    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match self.kind {
            WidgetKind::Text => {
                let mut t: String = self.text.chars().take(40).collect();
                if self.text.chars().nth(40).is_some() {
                    t.pop();
                    t.push('…');
                }
                if t.is_empty() { "Text".into() } else { t }
            }
            WidgetKind::Ring | WidgetKind::Bar | WidgetKind::Graph => {
                format!("{} · {}", self.kind.label(), self.sensor)
            }
            k => k.label().into(),
        }
    }

    /// Accent colour for the current value, honouring warn/crit thresholds.
    pub fn accent_for(&self, value: Option<f64>, t: f32, warn: Rgba, crit: Rgba) -> Rgba {
        if let Some(v) = value {
            let v = v as f32;
            if self.crit.is_some_and(|c| v >= c) {
                return crit;
            }
            if self.warn.is_some_and(|w| v >= w) {
                return warn;
            }
        }
        self.accent.at(t)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NightAction {
    /// Black screen.
    #[default]
    Off,
    /// Lower brightness.
    Dim,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NightMode {
    pub enabled: bool,
    /// Local time, "HH:MM".
    pub start: String,
    pub end: String,
    pub action: NightAction,
    pub brightness: u8,
}

impl Default for NightMode {
    fn default() -> Self {
        NightMode { enabled: false, start: "23:00".into(), end: "07:00".into(), action: NightAction::Dim, brightness: 15 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alert {
    pub enabled: bool,
    pub sensor: String,
    pub threshold: f32,
    pub color: Rgba,
    /// Flash the border while the alert is active (otherwise steady).
    pub pulse: bool,
}

impl Default for Alert {
    fn default() -> Self {
        Alert { enabled: true, sensor: "cpu.temp".into(), threshold: 90.0, color: Rgba::rgb(0xff, 0x3b, 0x3b), pulse: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TempUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The display these settings are made for.
    #[serde(skip_serializing_if = "Display::is_cooler")]
    pub display: Display,
    /// Shown in the GUI; set when a theme is applied.
    pub theme_name: String,
    pub screen_on: bool,
    /// Brightness, 0–100 %.
    pub brightness: u8,
    /// Clockwise rotation of the picture on the glass: 0, 90, 180, 270.
    pub rotation: u16,
    pub jpeg_quality: u8,
    /// Cap for animated backgrounds.
    pub max_fps: u8,
    /// How often sensors are read.
    pub sensor_interval_ms: u32,
    /// How often an unchanged frame is re-sent so the panel keeps showing it.
    pub keepalive_ms: u32,
    /// Screen only: send colour at full resolution. Sharper coloured text, but
    /// bigger frames, and not confirmed on every model.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full_chroma: bool,
    /// Screen only: the USB id ("vvvv:pppp") to drive when pv360 doesn't
    /// recognise the screen by itself.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub usb_id: String,
    pub temp_unit: TempUnit,
    /// Contrasting outline behind text when the background is an image/GIF/video.
    pub text_outline: bool,
    /// Colours gauges switch to past their warn / crit thresholds.
    pub warn_color: Rgba,
    pub crit_color: Rgba,
    pub background: Background,
    pub widgets: Vec<Widget>,
    pub night: NightMode,
    pub alert: Alert,
}

impl Default for Config {
    fn default() -> Self {
        let mut c = Config {
            display: Display::Cooler,
            theme_name: String::new(),
            screen_on: true,
            brightness: 100,
            rotation: 0,
            jpeg_quality: 97,
            max_fps: 30,
            sensor_interval_ms: 1000,
            keepalive_ms: 500,
            full_chroma: false,
            usb_id: String::new(),
            temp_unit: TempUnit::Celsius,
            text_outline: true,
            warn_color: Rgba::rgb(0xff, 0xb0, 0x20),
            crit_color: Rgba::rgb(0xff, 0x3b, 0x3b),
            background: Background::default(),
            widgets: Vec::new(),
            night: NightMode::default(),
            alert: Alert::default(),
        };
        crate::presets::apply(&mut c, "Dashboard");
        c
    }
}

/// Overlay `new` on `base`, table by table.
fn merge(base: &mut toml::Table, new: toml::Table) {
    for (key, value) in new {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(n)) => merge(b, n),
            (_, value) => _ = base.insert(key, value),
        }
    }
}

impl Config {
    pub fn default_for(display: Display) -> Config {
        let mut c = Config::default();
        if display == Display::Screen {
            c.display = display;
            // Four times the pixels of the cooler's LCD over a slower link.
            c.jpeg_quality = 88;
            c.keepalive_ms = 1000;
            crate::presets::apply(&mut c, "Dashboard");
        }
        c
    }

    /// Width and height of the picture this config describes.
    pub fn canvas(&self) -> (usize, usize) {
        self.display.canvas(self.rotation)
    }

    /// How to encode a frame that, if something is moving, has `send_ms`
    /// milliseconds to get to the display.
    pub fn jpeg_format(&self, send_ms: Option<f32>) -> JpegFormat {
        JpegFormat { quality: self.jpeg_quality, full_chroma: self.display.is_cooler() || self.full_chroma, max_bytes: self.display.max_frame_bytes(send_ms) }
    }

    /// Take over the look of a theme; device settings stay as they are.
    pub fn apply_theme(&mut self, t: Config, name: &str) {
        self.background = t.background;
        self.widgets = t.widgets;
        self.warn_color = t.warn_color;
        self.crit_color = t.crit_color;
        self.theme_name = name.to_string();
    }

    /// Clamp everything into the ranges the daemon can honour.
    pub fn sanitize(&mut self) {
        self.brightness = self.brightness.min(100);
        self.rotation = match self.rotation % 360 {
            r @ (0 | 90 | 180 | 270) => r,
            r => (r / 90) * 90,
        };
        self.jpeg_quality = self.jpeg_quality.clamp(40, 100);
        self.max_fps = self.max_fps.clamp(1, 60);
        self.sensor_interval_ms = self.sensor_interval_ms.clamp(250, 60_000);
        self.keepalive_ms = self.keepalive_ms.clamp(100, 2_000);
        self.usb_id = crate::d92::parse_usb_id(&self.usb_id).map_or(String::new(), |(v, p)| format!("{v:04x}:{p:04x}"));
        self.night.brightness = self.night.brightness.min(100);
        self.background.dim = self.background.dim.min(100);
        if !(self.background.speed > 0.05 && self.background.speed < 20.0) {
            self.background.speed = 1.0;
        }
        for w in &mut self.widgets {
            w.size = w.size.clamp(4.0, 400.0);
            w.samples = w.samples.clamp(2, 600);
            w.thickness = w.thickness.max(1.0);
            w.radius = w.radius.max(2.0);
            w.width = w.width.max(2.0);
            w.height = w.height.max(1.0);
        }
    }

    /// Parse settings or a theme for `display`. Files that don't name a display
    /// are the cooler's, so a layout can't end up on the wrong one.
    pub fn parse(display: Display, s: &str) -> Result<Config, String> {
        let mut c: Config = toml::from_str(s).map_err(|e| e.to_string())?;
        if c.display != display {
            return Err(format!("made for the {} (it needs the line: display = \"{display}\")", c.display));
        }
        if display == Display::Screen {
            // What the file leaves out takes the screen's defaults, not the cooler's.
            let mut t = toml::Table::try_from(Config::default_for(display)).map_err(|e| e.to_string())?;
            merge(&mut t, toml::from_str(s).map_err(|e| e.to_string())?);
            c = t.try_into().map_err(|e: toml::de::Error| e.to_string())?;
        }
        c.sanitize();
        Ok(c)
    }

    pub fn load(display: Display, path: &Path) -> Result<Config, String> {
        let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Config::parse(display, &s).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn load_or_default(display: Display, path: &Path) -> Config {
        match Config::load(display, path) {
            Ok(c) => c,
            Err(e) => {
                if path.exists() {
                    log::warn!("config unreadable, using defaults: {e}");
                }
                Config::default_for(display)
            }
        }
    }

    /// Atomically write the config (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let s = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::paths::write_atomic(path, s.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_roundtrip() {
        assert_eq!(Rgba::parse("#ff8000"), Some(Rgba(255, 128, 0, 255)));
        assert_eq!(Rgba::parse("ff800080"), Some(Rgba(255, 128, 0, 128)));
        assert_eq!(Rgba::parse("#fff"), Some(Rgba::WHITE));
        assert_eq!(Rgba(1, 2, 3, 4).to_hex(), "#01020304");
    }

    #[test]
    fn toml_roundtrip() {
        let c = Config::default();
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(c, back);
        // Partial files fill in defaults.
        let p: Config = toml::from_str("brightness = 40\n").unwrap();
        assert_eq!(p.brightness, 40);
        assert_eq!(p.jpeg_quality, 97);
    }

    #[test]
    fn the_coolers_file_says_nothing_about_the_screen() {
        let s = toml::to_string_pretty(&Config::default()).unwrap();
        for key in ["display", "full_chroma", "usb_id"] {
            assert!(!s.contains(key), "{key} leaked into the cooler's config");
        }
    }

    #[test]
    fn screen_config() {
        let mut c = Config::default_for(Display::Screen);
        c.usb_id = "1234:5678".into();
        c.full_chroma = true;
        let s = toml::to_string_pretty(&c).unwrap();
        assert_eq!(Config::parse(Display::Screen, &s).unwrap(), c);
        // Left-out keys take the screen's defaults, not the cooler's.
        let p = Config::parse(Display::Screen, "display = \"screen\"\nbrightness = 40\n[background]\ndim = 5\n").unwrap();
        let mut want = Config::default_for(Display::Screen);
        want.brightness = 40;
        want.background.dim = 5;
        assert_eq!(p, want);
        // A USB id that isn't one counts as not set.
        c.usb_id = "87AD:70db".into();
        c.sanitize();
        assert_eq!(c.usb_id, "87ad:70db");
        c.usb_id = "the big one".into();
        c.sanitize();
        assert_eq!(c.usb_id, "");
        // A layout made for one display is refused by the other.
        assert!(Config::parse(Display::Cooler, &s).unwrap_err().contains("made for the screen"));
        let cooler = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(Config::parse(Display::Screen, &cooler).unwrap_err().contains("made for the cooler"));
        assert!(Config::parse(Display::Screen, "brightness = \"x\"").unwrap_err().contains("line 1"));
    }
}
