//! The `[sandbox]` section of `miso.toml`: how Shell Calls are sandboxed.

use serde::{Deserialize, Serialize};

/// Whether allowed Shell Calls run in the Sandbox. The permissions decide whether a call is
/// allowed, in either mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SandboxMode {
    /// Sandboxed. The former `prompt` mode, which gated calls as `on` now does, reads as this.
    #[default]
    #[serde(alias = "Prompt")]
    On,
    /// Not sandboxed.
    Off,
}

impl SandboxMode {
    pub const ALL: [SandboxMode; 2] = [Self::On, Self::Off];

    /// The `[sandbox] mode` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        if raw == "prompt" {
            return Some(Self::On);
        }
        Self::ALL.into_iter().find(|mode| mode.as_str() == raw)
    }

    /// The mode a `miso.toml` value names, or `On` when it is missing or unknown.
    pub(super) fn lenient(raw: Option<&str>) -> Self {
        raw.and_then(Self::parse).unwrap_or_default()
    }
}

/// The `[sandbox]` table as written. Loading it type-checks the section; the mode itself is read
/// through Saved Defaults.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawSandbox {
    #[serde(default, rename = "mode")]
    _mode: Option<String>,
}

/// The `[sandbox] mode` of the config file's `table`, as written.
pub(super) fn raw_mode(table: &toml::Table) -> Option<&str> {
    table.get("sandbox")?.get("mode")?.as_str()
}

/// The load warning for a `mode` that names no mode, which `lenient` reads as `On`.
pub(super) fn unknown_mode_warning(table: &toml::Table) -> Option<String> {
    let raw = raw_mode(table).filter(|raw| SandboxMode::parse(raw).is_none())?;
    Some(format!("unknown sandbox mode '{raw}'; using 'on'"))
}
