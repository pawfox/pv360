//! The two kinds of hardware behind an engine.

use crate::port::Port;
use pv360_core::Display;
use pv360_core::config::Config;
use pv360_core::ipc::Status;

/// An open connection to a display. When a call fails the connection is dropped
/// and opened anew.
pub trait Panel {
    /// Show a JPEG frame. Called at least every `keepalive_ms`, so this is also
    /// where a panel can do its own housekeeping.
    fn send(&mut self, jpeg: &[u8]) -> Result<(), String>;

    /// Set the backlight in percent, 0 = dark. Only called for displays that
    /// have one (`Display::has_backlight`).
    fn set_backlight(&mut self, _percent: u8) -> Result<(), String> {
        Ok(())
    }

    /// The USB port to switch off when the display is to be dark, or why that isn't
    /// possible. None if it has a backlight to turn off instead.
    fn port(&self) -> Option<Result<Port, String>> {
        None
    }

    /// Fill in what the status says about the hardware.
    fn describe(&self, s: &mut Status);
}

#[cfg(test)]
pub use fake::{left_off, open, present};
#[cfg(not(test))]
pub use real::{left_off, open, present};

#[cfg_attr(test, allow(dead_code))]
mod real {
    use super::*;
    use crate::{bar, usb};

    /// With `rescue`, also undo what another program may have set the display to. Only
    /// for when the user asks to reconnect: a display that works doesn't need it.
    pub fn open(display: Display, cfg: &Config, rescue: bool) -> Result<Box<dyn Panel>, String> {
        Ok(match display {
            Display::Cooler => Box::new(usb::Panel::open()?),
            Display::Screen => Box::new(bar::Bar::open(&cfg.usb_id, rescue)?),
        })
    }

    /// The display's USB port, if an earlier pv360d switched it off.
    pub fn left_off(display: Display) -> Option<Port> {
        if display.has_backlight() { None } else { Port::left_off() }
    }

    /// Is the display plugged in at all? (cheap: reads sysfs)
    pub fn present(display: Display, cfg: &Config) -> bool {
        match display {
            Display::Cooler => usb::present(),
            Display::Screen => bar::present(&cfg.usb_id),
        }
    }
}

/// Hardware for the engine's tests. Like the cooler, it is only there while its port
/// is on, and takes a moment to start up.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    pub struct Hardware {
        pub disable: PathBuf,
        /// Behind a hub, say.
        pub no_switch: bool,
        pub start_up: Duration,
        pub on_since: Option<Instant>,
        pub opened: u32,
        pub frames: Vec<usize>,
    }

    thread_local!(pub static HARDWARE: RefCell<Hardware> = RefCell::default());

    fn off(h: &Hardware) -> bool {
        std::fs::read_to_string(&h.disable).unwrap().trim() == "1"
    }

    struct Fake;

    impl Panel for Fake {
        fn send(&mut self, jpeg: &[u8]) -> Result<(), String> {
            HARDWARE.with_borrow_mut(|h| {
                assert!(!off(h), "a frame for a port that is off");
                h.frames.push(jpeg.len());
            });
            Ok(())
        }

        fn port(&self) -> Option<Result<Port, String>> {
            HARDWARE.with_borrow(|h| Some(if h.no_switch { Err("no switch".into()) } else { Ok(Port::at(h.disable.clone())) }))
        }

        fn describe(&self, _: &mut Status) {}
    }

    pub fn open(d: Display, cfg: &Config, _: bool) -> Result<Box<dyn Panel>, String> {
        if !present(d, cfg) {
            return Err("panel not found".into());
        }
        HARDWARE.with_borrow_mut(|h| h.opened += 1);
        Ok(Box::new(Fake))
    }

    pub fn present(_: Display, _: &Config) -> bool {
        HARDWARE.with_borrow_mut(|h| {
            if off(h) {
                h.on_since = None;
                return false;
            }
            h.on_since.get_or_insert_with(Instant::now).elapsed() >= h.start_up
        })
    }

    pub fn left_off(_: Display) -> Option<Port> {
        HARDWARE.with_borrow(|h| off(h).then(|| Port::at(h.disable.clone())))
    }
}
