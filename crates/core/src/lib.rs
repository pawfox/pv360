//! Shared core of pv360: protocol, configuration, sensors, renderer, media
//! packs and the daemon IPC types. Used by both `pv360d` and `pv360`.

pub mod config;
#[cfg(feature = "import")]
pub mod import;
pub mod ipc;
pub mod media;
mod nvml;
pub mod paths;
pub mod presets;
pub mod protocol;
pub mod render;
pub mod sensors;
pub mod template;

pub use protocol::{HEIGHT, WIDTH};

/// Re-exported so the GUI can write PNGs without its own copy.
#[cfg(feature = "import")]
pub use image;
