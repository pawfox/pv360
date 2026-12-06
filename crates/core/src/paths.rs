//! XDG locations used by the daemon and the GUI.

use std::path::{Path, PathBuf};

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

/// `~/.config/pv360`
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("pv360")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

/// User-saved themes, one TOML file each.
pub fn themes_dir() -> PathBuf {
    config_dir().join("themes")
}

/// `~/.local/share/pv360`
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("pv360")
}

/// Imported images / GIFs / videos (`<name>.pvm`).
pub fn media_dir() -> PathBuf {
    data_dir().join("media")
}

pub fn media_file(name: &str) -> PathBuf {
    media_dir().join(format!("{name}.pvm"))
}

/// Unix socket the daemon listens on.
pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("PV360_SOCKET") {
        return PathBuf::from(dir);
    }
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d).join("pv360.sock"),
        _ => PathBuf::from(format!("/tmp/pv360-{}.sock", unsafe { libc::getuid() })),
    }
}

/// Write via a temp file + rename so readers never see half a file.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// Turn a user-supplied name into a safe file stem.
pub fn sanitize_name(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "untitled".into() } else { s.chars().take(64).collect() }
}
