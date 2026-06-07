use crate::agent::types::{
    CallSettings, Effort, Entry, EntryContent, EntryStatus, Role, UserMessage,
};
use crate::config::Config;
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use async_openai::Client;
use async_openai::config::OpenAIConfig;
use async_openai::types::{
    ChatCompletionRequestAssistantMessage, ChatCompletionRequestAssistantMessageContent,
    ChatCompletionRequestMessage, ChatCompletionRequestUserMessage,
    ChatCompletionRequestUserMessageContent, CreateChatCompletionRequest, FinishReason,
    ReasoningEffort,
};
use futures::{Stream, StreamExt};
use std::pin::Pin;

/// Provider implementation for OpenAI-compatible APIs.
pub struct OpenAiProvider {
    client: Client<OpenAIConfig>,
}

impl OpenAiProvider {
    pub fn new(config: &Config) -> Result<Self, ProviderError> {
        let mut openai_config = OpenAIConfig::new().with_api_key(&config.api_key);
        if let Some(endpoint) = &config.endpoint {
            match url::Url::parse(endpoint) {
                Ok(url) if url.scheme() == "https" => {
                    openai_config = openai_config.with_api_base(endpoint);
                }
                Ok(_) => {
                    return Err(ProviderError::Other(
                        "OpenAI endpoint must use HTTPS".to_string(),
                    ));
                }
                Err(e) => {
                    return Err(ProviderError::Other(format!(
                        "Invalid OpenAI endpoint: {e}"
                    )));
                }
            }
        }
        Ok(Self {
            client: Client::with_config(openai_config),
        })
    }
}

/// Build an OpenAI chat completion request from provider-agnostic conversation data.
fn build_request(
    log: &[Entry],
    queue: &[UserMessage],
    settings: &CallSettings,
) -> CreateChatCompletionRequest {
    let mut messages: Vec<ChatCompletionRequestMessage> = log
        .iter()
        .filter(|entry| entry.status != EntryStatus::Streaming)
        .filter_map(|entry| match (&entry.role, &entry.content) {
            (Role::User, EntryContent::Text(text)) => Some(ChatCompletionRequestMessage::User(
                ChatCompletionRequestUserMessage {
                    content: ChatCompletionRequestUserMessageContent::Text(text.clone()),
                    name: None,
                },
            )),
            (Role::Assistant, EntryContent::Text(text)) => {
                Some(ChatCompletionRequestMessage::Assistant({
                    // async-openai deprecated the `content` field on assistant messages
                    // in favour of a richer type; we keep using it because the replacement
                    // requires a non-deprecated variant that is not yet available in 0.28.
                    // Tracked: migrate when async-openai provides a stable alternative.
                    #[allow(deprecated)]
                    ChatCompletionRequestAssistantMessage {
                        content: Some(ChatCompletionRequestAssistantMessageContent::Text(
                            text.clone(),
                        )),
                        refusal: None,
                        name: None,
                        audio: None,
                        tool_calls: None,
                        function_call: None,
                    }
                }))
            }
            (Role::Tool, _) => None,
        })
        .collect();

    for msg in queue {
        messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(msg.content.clone()),
                name: None,
            },
        ));
    }

    let reasoning_effort = settings.reasoning_effort.map(|effort| match effort {
        Effort::Low => ReasoningEffort::Low,
        Effort::Medium => ReasoningEffort::Medium,
        Effort::High => ReasoningEffort::High,
    });

    CreateChatCompletionRequest {
        messages,
        model: settings.model.clone(),
        stream: Some(true),
        n: Some(1),
        reasoning_effort,
        ..Default::default()
    }
}

impl Provider for OpenAiProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        log: &[Entry],
        settings: &CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        async move {
            let request = build_request(log, &[], settings);

            let inner: async_openai::types::ChatCompletionResponseStream =
                match self.client.chat().create_stream(request).await {
                    Ok(stream) => stream,
                    Err(e) => {
                        return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                            ProviderError::Api {
                                message: e.to_string(),
                                status_code: None,
                                error_code: None,
                            },
                        )]))
                            as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                    }
                };

            Box::pin(
                inner
                    .map(|result| match result {
                        Ok(response) => {
                            let mut events = Vec::new();
                            for choice in response.choices {
                                if let Some(content) = choice.delta.content {
                                    events.push(ProviderEvent::TextDelta(content));
                                }
                                if let Some(finish_reason) = choice.finish_reason {
                                    let stop_reason = match finish_reason {
                                        FinishReason::Stop => StopReason::EndTurn,
                                        FinishReason::Length => StopReason::Length,
                                        _ => StopReason::Other,
                                    };
                                    events.push(ProviderEvent::Done { stop_reason });
                                }
                            }
                            futures::stream::iter(events)
                        }
                        Err(e) => {
                            futures::stream::iter(vec![ProviderEvent::Error(ProviderError::Api {
                                message: e.to_string(),
                                status_code: None,
                                error_code: None,
                            })])
                        }
                    })
                    .flatten(),
            ) as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{Entry, EntryContent, EntryStatus, Role};

    #[test]
    fn provider_build_request_converts_entries() {
        let config = Config::default();
        let _provider = OpenAiProvider::new(&config).unwrap();
        let log = vec![
            Entry::new_user("hello"),
            Entry {
                id: uuid::Uuid::new_v4(),
                role: Role::Assistant,
                content: EntryContent::Text("hi".to_string()),
                status: EntryStatus::Finalized,
            },
        ];
        let settings = CallSettings::default();
        let request = build_request(&log, &[], &settings);

        assert_eq!(request.messages.len(), 2);
        assert_eq!(request.model, "gpt-4o-mini");
        assert_eq!(request.stream, Some(true));
        assert_eq!(request.n, Some(1));
        assert_eq!(request.reasoning_effort, None);
    }

    #[test]
    fn provider_build_request_includes_explicit_reasoning_effort() {
        let settings = CallSettings {
            model: "o3-mini".to_string(),
            reasoning_effort: Some(Effort::High),
        };
        let request = build_request(&[], &[], &settings);

        assert!(matches!(
            request.reasoning_effort,
            Some(ReasoningEffort::High)
        ));
    }

    #[test]
    fn provider_new_creates_client() {
        let config = Config::default();
        let provider = OpenAiProvider::new(&config).unwrap();
        let _ = provider;
    }

    #[test]
    fn provider_new_rejects_non_https_endpoint() {
        let config = Config {
            endpoint: Some("http://example.com/v1".to_string()),
            ..Default::default()
        };

        assert!(OpenAiProvider::new(&config).is_err());
    }

    #[test]
    fn provider_new_rejects_invalid_endpoint() {
        let config = Config {
            endpoint: Some("not a url".to_string()),
            ..Default::default()
        };

        assert!(OpenAiProvider::new(&config).is_err());
    }
}
