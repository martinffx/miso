//! What core code and the providers share: the `Provider` trait, its types and the request-body
//! fields Miso owns.

pub mod trait_def;
pub mod types;

/// The response field a Chat Completions provider carries reasoning text in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningField {
    Reasoning,
    ReasoningContent,
}

impl std::str::FromStr for ReasoningField {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "reasoning" => Ok(Self::Reasoning),
            "reasoning_content" => Ok(Self::ReasoningContent),
            other => Err(format!(
                "expected \"reasoning\" or \"reasoning_content\", got '{other}'"
            )),
        }
    }
}

/// The top-level keys Miso sets in a Chat Completions request body; a configured profile's
/// `body` table may not set any of them.
pub(crate) const CHAT_OWNED_BODY_FIELDS: [&str; 5] =
    ["model", "messages", "stream", "tools", "stream_options"];

/// The top-level keys Miso sets in a Responses request body; a configured profile's `body`
/// table may not set any of them.
pub(crate) const RESPONSES_BODY_FIELDS: [&str; 8] = [
    "model",
    "input",
    "stream",
    "store",
    "instructions",
    "reasoning",
    "include",
    "tools",
];
