/// Events emitted by a provider's stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    /// A chunk of text from the model.
    TextDelta(String),
    /// A chunk of visible reasoning summary from the model.
    ReasoningSummaryDelta {
        provider_id: Option<String>,
        delta: String,
    },
    /// A chunk of provider reasoning content that is not a visible summary.
    ReasoningTextDelta {
        provider_id: Option<String>,
        delta: String,
    },
    /// The provider has started a native reasoning item.
    ReasoningStarted { provider_id: Option<String> },
    /// The provider has finished emitting a native reasoning item.
    ReasoningDone(ProviderReasoningItem),
    /// The call is waiting out a Provider Pause. Nothing has come from the model yet.
    Paused(ProviderPause),
    /// The model started a function call.
    ToolCallStarted {
        item_id: String,
        call_id: String,
        name: String,
    },
    /// A chunk of a function call's JSON arguments.
    ToolCallArgumentsDelta { item_id: String, delta: String },
    /// The model finished emitting a function call's arguments.
    ToolCallArgumentsDone { item_id: String, arguments: String },
    /// Token usage of the call, sent immediately before the terminal `Done` or `Error`.
    Usage(ProviderUsage),
    /// The model has finished generating.
    Done { stop_reason: StopReason },
    /// Something went wrong during the stream.
    Error(ProviderError),
}

/// What a Provider Call is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPurpose {
    /// A turn of the Session's own conversation.
    Conversation,
    /// An Auto Approval review of a waiting call, which must not touch the conversation.
    Review,
}

/// Where a Provider Call comes from: the Session it serves and the place it runs in. A review
/// carries the id of the Session under review. `env` is a Client Environment, so `Debug` prints
/// only variable names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallScope {
    pub session_id: uuid::Uuid,
    pub workspace_root: std::path::PathBuf,
    pub env: crate::project::ClientEnv,
    pub purpose: CallPurpose,
}

/// Tokens used by one Provider Call. `input` includes `cached`; `output`
/// includes reasoning. Defined here, serde unconditionally, because the Session
/// embeds it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenCounts {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl TokenCounts {
    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            cached: self.cached.saturating_add(other.cached),
            output: self.output.saturating_add(other.output),
        }
    }

    pub fn saturating_sub(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            cached: self.cached.saturating_sub(other.cached),
            output: self.output.saturating_sub(other.output),
        }
    }
}

/// A cost in millionths of a US dollar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MicroUsd(pub u64);

impl MicroUsd {
    /// USD to micro-USD, rounded to the nearest; `None` unless finite and >= 0.
    pub fn from_usd(usd: f64) -> Option<Self> {
        (usd.is_finite() && usd >= 0.0).then(|| Self((usd * 1_000_000.0).round() as u64))
    }
}

/// What a Provider reported for one call: its tokens and, when the Provider
/// bills it (OpenRouter), the billed cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderUsage {
    pub tokens: TokenCounts,
    pub billed: Option<MicroUsd>,
}

/// Provider-native reasoning item used for future Responses continuity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderReasoningItem {
    pub provider_id: Option<String>,
    pub summaries: Vec<String>,
    pub content: Vec<String>,
    pub encrypted_content: Option<String>,
}

/// Why the model stopped generating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    /// The model finished naturally (end turn).
    EndTurn,
    /// The model hit the output token limit.
    Length,
    /// Any other reason (content filter, etc.).
    Other,
}

/// Which API family serves a model: streamed Responses, or the one-shot decisions API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ModelEndpoint {
    #[default]
    Responses,
    Decisions,
}

/// A question answered by choosing one of named criteria.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceQuestion {
    pub instructions: String,
    /// Option key to the description of when it applies.
    pub criteria: std::collections::BTreeMap<String, String>,
}

/// State plus typed questions for a Decisions Model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRequest {
    pub state: String,
    /// Question key (1 to 64 ASCII letters, digits, `_` or `-`) to question.
    pub questions: std::collections::BTreeMap<String, ChoiceQuestion>,
}

/// One answered question. A refusal, or an answer type Miso does not know,
/// is `Refusal`: the model did not answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Choice {
        choice: String,
        probabilities: std::collections::BTreeMap<String, f64>,
    },
    Refusal,
}

/// A Decisions Model's answers, keyed by question key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DecisionAnswers(pub std::collections::BTreeMap<String, Answer>);

impl DecisionAnswers {
    pub fn get(&self, key: &str) -> Option<&Answer> {
        self.0.get(key)
    }
}

/// A reply that refused a call for load, so the same call may be accepted later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub reason: RefusalReason,
    /// How long the provider asked the caller to wait.
    pub retry_after: Option<std::time::Duration>,
}

/// Why a call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RefusalReason {
    RateLimited,
    Overloaded,
}

/// A call held back by a Provider Pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderPause {
    pub reason: RefusalReason,
    /// When the held call is sent again, rounded up to a whole second.
    pub retry_at: chrono::DateTime<chrono::Utc>,
}

impl ProviderPause {
    /// What a user reads at `now`, or `None` once `retry_at` has passed.
    pub fn text(&self, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
        let left = self.retry_at - now;
        if left <= chrono::TimeDelta::zero() {
            return None;
        }
        // Rounded up, so it never reads 0s.
        let seconds = left.num_seconds() + i64::from(left.subsec_nanos() > 0);
        let reason = match self.reason {
            RefusalReason::RateLimited => "rate limited",
            RefusalReason::Overloaded => "provider overloaded",
        };
        Some(format!("{reason} · retrying in {seconds}s"))
    }
}

/// Errors that can occur in the provider layer.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProviderError {
    /// An error returned by the provider's API.
    #[error("API error: {message}")]
    Api {
        message: String,
        status_code: Option<u16>,
        error_code: Option<String>,
        /// Live only: it is never serialised.
        #[serde(skip)]
        refusal: Option<Refusal>,
    },
    /// A network-level error.
    #[error("Network error: {message}")]
    Network {
        message: String,
        /// Whether the caller should retry the request.
        retryable: bool,
    },
    /// Failed to parse a provider response.
    #[error("Parse error: {0}")]
    Parse(String),
    /// Invalid or missing provider credentials.
    #[error("{0}")]
    Credential(String),
    /// Invalid provider configuration or unsupported provider selection.
    #[error("{0}")]
    Configuration(String),
    /// Unexpected provider initialization failure.
    #[error("{0}")]
    Internal(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_event_variants_exist() {
        let _ = ProviderEvent::TextDelta("hello".to_string());
        let _ = ProviderEvent::ReasoningSummaryDelta {
            provider_id: None,
            delta: "thinking".to_string(),
        };
        let _ = ProviderEvent::ReasoningTextDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "raw reasoning".to_string(),
        };
        let _ = ProviderEvent::ReasoningStarted {
            provider_id: Some("rs_1".to_string()),
        };
        let _ = ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: Some("rs_1".to_string()),
            summaries: vec!["summary".to_string()],
            content: Vec::new(),
            encrypted_content: Some("encrypted".to_string()),
        });
        let _ = ProviderEvent::ToolCallStarted {
            item_id: "fc_1".to_string(),
            call_id: "call_1".to_string(),
            name: "read_file".to_string(),
        };
        let _ = ProviderEvent::ToolCallArgumentsDelta {
            item_id: "fc_1".to_string(),
            delta: "{\"path\":\"".to_string(),
        };
        let _ = ProviderEvent::ToolCallArgumentsDone {
            item_id: "fc_1".to_string(),
            arguments: "{\"path\":\"README.md\"}".to_string(),
        };
        let _ = ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        };
        let _ = ProviderEvent::Error(ProviderError::Api {
            message: "test".to_string(),
            status_code: None,
            error_code: None,
            refusal: None,
        });
    }

    #[test]
    fn stop_reason_variants_exist() {
        let _ = StopReason::EndTurn;
        let _ = StopReason::Length;
        let _ = StopReason::Other;
    }

    #[test]
    fn provider_error_display() {
        let err = ProviderError::Network {
            message: "timeout".to_string(),
            retryable: true,
        };
        assert_eq!(err.to_string(), "Network error: timeout");
    }

    #[test]
    fn provider_error_variants_distinguish_configuration_and_credentials() {
        assert_eq!(
            ProviderError::Credential("missing key".to_string()).to_string(),
            "missing key"
        );
        assert_eq!(
            ProviderError::Configuration("bad provider".to_string()).to_string(),
            "bad provider"
        );
    }

    #[test]
    fn a_provider_pause_counts_down_in_whole_seconds_rounded_up() {
        let retry_at: chrono::DateTime<chrono::Utc> = "2026-12-30T10:00:12Z".parse().unwrap();
        let pause = |reason| ProviderPause { reason, retry_at };
        let before = |ms| retry_at - chrono::TimeDelta::milliseconds(ms);

        assert_eq!(
            pause(RefusalReason::RateLimited).text(before(12_000)),
            Some("rate limited · retrying in 12s".to_string())
        );
        assert_eq!(
            pause(RefusalReason::Overloaded).text(before(3_001)),
            Some("provider overloaded · retrying in 4s".to_string())
        );
        assert_eq!(
            pause(RefusalReason::RateLimited).text(before(1)),
            Some("rate limited · retrying in 1s".to_string())
        );
        assert_eq!(pause(RefusalReason::RateLimited).text(retry_at), None);
        assert_eq!(pause(RefusalReason::RateLimited).text(before(-1_000)), None);
    }

    #[test]
    fn a_refusal_is_not_serialised() {
        let error = ProviderError::Api {
            message: "busy".to_string(),
            status_code: Some(429),
            error_code: None,
            refusal: Some(Refusal {
                reason: RefusalReason::RateLimited,
                retry_after: Some(std::time::Duration::from_secs(1)),
            }),
        };

        let json = serde_json::to_value(&error).unwrap();

        assert_eq!(
            json,
            serde_json::json!({"Api": {"message": "busy", "status_code": 429, "error_code": null}})
        );
        assert!(matches!(
            serde_json::from_value(json),
            Ok(ProviderError::Api { refusal: None, .. })
        ));
    }

    #[test]
    fn token_counts_saturate_on_add() {
        let max = TokenCounts {
            input: u64::MAX,
            cached: u64::MAX,
            output: u64::MAX,
        };
        let one = TokenCounts {
            input: 1,
            cached: 1,
            output: 1,
        };

        assert_eq!(max.saturating_add(one), max);
    }
}
