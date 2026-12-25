//! The `[sandbox]` section of `miso.toml`: how Shell Calls are sandboxed.

use serde::{Deserialize, Serialize};

/// Whether Shell Calls run in the Sandbox, and whether they are gated first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SandboxMode {
    /// Sandboxed without a prompt.
    #[default]
    On,
    /// Gated as without a sandbox, then sandboxed.
    Prompt,
    /// Not sandboxed.
    Off,
}

impl SandboxMode {
    pub const ALL: [SandboxMode; 3] = [Self::On, Self::Prompt, Self::Off];

    /// The `[sandbox] mode` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Prompt => "prompt",
            Self::Off => "off",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == raw)
    }

    /// The mode a `miso.toml` value names, or `On` when it is missing or unknown.
    pub(super) fn lenient(raw: Option<&str>) -> Self {
        raw.and_then(Self::parse).unwrap_or_default()
    }

    /// Warns about a `[sandbox]` value that names no mode, which `lenient` reads as `On`. Called
    /// by the config load only, so a save or a re-read of the file does not repeat it.
    pub(super) fn warn_unknown(table: &toml::Table) {
        let Some(sandbox) = table.get("sandbox") else {
            return;
        };
        // A `sandbox` that is not a table names no mode either.
        let Some(value) = sandbox.as_table().map_or(Some(sandbox), |t| t.get("mode")) else {
            return;
        };
        if value.as_str().and_then(Self::parse).is_none() {
            tracing::warn!("unknown sandbox mode {value}; using 'on'");
        }
    }
}
