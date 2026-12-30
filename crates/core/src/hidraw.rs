//! Raw HID devices through Linux's own `/dev/hidraw*`; no libusb or hidapi.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// A HID interface that is plugged in, as described by sysfs. Reading this needs
/// no permissions and doesn't touch the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidNode {
    /// Kernel name, e.g. `hidraw3`.
    pub name: String,
    /// The kernel's name for the device behind it, e.g. `0003:5548:1011.0013`:
    /// a new one each time something is plugged in.
    pub instance: String,
    pub vid: u16,
    pub pid: u16,
    /// Manufacturer and product, in the device's own words.
    pub title: String,
    /// Usage page of its first collection: what kind of HID device it is.
    pub usage_page: u16,
    /// Length of its longest output report in bytes, without the report id.
    pub output_len: usize,
}

/// Every HID interface plugged in.
pub fn list() -> Vec<HidNode> {
    list_in(Path::new("/sys/class/hidraw"))
}

fn list_in(dir: &Path) -> Vec<HidNode> {
    let mut nodes: Vec<HidNode> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let dev = e.path().join("device");
            let uevent = std::fs::read_to_string(dev.join("uevent")).ok()?;
            let field = |key: &str| uevent.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
            // HID_ID=<bus>:<vendor>:<product>, zero-padded hex.
            let mut id = field("HID_ID")?.split(':').skip(1).map(|h| u32::from_str_radix(h, 16).unwrap_or(0) as u16);
            let (usage_page, output_len) = parse_descriptor(&std::fs::read(dev.join("report_descriptor")).ok()?);
            let name = e.file_name().into_string().ok()?;
            let link = std::fs::read_link(&dev).unwrap_or_default();
            Some(HidNode {
                instance: link.file_name().map_or(name.clone(), |i| i.to_string_lossy().into_owned()),
                name,
                vid: id.next()?,
                pid: id.next()?,
                title: field("HID_NAME").unwrap_or_default().trim().to_string(),
                usage_page,
                output_len,
            })
        })
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    nodes
}

/// (usage page of the first collection, longest output report in bytes).
fn parse_descriptor(d: &[u8]) -> (u16, usize) {
    let (mut page, mut first_page) = (0u16, None);
    let (mut size, mut count, mut bits, mut longest) = (0usize, 0usize, 0usize, 0usize);
    let mut i = 0;
    while i < d.len() {
        let prefix = d[i];
        // Long items (never seen in practice) carry their length in the next byte.
        let (head, len) = if prefix == 0xFE { (3, d.get(i + 1).copied().unwrap_or(0) as usize) } else { (1, [0, 1, 2, 4][(prefix & 3) as usize]) };
        let Some(data) = d.get(i + head..i + head + len) else { break };
        let value = data.iter().rev().fold(0usize, |v, b| (v << 8) | *b as usize);
        match prefix & 0xFC {
            0x04 => page = value as u16,
            0x74 => size = value,
            0x94 => count = value,
            // A new report id starts a new report.
            0x84 => bits = 0,
            0x90 => {
                bits = bits.saturating_add(size.saturating_mul(count));
                longest = longest.max(bits);
            }
            0xA0 => _ = first_page.get_or_insert(page),
            _ => {}
        }
        i += head + len;
    }
    (first_page.unwrap_or(0), longest.div_ceil(8))
}

impl HidNode {
    pub fn usb_id(&self) -> String {
        format!("{:04x}:{:04x}", self.vid, self.pid)
    }

    pub fn path(&self) -> PathBuf {
        Path::new("/dev").join(&self.name)
    }

    pub fn open(&self) -> io::Result<Hid> {
        OpenOptions::new().read(true).write(true).open(self.path()).map(Hid)
    }
}

/// An open HID interface.
pub struct Hid(File);

impl Hid {
    /// Send one output report. Its first byte is the report id, 0 for none.
    pub fn write(&mut self, report: &[u8]) -> io::Result<()> {
        // Each write is one report, so the rest of a short one can't be sent later.
        // (Some transports don't count the report id.)
        match self.0.write(report)? {
            n if n + 1 < report.len() => Err(io::Error::new(io::ErrorKind::WriteZero, format!("short write ({n} of {} bytes)", report.len()))),
            _ => Ok(()),
        }
    }

    /// Ask for the current input report (without a report id), up to `len` bytes.
    pub fn input_report(&self, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len + 1];
        // HIDIOCGINPUT(size) = _IOC(READ | WRITE, 'H', 0x0A, size), in Linux 5.11 and later.
        let request = (3 << 30) | ((buf.len() as u32) << 16) | ((b'H' as u32) << 8) | 0x0A;
        let n = unsafe { libc::ioctl(self.0.as_raw_fd(), request as _, buf.as_mut_ptr()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(n as usize);
        // The first byte is the report id.
        Ok(buf.split_off(1.min(buf.len())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vendor page 0xFFA0, 512-byte input and 1024-byte output reports.
    const D92: &[u8] = &[
        0x06, 0xA0, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x09, 0x02, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x96, 0x00, 0x02, 0x81, 0x02, 0x09, 0x03, 0x96, 0x00,
        0x04, 0x91, 0x02, 0xC0,
    ];

    #[test]
    fn descriptors() {
        assert_eq!(parse_descriptor(D92), (0xFFA0, 1024));
        // A boot keyboard: 5 LED bits + 3 bits of padding.
        let keyboard = [
            0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x91, 0x02, 0x95, 0x01,
            0x75, 0x03, 0x91, 0x01, 0xC0,
        ];
        assert_eq!(parse_descriptor(&keyboard), (0x0001, 1));
        // Two report ids of 7 and 19 bytes aren't one report of 26.
        let ids = [0x06, 0x00, 0xFF, 0xA1, 0x01, 0x75, 0x08, 0x85, 0x10, 0x95, 0x07, 0x91, 0x02, 0x85, 0x11, 0x95, 0x13, 0x91, 0x02, 0xC0];
        assert_eq!(parse_descriptor(&ids), (0xFF00, 19));
        // Garbage and truncated input must not panic.
        assert_eq!(parse_descriptor(&[]), (0, 0));
        for n in 0..D92.len() {
            parse_descriptor(&D92[..n]);
        }
        parse_descriptor(&[0xFE, 0xFF, 0x00, 0x01]);
        parse_descriptor(&[0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x91, 0x02, 0x91, 0x02]);
    }

    #[test]
    fn sysfs_listing() {
        let dir = std::env::temp_dir().join(format!("pv360-hidraw-{}", std::process::id()));
        for (name, instance, uevent, desc) in [
            (
                "hidraw1",
                "0003:5548:1011.0013",
                "DRIVER=hid-generic\nHID_ID=0003:00005548:00001011\nHID_NAME=HOTSPOTEKUSB HOTSPOTEKUSB HID DEMO\nHID_PHYS=usb-0000:02:00.0-4/input0\n",
                D92,
            ),
            ("hidraw0", "0003:0000:0000.0001", "nonsense", D92),
        ] {
            let (class, dev) = (dir.join("class").join(name), dir.join(instance));
            std::fs::create_dir_all(&class).unwrap();
            std::fs::create_dir_all(&dev).unwrap();
            std::os::unix::fs::symlink(format!("../../{instance}"), class.join("device")).unwrap();
            std::fs::write(dev.join("uevent"), uevent).unwrap();
            std::fs::write(dev.join("report_descriptor"), desc).unwrap();
        }
        let nodes = list_in(&dir.join("class"));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            nodes,
            [HidNode {
                name: "hidraw1".into(),
                instance: "0003:5548:1011.0013".into(),
                vid: 0x5548,
                pid: 0x1011,
                title: "HOTSPOTEKUSB HOTSPOTEKUSB HID DEMO".into(),
                usage_page: 0xFFA0,
                output_len: 1024
            }]
        );
        assert_eq!(nodes[0].usb_id(), "5548:1011");
        assert!(list_in(Path::new("/nonexistent")).is_empty());
    }

    #[test]
    fn a_plain_file_is_not_a_hid_device() {
        let hid = Hid(File::open("/dev/null").unwrap());
        assert!(hid.input_report(512).is_err());
    }
}
