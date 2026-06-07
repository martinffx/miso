/// Events emitted by a provider's stream.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    /// A chunk of text from the model.
    TextDelta(String),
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
#[derive(thiserror::Error, Debug, Clone, PartialEq)]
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
    /// A catch-all for unexpected provider errors.
    #[error("{0}")]
    Other(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_event_variants_exist() {
        let _ = ProviderEvent::TextDelta("hello".to_string());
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
}
