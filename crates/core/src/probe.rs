//! Looks for the YEAH MAGIC screen on the USB bus and says in plain words what
//! it found: for the day a new screen arrives, and for when one doesn't work.

use crate::d92::{self, Match};
use crate::hidraw::{self, HidNode};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Good,
    Problem,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub text: String,
    /// Set if this might be the screen, but only the user can tell: its USB id.
    pub candidate: Option<String>,
}

impl Finding {
    fn new(level: Level, text: impl Into<String>) -> Finding {
        Finding { level, text: text.into(), candidate: None }
    }
}

/// Displays of the same kind and size that speak another language.
const OTHERS: &[(u16, u16, &str)] = &[
    (0x2100, 0x0027, "a D69 (6.9″, 480×1280), the smaller sibling of this screen"),
    (0x33C3, 0x7788, "a USB serial display (Jungle Leopard, MAJESTY and others)"),
    (0x33C3, 0x7792, "a USB serial display (Jungle Leopard, MAJESTY and others)"),
    (0x33C3, 0xF101, "an Ajazz USB serial display"),
    (0x1CBE, 0x0092, "a TURZX 9.2″ display"),
    (0x0416, 0x5408, "a Thermalright Trofeo Vision display"),
    (0x0416, 0x5409, "a Thermalright Trofeo Vision display"),
    (0x1D6B, 0x0103, "a display or gadget that runs Linux itself (AIGO and others)"),
];

/// A USB device as sysfs describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    /// Its place on the bus, e.g. `1-4`.
    pub port: String,
    pub vid: u16,
    pub pid: u16,
    pub title: String,
    /// Class, subclass and protocol of each interface, and its driver.
    pub interfaces: Vec<String>,
}

fn attr(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn dirs(path: &str) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

/// Everything on the USB bus except hubs.
pub fn usb_devices() -> Vec<UsbDevice> {
    const USB: &str = "/sys/bus/usb/devices";
    let all = dirs(USB);
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    all.iter()
        .filter_map(|dir| {
            let id = |a: &str| u16::from_str_radix(&attr(dir, a), 16).ok();
            let (vid, pid) = (id("idVendor")?, id("idProduct")?);
            if attr(dir, "bDeviceClass") == "09" {
                return None;
            }
            let port = name(dir);
            let interfaces = all
                .iter()
                .filter(|i| name(i).starts_with(&format!("{port}:")))
                .map(|i| {
                    let driver = fs::read_link(i.join("driver")).map(|d| name(&d)).unwrap_or_else(|_| "no driver".into());
                    format!("{}/{}/{} ({driver})", attr(i, "bInterfaceClass"), attr(i, "bInterfaceSubClass"), attr(i, "bInterfaceProtocol"))
                })
                .collect();
            Some(UsbDevice { port, vid, pid, title: format!("{} {}", attr(dir, "manufacturer"), attr(dir, "product")).trim().to_string(), interfaces })
        })
        .collect()
}

/// Is this mode a bar of the size we are looking for? ("1920x462", "480x1920", …)
fn bar_mode(mode: &str) -> bool {
    let Some((w, h)) = mode.trim().split_once('x') else { return false };
    let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.trim_end_matches('i').parse::<u32>()) else { return false };
    w.max(h) == 1920 && (400..=520).contains(&w.min(h))
}

/// Look for the screen. `chosen` is the USB id from the settings. `busy` is the
/// id of a screen the daemon is already driving, which is then left alone.
pub fn run(chosen: Option<(u16, u16)>, busy: Option<&str>) -> Vec<Finding> {
    let mut out: Vec<Finding> = hidraw::list().iter().filter_map(|n| describe(n, chosen, busy)).collect();
    if let Some((v, p)) = chosen
        && out.is_empty()
    {
        let text = format!("The settings say to use {v:04x}:{p:04x}, which isn't plugged in or doesn't take pictures.");
        out.push(Finding::new(Level::Problem, text));
    }
    for d in usb_devices() {
        if let Some(o) = OTHERS.iter().find(|o| (o.0, o.1) == (d.vid, d.pid)) {
            out.push(Finding::new(Level::Problem, format!("{:04x}:{:04x} is {}. pv360 can't drive that kind.", d.vid, d.pid, o.2)));
        }
    }
    for c in dirs("/sys/class/drm") {
        if attr(&c, "status") == "connected"
            && let Some(mode) = attr(&c, "modes").lines().find(|m| bar_mode(m))
        {
            let text = format!(
                "{} is a real {mode} monitor. It doesn't need pv360: set it up in System Settings › Display & Monitor.",
                c.file_name().unwrap_or_default().to_string_lossy()
            );
            out.push(Finding::new(Level::Info, text));
        }
    }
    out
}

/// What there is to say about a HID device that may be the screen.
fn describe(n: &HidNode, chosen: Option<(u16, u16)>, busy: Option<&str>) -> Option<Finding> {
    let how = d92::identify(n, chosen)?;
    let id = n.usb_id();
    let what = match how {
        Match::Known(brand) => format!("{id} is a supported screen (sold as {brand})"),
        Match::Chosen => format!("{id} “{}” is the screen you chose", n.title),
        Match::Lookalike => format!("{id} “{}” has the same kind of interface", n.title),
    };
    if busy == Some(&id) {
        let text = format!("{what}, and pv360d is driving it. If it shows nothing or the wrong picture, try: pv360 screen reconnect");
        return Some(Finding::new(Level::Good, text));
    }
    let maybe = |text: String| Finding { level: Level::Problem, text, candidate: (how == Match::Lookalike).then(|| id.clone()) };
    let hid = match n.open() {
        Ok(h) => h,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            return Some(maybe(format!("{what}, but your user may not open {}. {}", n.path().display(), d92::access_hint(n))));
        }
        Err(e) => return Some(maybe(format!("{what}, but opening {} failed: {e}", n.path().display()))),
    };
    let firmware = d92::read_firmware(&hid);
    let version = firmware.as_deref().map_or("Its firmware version can't be read".into(), |f| format!("Firmware {f}"));
    if how != Match::Lookalike || d92::firmware_is_d92(firmware.as_deref()) {
        return Some(Finding::new(Level::Good, format!("{what}. {version}.")));
    }
    Some(maybe(format!("{what}, but it doesn't say that it is a D92. {version}.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_modes() {
        for m in ["1920x462", "462x1920", "1920x480", "480x1920"] {
            assert!(bar_mode(m), "{m}");
        }
        for m in ["1920x1080", "1080x1920", "2560x1440", "480x480", "", "1920", "x"] {
            assert!(!bar_mode(m), "{m}");
        }
    }

    #[test]
    fn a_driven_screen_is_not_opened() {
        // This node doesn't exist, so opening it would show up as a problem.
        let (name, title) = ("hidraw-none".to_string(), "X".to_string());
        let n = HidNode { instance: name.clone(), name, vid: 0x5548, pid: 0x1011, title, usage_page: d92::USAGE_PAGE, output_len: 1024 };
        assert_eq!(describe(&n, None, Some("5548:1011")).unwrap().level, Level::Good);
        let f = describe(&n, None, None).unwrap();
        assert_eq!((f.level, f.candidate), (Level::Problem, None));
        // For an unknown id the user gets to decide.
        let odd = HidNode { vid: 0x1234, ..n };
        assert_eq!(describe(&odd, None, None).unwrap().candidate.as_deref(), Some("1234:1011"));
        assert_eq!(describe(&odd, Some((0x1234, 0x1011)), None).unwrap().candidate, None);
        assert_eq!(describe(&odd, Some((0x9999, 0x1011)), None), None);
    }

    /// Only checks that reading this machine's sysfs works.
    #[test]
    fn runs_on_this_machine() {
        run(None, None);
        assert!(usb_devices().iter().all(|d| !d.port.is_empty()));
    }
}
