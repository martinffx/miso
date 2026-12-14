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
}

/// The `[sandbox]` table as written; `Config::try_from` parses it into a [`SandboxMode`].
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawSandbox {
    mode: Option<String>,
}

impl RawSandbox {
    pub(super) fn into_mode(self) -> SandboxMode {
        let Some(raw) = self.mode else {
            return SandboxMode::default();
        };
        SandboxMode::parse(&raw).unwrap_or_else(|| {
            tracing::warn!("unknown sandbox mode '{raw}'; using 'on'");
            SandboxMode::default()
        })
    }
}
