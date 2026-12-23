//! Where `miso.toml` and the log file live.

use std::path::PathBuf;

pub fn config_path() -> PathBuf {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

pub(super) fn config_path_from(xdg_config_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    xdg_config_home
        .or_else(|| home.map(|home| home.join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("miso")
        .join("miso.toml")
}

/// Log file location: `$XDG_STATE_HOME/miso/miso.log`, else
/// `~/.local/state/miso/miso.log`, so launching from a repository never
/// leaves a log file inside it.
pub fn log_path() -> PathBuf {
    log_path_from(
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

pub(super) fn log_path_from(xdg_state_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    crate::fs_private::state_dir_from(xdg_state_home, home).join("miso.log")
}
