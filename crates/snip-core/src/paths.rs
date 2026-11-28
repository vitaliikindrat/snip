//! XDG locations. `SNIP_CONFIG` and `SNIP_DB` override the first two, which
//! is also how tests and a second profile work.

use std::{env, path::PathBuf};

fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match env::var_os(var) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home().join(fallback),
    }
}

pub fn config_file() -> PathBuf {
    match env::var_os("SNIP_CONFIG") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => xdg("XDG_CONFIG_HOME", ".config").join("snip/config.toml"),
    }
}

pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("snip")
}

pub fn db_file() -> PathBuf {
    match env::var_os("SNIP_DB") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => data_dir().join("snip.db"),
    }
}

pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("snip")
}

/// `~/x` to an absolute path. Stored paths keep the `~` so they work on
/// machines with different home directories.
pub fn expand(path: &str) -> PathBuf {
    if path == "~" {
        home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(path)
    }
}
