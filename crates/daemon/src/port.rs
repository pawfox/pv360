//! The switch of a display's USB port. The cooler's firmware has no command for
//! its backlight that anyone knows how to use, and guessing has left panels dark
//! for good. Without its USB connection the panel goes dark too, so "off"
//! switches the port off (`disable` in sysfs, Linux 6.0 and newer).
//!
//! The file belongs to root. pv360's udev rule gives that of the cooler's port, and
//! no other, to the user who installed pv360. That also marks it: a port that is
//! ours and off is one an earlier pv360d switched off.

use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const USB_DEVICES: &str = "/sys/bus/usb/devices";

#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    disable: PathBuf,
}

impl Port {
    /// The port that the USB device at `sysfs` (…/devices/1-7) is plugged into.
    pub fn of(sysfs: &Path) -> Result<Port, String> {
        // Few hubs can really cut the power of a port. On one that can't, the panel
        // would fall back to its logo, which is worse than a black picture.
        if sysfs.file_name().is_some_and(|n| n.to_string_lossy().contains('.')) {
            return Err("it is connected through a USB hub".into());
        }
        let port = sysfs.join("port").canonicalize().map_err(|e| format!("its USB port can't be found: {e}"))?;
        let disable = port.join("disable");
        if disable.exists() { Ok(Port { disable }) } else { Err("this kernel can't switch USB ports off".into()) }
    }

    /// A port of ours that is still off from before this daemon started.
    pub fn left_off() -> Option<Port> {
        // As root every port would look like ours.
        let me = unsafe { libc::geteuid() };
        if me == 0 { None } else { Self::left_off_in(Path::new(USB_DEVICES), me) }
    }

    fn left_off_in(devices: &Path, owner: u32) -> Option<Port> {
        let list = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
        let named = |p: &Path, part: &str| p.file_name().is_some_and(|n| n.to_string_lossy().contains(part));
        list(devices)
            .into_iter()
            .filter(|hub| named(hub, "usb"))
            .flat_map(|hub| list(&hub))
            .filter(|interface| named(interface, "-0:1.0"))
            .flat_map(|interface| list(&interface))
            .filter(|port| named(port, "-port"))
            .map(|port| Port { disable: port.join("disable") })
            // Ask who owns it first: reading the file wakes the hub.
            .find(|p| p.disable.metadata().is_ok_and(|m| m.uid() == owner) && p.is_off())
    }

    fn is_off(&self) -> bool {
        std::fs::read_to_string(&self.disable).is_ok_and(|s| s.trim() == "1")
    }

    /// Check that the port may be switched, without doing it.
    pub fn check(&self) -> Result<(), String> {
        self.open().map(|_| ())
    }

    /// Returns once the kernel has let go of the device (off) or powered the port
    /// (on); the device takes a moment longer to appear.
    pub fn switch(&self, on: bool) -> Result<(), String> {
        self.open()?.write_all(if on { b"0" } else { b"1" }).map_err(|e| format!("switching its USB port: {e}"))
    }

    fn open(&self) -> Result<std::fs::File, String> {
        std::fs::OpenOptions::new().write(true).open(&self.disable).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => "your user may not switch its USB port. Run install.sh again to update the udev rules".to_string(),
            _ => format!("switching its USB port: {e}"),
        })
    }

    #[cfg(test)]
    pub fn at(disable: PathBuf) -> Port {
        Port { disable }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_port_and_remembers_it_through_the_file() {
        let root = std::env::temp_dir().join(format!("pv360-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let port = |n: u8| root.join(format!("usb1/1-0:1.0/usb1-port{n}"));
        for n in [6, 7] {
            std::fs::create_dir_all(port(n)).unwrap();
            std::fs::write(port(n).join("disable"), "0\n").unwrap();
        }
        for dev in ["1-7", "1-6.2"] {
            std::fs::create_dir_all(root.join(dev)).unwrap();
            std::os::unix::fs::symlink(port(7), root.join(dev).join("port")).unwrap();
        }
        let me = unsafe { libc::geteuid() };

        assert!(Port::of(&root.join("1-6.2")).unwrap_err().contains("hub"));
        let p = Port::of(&root.join("1-7")).unwrap();
        p.check().unwrap();
        assert_eq!(Port::left_off_in(&root, me), None);
        p.switch(false).unwrap();
        assert_eq!(Port::left_off_in(&root, me).map(|p| p.disable.canonicalize().unwrap()), Some(p.disable.clone()));
        assert_eq!(Port::left_off_in(&root, me + 1), None, "someone else's port is none of our business");
        p.switch(true).unwrap();
        assert_eq!(Port::left_off_in(&root, me), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
