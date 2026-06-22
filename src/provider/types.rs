/// Events emitted by a provider's stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    /// A chunk of text from the model.
    TextDelta(String),
    /// A chunk of visible thinking summary from the model.
    ThinkingDelta(String),
    /// The model has finished emitting visible thinking summary content.
    ThinkingDone,
    // ToolCallStarted, ToolCallArgsDelta, ToolCallComplete are stubbed for v2
    /// The model has finished generating.
    Done { stop_reason: StopReason },
    /// Something went wrong during the stream.
    Error(ProviderError),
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

/// Errors that can occur in the provider layer.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// An error returned by the provider's API.
    #[error("API error: {message}")]
    Api {
        message: String,
        status_code: Option<u16>,
        error_code: Option<String>,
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
        let _ = ProviderEvent::ThinkingDelta("thinking".to_string());
        let _ = ProviderEvent::ThinkingDone;
        let _ = ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        };
        let _ = ProviderEvent::Error(ProviderError::Api {
            message: "test".to_string(),
            status_code: None,
            error_code: None,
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
}
