//! The two kinds of hardware behind an engine.

use crate::{bar, usb};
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

    /// Fill in what the status says about the hardware.
    fn describe(&self, s: &mut Status);
}

/// With `rescue`, also undo what another program may have set the display to. Only
/// for when the user asks to reconnect: a display that works doesn't need it.
pub fn open(display: Display, cfg: &Config, rescue: bool) -> Result<Box<dyn Panel>, String> {
    Ok(match display {
        Display::Cooler => Box::new(usb::Panel::open()?),
        Display::Screen => Box::new(bar::Bar::open(&cfg.usb_id, rescue)?),
    })
}

/// Is the display plugged in at all? (cheap: reads sysfs)
pub fn present(display: Display, cfg: &Config) -> bool {
    match display {
        Display::Cooler => usb::present(),
        Display::Screen => bar::present(&cfg.usb_id),
    }
}
