//! Driver for the YEAH MAGIC bar and other D92 screens, over `/dev/hidraw*`.
//! See `pv360_core::d92` for the protocol.

use crate::panel::Panel;
use pv360_core::d92::{self, HEADER_LEN, Match, REPORT_LEN};
use pv360_core::hidraw::{self, Hid, HidNode};
use pv360_core::ipc::Status;
use std::io::ErrorKind;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Bar {
    hid: Hid,
    /// One output report, behind the report id (always 0).
    report: [u8; 1 + REPORT_LEN],
    frame: Vec<u8>,
    /// When the last frame had been written.
    frame_end: Option<Instant>,
    next_keepalive: Instant,
    dark: bool,
    usb_id: String,
    firmware: Option<String>,
}

/// Lookalikes that are no D92 going by their firmware, and its version. They may
/// well be in use by another program, so each is asked only once per plug-in.
static ASKED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn find(usb_id: &str) -> Vec<(HidNode, Match)> {
    d92::candidates(hidraw::list(), d92::parse_usb_id(usb_id))
}

pub fn present(usb_id: &str) -> bool {
    !find(usb_id).is_empty()
}

impl Bar {
    /// Find the screen and wake it up. `usb_id` is the one from the settings,
    /// empty to go by what pv360 recognises. For `rescue` see `panel::open`.
    pub fn open(usb_id: &str, rescue: bool) -> Result<Bar, String> {
        let found = find(usb_id);
        ASKED.lock().unwrap().retain(|a| found.iter().any(|(n, _)| n.instance == a.0));
        let mut error = None;
        for (node, how) in &found {
            match Bar::connect(node, *how, rescue) {
                Ok(bar) => return Ok(bar),
                Err(e) => _ = error.get_or_insert(e),
            }
        }
        Err(error.unwrap_or_else(|| match usb_id {
            "" => "not plugged in".into(),
            id => format!("not plugged in (looking only for {id}, as set by “pv360 screen use”)"),
        }))
    }

    fn connect(node: &HidNode, how: Match, rescue: bool) -> Result<Bar, String> {
        let id = node.usb_id();
        let unsure = |version: &str| format!("found {id} “{}” (firmware {version}), which may be the screen. If it is, run: pv360 screen use {id}", node.title);
        let asked = ASKED.lock().unwrap().iter().find(|a| a.0 == node.instance).map(|a| a.1.clone());
        if how == Match::Lookalike
            && let Some(version) = asked
        {
            return Err(unsure(&version));
        }
        let hid = open_node(node)?;
        let firmware = d92::read_firmware(&hid);
        let version = firmware.as_deref().unwrap_or("unknown");
        if how == Match::Lookalike && !d92::firmware_is_d92(firmware.as_deref()) {
            // Could be a keypad from the same maker. Don't send it anything.
            if firmware.is_some() {
                ASKED.lock().unwrap().push((node.instance.clone(), version.into()));
            }
            return Err(unsure(version));
        }
        log::info!("screen: {id} “{}” on {}, firmware {version}", node.title, node.path().display());
        let mut bar = Bar::new(hid, id, firmware);
        bar.wake()?;
        if rescue {
            bar.command(d92::leave_extended_screen())?;
            std::thread::sleep(d92::WAKE_PAUSE);
        }
        Ok(bar)
    }

    fn new(hid: Hid, usb_id: String, firmware: Option<String>) -> Bar {
        let frame = Vec::with_capacity(128 * 1024);
        Bar { hid, report: [0; 1 + REPORT_LEN], frame, frame_end: None, next_keepalive: Instant::now(), dark: false, usb_id, firmware }
    }

    fn wake(&mut self) -> Result<(), String> {
        self.command(d92::wake())?;
        std::thread::sleep(d92::WAKE_PAUSE);
        self.dark = false;
        Ok(())
    }

    fn command(&mut self, report: [u8; REPORT_LEN]) -> Result<(), String> {
        self.report[1..].copy_from_slice(&report);
        self.hid.write(&self.report).map_err(|e| format!("HID write: {e}"))
    }
}

fn open_node(node: &HidNode) -> Result<Hid, String> {
    // Right after plug-in, udev may still be setting the permissions.
    for wait_ms in [100, 300, 0] {
        match node.open() {
            Err(e) if e.kind() == ErrorKind::PermissionDenied && wait_ms > 0 => std::thread::sleep(Duration::from_millis(wait_ms)),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => break,
            r => return r.map_err(|e| format!("opening {}: {e}", node.path().display())),
        }
    }
    Err(format!("your user may not open {} ({}). {}", node.path().display(), node.usb_id(), d92::access_hint(node)))
}

impl Panel for Bar {
    fn send(&mut self, jpeg: &[u8]) -> Result<(), String> {
        let now = Instant::now();
        if now >= self.next_keepalive {
            self.command(d92::keepalive())?;
            self.next_keepalive = now + d92::KEEPALIVE;
        }
        if let Some(end) = self.frame_end {
            std::thread::sleep((end + d92::FRAME_GAP).saturating_duration_since(now));
        }
        self.frame.clear();
        self.frame.extend_from_slice(&d92::frame_header(jpeg.len()));
        self.frame.extend_from_slice(jpeg);
        // The last report is zero-padded.
        self.frame.resize((HEADER_LEN + jpeg.len()).next_multiple_of(REPORT_LEN), 0);
        for chunk in self.frame.chunks(REPORT_LEN) {
            self.report[1..].copy_from_slice(chunk);
            self.hid.write(&self.report).map_err(|e| format!("HID write: {e}"))?;
        }
        self.frame_end = Some(Instant::now());
        Ok(())
    }

    fn set_backlight(&mut self, percent: u8) -> Result<(), String> {
        if percent == 0 {
            self.dark = true;
            return self.command(d92::sleep());
        }
        if self.dark {
            self.wake()?;
        }
        self.command(d92::backlight(percent))
    }

    fn describe(&self, s: &mut Status) {
        s.model = Some("9.16″ D92 screen".into());
        s.usb_id = Some(self.usb_id.clone());
        s.firmware = self.firmware.clone();
    }
}
