use serde::{Deserialize, Serialize};

use crate::config::{Config, ModelId};

/// Per-call settings that can change mid-session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSettings {
    pub model: ModelId,
    pub reasoning_effort: Option<Effort>,
}

impl Default for CallSettings {
    fn default() -> Self {
        Self {
            model: Config::default().model,
            reasoning_effort: None,
        }
    }
}

impl CallSettings {
    /// Default settings started on the OpenAI provider, for tests that depend on the starting
    /// provider rather than on the built-in default.
    #[cfg(any(test, feature = "test-support"))]
    pub fn on_openai() -> Self {
        Self::with_model(Config::on_openai().model)
    }

    pub fn with_model(model: ModelId) -> Self {
        Self {
            model,
            ..Self::default()
        }
    }
}

/// Reasoning effort level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

impl Effort {
    pub const ALL: [Effort; 3] = [Effort::Low, Effort::Medium, Effort::High];

    /// The lowercase name used in `miso.toml` and `MISO_REASONING_EFFORT`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}
