//! The two displays pv360 drives. They share the renderer and the editor and
//! nothing else: each has its own settings, layouts, media and frame loop.

use crate::{d92, protocol};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Display {
    /// The 480×480 LCD on the Peerless Vision 360's pump block.
    #[default]
    Cooler,
    /// The YEAH MAGIC 9.16″ bar, 1920×462.
    Screen,
}

impl std::fmt::Display for Display {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Display::Cooler => "cooler",
            Display::Screen => "screen",
        })
    }
}

impl Display {
    pub const ALL: [Display; 2] = [Display::Cooler, Display::Screen];

    pub fn is_cooler(&self) -> bool {
        *self == Display::Cooler
    }

    /// Width and height of the picture as you look at it, for a `rotation`
    /// setting. The bar stands upright at 90° and 270°.
    pub fn canvas(self, rotation: u16) -> (usize, usize) {
        match self {
            Display::Cooler => (protocol::WIDTH as usize, protocol::HEIGHT as usize),
            Display::Screen if rotation % 180 == 90 => (d92::HEIGHT, d92::WIDTH),
            Display::Screen => (d92::WIDTH, d92::HEIGHT),
        }
    }

    /// Clockwise turn from the canvas to the frame the panel expects. The bar
    /// scans in portrait, so its picture always lies on its side on the wire.
    pub fn wire_rotation(self, rotation: u16) -> u16 {
        match self {
            Display::Cooler => rotation,
            Display::Screen => (rotation + 90) % 360,
        }
    }

    /// Size a JPEG has to stay below: what the firmware takes and, for moving
    /// pictures, what the link carries in the `send_ms` until the next one is due.
    pub fn max_frame_bytes(self, send_ms: Option<f32>) -> usize {
        match (self, send_ms) {
            (Display::Cooler, _) => protocol::MAX_FRAME_BYTES,
            (Display::Screen, None) => d92::MAX_FRAME_BYTES,
            (Display::Screen, Some(ms)) => d92::frame_budget(ms),
        }
    }

    /// The bar dims its own backlight; the cooler needs darker pixels instead.
    pub fn has_backlight(self) -> bool {
        self == Display::Screen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rotation_ends_up_in_the_panels_own_format() {
        for r in [0, 90, 180, 270] {
            for (d, wire) in [(Display::Cooler, (480, 480)), (Display::Screen, (462, 1920))] {
                let (w, h) = d.canvas(r);
                assert_eq!(if d.wire_rotation(r) % 180 == 90 { (h, w) } else { (w, h) }, wire, "{d} at {r}°");
            }
        }
    }
}
