use crate::agent::types::{
    CallSettings, Effort, Entry, EntryContent, EntryStatus, Role, UserMessage,
};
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

#[derive(Debug)]
pub struct OpenAiProvider {
    client: Client<OpenAIConfig>,
}

impl OpenAiProvider {
    pub fn new(api_key: String, endpoint: Option<&str>) -> Result<Self, ProviderError> {
        if api_key.trim().is_empty() {
            return Err(ProviderError::Other(
                "OpenAI credentials must not be empty".to_string(),
            ));
        }

        let api_base = validated_api_base(endpoint)?;
        let client = Client::with_config(
            OpenAIConfig::new()
                .with_api_key(api_key)
                .with_api_base(&api_base),
        );

        Ok(Self { client })
    }
}

fn validated_api_base(endpoint: Option<&str>) -> Result<String, ProviderError> {
    match endpoint {
        Some(endpoint) => match url::Url::parse(endpoint) {
            Ok(url) if url.scheme() == "https" => Ok(endpoint.to_string()),
            Ok(_) => Err(ProviderError::Other(
                "OpenAI endpoint must use HTTPS".to_string(),
            )),
            Err(e) => Err(ProviderError::Other(format!("Invalid OpenAI endpoint: {e}"))),
        },
        None => Ok("https://api.openai.com/v1".to_string()),
    }
}

fn normalize_model(model: &str) -> String {
    model
        .strip_prefix("openai/")
        .unwrap_or(model)
        .to_string()
}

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
        model: normalize_model(&settings.model),
        stream: Some(true),
        n: Some(1),
        reasoning_effort,
        ..Default::default()
    }
}

impl Provider for OpenAiProvider {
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
        let _provider = OpenAiProvider::new("sk-openai".to_string(), None).unwrap();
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
    fn empty_openai_credentials_fail_during_provider_construction() {
        let err = OpenAiProvider::new(String::new(), None).unwrap_err();

        assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
    }

    #[test]
    fn openai_prefixed_models_are_normalized_only_for_openai() {
        let request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "openai/gpt-5.5".to_string(),
                reasoning_effort: None,
            },
        );

        assert_eq!(request.model, "gpt-5.5");
    }

    #[test]
    fn non_prefixed_openai_models_pass_through_unchanged() {
        let request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "gpt-5.5".to_string(),
                reasoning_effort: None,
            },
        );

        assert_eq!(request.model, "gpt-5.5");
    }

    #[test]
    fn provider_new_creates_client() {
        let provider = OpenAiProvider::new("sk-openai".to_string(), None).unwrap();
        let _ = provider;
        assert_eq!(validated_api_base(None).unwrap(), "https://api.openai.com/v1");
    }

    #[test]
    fn provider_new_rejects_non_https_endpoint() {
        assert!(OpenAiProvider::new(
            "sk-openai".to_string(),
            Some("http://example.com/v1"),
        )
        .is_err());
    }

    #[test]
    fn provider_new_rejects_invalid_endpoint() {
        assert!(OpenAiProvider::new("sk-openai".to_string(), Some("not a url")).is_err());
    }
}
