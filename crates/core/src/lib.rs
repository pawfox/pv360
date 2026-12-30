//! Shared core of pv360: protocols, configuration, sensors, renderer, media
//! packs and the daemon IPC types. Used by both `pv360d` and `pv360`.

pub mod config;
pub mod d92;
pub mod display;
pub mod hidraw;
#[cfg(feature = "import")]
pub mod import;
pub mod ipc;
pub mod media;
mod nvml;
pub mod paths;
pub mod presets;
pub mod probe;
pub mod protocol;
pub mod render;
pub mod sensors;
pub mod template;

pub use display::Display;

/// Re-exported so the GUI can write PNGs without its own copy.
#[cfg(feature = "import")]
pub use image;
