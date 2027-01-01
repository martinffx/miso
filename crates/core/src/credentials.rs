//! Whether a provider's credential can be used. Resolving credentials stays in `auth`.

use crate::config::CLAUDE_AGENT_PROVIDER;

/// Whether a provider can be used right now, and if not, what to do about it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CredentialStatus {
    Available,
    Missing {
        hint: String,
    },
    /// The external agent checks its own account when Miso starts it.
    CliManaged,
}

/// What a consumer does with a `CredentialStatus`: the one rule for every Provider Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness<'a> {
    Ready,
    /// The credential is missing: choosing the provider is refused, with this hint.
    Blocked(&'a str),
    /// Only a guess, so never a reason to refuse; shown as this note.
    Unchecked(&'a str),
}

impl CredentialStatus {
    pub fn readiness(&self, provider: &str) -> Readiness<'_> {
        match (provider == CLAUDE_AGENT_PROVIDER, self) {
            (_, Self::CliManaged) => Readiness::Unchecked("Sign-in managed by the CLI"),
            (true, Self::Available) => Readiness::Unchecked("Claude Code found"),
            (true, Self::Missing { hint }) => Readiness::Unchecked(hint),
            (false, Self::Available) => Readiness::Ready,
            (false, Self::Missing { hint }) => Readiness::Blocked(hint),
        }
    }
}
