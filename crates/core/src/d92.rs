//! Wire protocol of the "D92" 9.16″ 1920×462 USB bar: a HOTSPOTEK/MiraBox design
//! that several brands sell as their own, YEAH MAGIC's Crystal 9.16 among them.
//!
//! It is not a monitor. It shows up as a vendor-defined HID device that takes
//! JPEGs. Worked out by the projects listed in the README, and compared with YEAH
//! MAGIC's own Windows software; in short:
//!
//! * Everything is a 1024-byte output report without a report id, zero-padded.
//!   Commands start with `CRT\0\0` and a word. The device never answers.
//! * A picture is `CRT\0\0DRA`, the total length (u32 big-endian, **including**
//!   this 32-byte header) and `B1`, with the JPEG following straight on. A wrong
//!   length is dropped without a word.
//! * The JPEG is 462×1920, i.e. the landscape picture turned 90° clockwise:
//!   baseline, standard Huffman tables, at most 512 KiB. (YEAH MAGIC's software
//!   starts out turning it the other way. Which one is upright depends on how the
//!   screen is mounted.)
//! * Without `CONNECT` for ~8 s the device restarts and shows its stored picture.
//!
//! Commands that must never be sent, and so don't exist here: `SCREEN` with a 0
//! ("extended screen": every picture is ignored from then on) and `LOG` (writes to
//! flash; one of its modes overwrites the boot logo for good).

use crate::hidraw::{Hid, HidNode};
use std::time::Duration;

pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 462;

/// Length of every report, without the report id.
pub const REPORT_LEN: usize = 1024;
pub const HEADER_LEN: usize = 32;
/// Largest JPEG known to be accepted.
pub const MAX_FRAME_BYTES: usize = 512 << 10;
/// What the USB link carries, measured by others at about 2.2 MB/s.
pub const BYTES_PER_SEC: usize = 2_000_000;

/// A picture is only drawn a moment after it has arrived. If the next one starts
/// before that, the first never shows.
pub const FRAME_GAP: Duration = Duration::from_millis(4);
/// How often to send `keepalive`.
pub const KEEPALIVE: Duration = Duration::from_secs(2);
/// Pause after `wake`, as the vendor's software does. The whole sequence (wake,
/// pause, backlight, pictures) also revives a panel that has gone black.
pub const WAKE_PAUSE: Duration = Duration::from_millis(450);

/// USB ids of this panel and the brands that sell it with them. All three were
/// seen on real screens. That YEAH MAGIC uses MiraBox's is what its own Windows
/// software says.
pub const KNOWN: &[(u16, u16, &str)] =
    &[(0x2100, 0x0006, "upHere D92"), (0x5548, 0x1011, "YEAH MAGIC Crystal 9.16 and MiraBox D92"), (0x1800, 0x3012, "darkFlash V92")];
/// HID usage page of the interface that takes the commands above.
pub const USAGE_PAGE: u16 = 0xFFA0;

/// How large a JPEG may be if the next one is due in `ms` milliseconds. Never so
/// small that the picture falls apart: skipping a frame looks better than that.
pub fn frame_budget(ms: f32) -> usize {
    let sending = ms - FRAME_GAP.as_secs_f32() * 1000.0 - 1.0;
    ((BYTES_PER_SEC as f32 / 1000.0 * sending) as usize).clamp(24 << 10, MAX_FRAME_BYTES)
}

fn command(word: &[u8], args: &[u8]) -> [u8; REPORT_LEN] {
    let mut r = [0u8; REPORT_LEN];
    r[..3].copy_from_slice(b"CRT");
    r[5..5 + word.len()].copy_from_slice(word);
    r[5 + word.len()..5 + word.len() + args.len()].copy_from_slice(args);
    r
}

/// Screen on.
pub fn wake() -> [u8; REPORT_LEN] {
    command(b"DIS", &[])
}

/// Screen off. It stays dark, even while pictures keep coming, until `wake`.
pub fn sleep() -> [u8; REPORT_LEN] {
    command(b"HAN", &[])
}

/// Backlight, 0–100 %.
pub fn backlight(percent: u8) -> [u8; REPORT_LEN] {
    command(b"LIG", &[0, 0, percent.min(100)])
}

/// Tells the device that we are still here.
pub fn keepalive() -> [u8; REPORT_LEN] {
    command(b"CONNECT", &[])
}

/// Show our pictures again after another program has switched to "extended screen".
/// YEAH MAGIC's software sends this at every start, but screens work without it.
pub fn leave_extended_screen() -> [u8; REPORT_LEN] {
    command(b"SCREEN", &[1])
}

/// Header of a picture whose JPEG is `len` bytes long.
pub fn frame_header(len: usize) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..3].copy_from_slice(b"CRT");
    h[5..8].copy_from_slice(b"DRA");
    h[8..12].copy_from_slice(&((HEADER_LEN + len) as u32).to_be_bytes());
    h[12] = 0xB1;
    h
}

/// The firmware version inside an input report, e.g. `V25.upHere_gamingD92.02.014`.
pub fn parse_firmware(report: &[u8]) -> Option<String> {
    let text = report.split(|b| *b == 0).next()?;
    (!text.is_empty() && text.iter().all(u8::is_ascii_graphic)).then(|| String::from_utf8_lossy(text).into_owned())
}

/// Ask the device for its firmware version. Right after another program was
/// sending pictures the first answers can be something else.
pub fn read_firmware(hid: &Hid) -> Option<String> {
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(50));
        }
        match hid.input_report(512) {
            Ok(r) => match parse_firmware(&r) {
                None => continue,
                version => return version,
            },
            Err(e) => {
                log::debug!("firmware version: {e}");
                return None;
            }
        }
    }
    None
}

/// Why a HID device is taken for the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    /// The user named this USB id in the settings.
    Chosen,
    /// Its id is in `KNOWN`.
    Known(&'static str),
    /// It has the right interface but an id we haven't seen. Stream Dock keypads
    /// look the same, so its firmware has to say "D92" before we send anything.
    Lookalike,
}

/// Is this HID interface (possibly) the screen?
pub fn identify(n: &HidNode, chosen: Option<(u16, u16)>) -> Option<Match> {
    if n.output_len < REPORT_LEN {
        return None;
    }
    if let Some(id) = chosen {
        return ((n.vid, n.pid) == id).then_some(Match::Chosen);
    }
    if n.usage_page != USAGE_PAGE {
        return None;
    }
    let known = KNOWN.iter().find(|k| (k.0, k.1) == (n.vid, n.pid));
    Some(known.map_or(Match::Lookalike, |k| Match::Known(k.2)))
}

/// Does a lookalike's firmware confirm that it is a D92?
pub fn firmware_is_d92(firmware: Option<&str>) -> bool {
    firmware.is_some_and(|f| f.contains("D92"))
}

/// The HID devices plugged in that may be the screen, best match first.
pub fn candidates(nodes: Vec<HidNode>, chosen: Option<(u16, u16)>) -> Vec<(HidNode, Match)> {
    let mut found: Vec<(HidNode, Match)> = nodes.into_iter().filter_map(|n| identify(&n, chosen).map(|m| (n, m))).collect();
    // A chosen device may have several interfaces: the usual usage page wins.
    found.sort_by_key(|(n, m)| (*m == Match::Lookalike, n.usage_page != USAGE_PAGE));
    found
}

/// Do the udev rules that come with pv360 let the user open this device? They
/// cover the known ids and everything whose maker is HOTSPOTEK, usually spelled
/// "HOTSPOTEKUSB". The vendor's software goes by the same beginning.
pub fn has_udev_rule(n: &HidNode) -> bool {
    KNOWN.iter().any(|k| (k.0, k.1) == (n.vid, n.pid)) || n.title.starts_with("HOTSPOTEK")
}

/// What to do about a screen that the user isn't allowed to open.
pub fn access_hint(n: &HidNode) -> String {
    if has_udev_rule(n) {
        "Install pv360's udev rules by running ./install.sh, then replug the screen.".into()
    } else {
        format!("It needs a udev rule of its own, which this shows: pv360 screen use {}", n.usb_id())
    }
}

/// Parse a "vvvv:pppp" USB id.
pub fn parse_usb_id(s: &str) -> Option<(u16, u16)> {
    let (v, p) = s.trim().split_once(':')?;
    let hex = |s: &str| if s.bytes().all(|b| b.is_ascii_hexdigit()) { u16::from_str_radix(s, 16).ok() } else { None };
    Some((hex(v)?, hex(p)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(vid: u16, pid: u16, usage_page: u16, output_len: usize) -> HidNode {
        HidNode { name: format!("{vid:04x}{usage_page:04x}"), instance: String::new(), vid, pid, title: String::new(), usage_page, output_len }
    }

    #[test]
    fn commands_match_captured_bytes() {
        assert_eq!(&wake()[..9], b"CRT\0\0DIS\0");
        assert_eq!(&sleep()[..9], b"CRT\0\0HAN\0");
        assert_eq!(&backlight(50)[..12], b"CRT\0\0LIG\0\0\x32\0");
        assert_eq!(backlight(250)[10], 100);
        assert_eq!(&keepalive()[..13], b"CRT\0\0CONNECT\0");
        assert!(wake()[8..].iter().all(|b| *b == 0));
        // With a 0 at the end it would do the opposite.
        assert_eq!(&leave_extended_screen()[..13], b"CRT\0\0SCREEN\x01\0");
    }

    /// Header of a frame that is known to have worked on a real panel.
    #[test]
    fn frame_header_matches_a_known_good_frame() {
        let h = frame_header(14547);
        assert_eq!(h[..13], [0x43, 0x52, 0x54, 0, 0, 0x44, 0x52, 0x41, 0, 0, 0x38, 0xf3, 0xb1]);
        assert!(h[13..].iter().all(|b| *b == 0));
        assert_eq!((HEADER_LEN + 14547).div_ceil(REPORT_LEN), 15);
    }

    #[test]
    fn frame_budgets() {
        // At 24 fps a frame and the gap after it have to fit into 41.7 ms.
        let b = frame_budget(1000.0 / 24.0);
        assert!((70_000..75_000).contains(&b), "{b}");
        assert_eq!(frame_budget(5000.0), MAX_FRAME_BYTES);
        assert_eq!(frame_budget(-3.0), 24 << 10);
    }

    #[test]
    fn firmware_strings() {
        let mut r = b"V25.upHere_gamingD92.02.014".to_vec();
        r.resize(512, 0);
        assert_eq!(parse_firmware(&r).as_deref(), Some("V25.upHere_gamingD92.02.014"));
        assert_eq!(parse_firmware(&[0; 16]), None);
        assert_eq!(parse_firmware(&[0xFF, 1, 0]), None);
        assert_eq!(parse_firmware(&[]), None);
        assert!(firmware_is_d92(Some("V25.D92.02.016")));
        assert!(!firmware_is_d92(Some("V25.D69E_LLT.01.007")) && !firmware_is_d92(None));
    }

    #[test]
    fn only_plausible_devices_are_considered() {
        let keyboard = node(0x046d, 0xc53f, 0x0001, 1);
        let keypad = node(0x5548, 0x6670, USAGE_PAGE, 1024);
        let (screen, known) = (node(0x5548, 0x1011, USAGE_PAGE, 1024), Match::Known(KNOWN[1].2));
        assert_eq!(candidates(vec![keyboard.clone()], None), []);
        assert_eq!(identify(&keypad, None), Some(Match::Lookalike));
        // A known id comes before a lookalike, whatever the order. The lookalike stays on
        // the list: which of several is the screen, only their firmware tells.
        let both = candidates(vec![keypad.clone(), screen.clone()], None);
        assert_eq!(both, [(screen.clone(), known), (keypad.clone(), Match::Lookalike)]);
        // One firmware version announces 3072-byte reports.
        assert_eq!(identify(&node(0x5548, 0x1011, USAGE_PAGE, 3072), None), Some(known));
        // Naming an id restricts it to that id, and picks the interface that takes frames.
        let odd = [node(0x1234, 0x5678, 0x0001, 8), node(0x1234, 0x5678, 0xFF00, 1024), screen];
        assert_eq!(candidates(odd.to_vec(), Some((0x1234, 0x5678))), [(odd[1].clone(), Match::Chosen)]);
        assert_eq!(candidates(vec![keyboard], Some((0x046d, 0xc53f))), []);
    }

    #[test]
    fn usb_ids() {
        assert_eq!(parse_usb_id("2100:0006"), Some((0x2100, 6)));
        assert_eq!(parse_usb_id(" 87ad:70DB "), Some((0x87ad, 0x70db)));
        for bad in ["", "2100", "2100:", "x:y", "12345:1", "+1:2"] {
            assert_eq!(parse_usb_id(bad), None, "{bad:?}");
        }
    }
}
