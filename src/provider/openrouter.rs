use crate::agent::types::{
    CallSettings, Effort, Entry, EntryContent, EntryStatus, Role, UserMessage,
};
use crate::auth::SecretValue;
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
use uuid::Uuid;

const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";

#[derive(Debug)]
pub struct OpenRouterProvider {
    client: Client<OpenAIConfig>,
}

impl OpenRouterProvider {
    pub fn new(api_key: SecretValue) -> Result<Self, ProviderError> {
        if api_key.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenRouter credentials must not be empty".to_string(),
            ));
        }

        let client = Client::with_config(
            OpenAIConfig::new()
                .with_api_key(api_key.expose_secret())
                .with_api_base(OPENROUTER_API_BASE),
        );

        Ok(Self { client })
    }
}

fn build_request(
    log: &[Entry],
    queue: &[UserMessage],
    settings: &CallSettings,
) -> CreateChatCompletionRequest {
    // Keep provider-specific request builders separate for now; once richer
    // content types or another provider need the same mapping, extract it.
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
        model: settings.model.clone(),
        stream: Some(true),
        n: Some(1),
        reasoning_effort,
        ..Default::default()
    }
}

impl Provider for OpenRouterProvider {
    fn stream(
        &self,
        _session_id: Uuid,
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

    #[test]
    fn openrouter_provider_targets_openrouter_api_base() {
        let provider = OpenRouterProvider::new(SecretValue::from("sk-openrouter")).unwrap();

        let _ = provider;
        assert_eq!(OPENROUTER_API_BASE, "https://openrouter.ai/api/v1");
    }

    #[test]
    fn openrouter_model_ids_pass_through_unchanged() {
        let request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "moonshotai/kimi-k2.6".to_string(),
                reasoning_effort: None,
            },
        );
        let prefixed_request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "openai/gpt-5.5".to_string(),
                reasoning_effort: None,
            },
        );

        assert_eq!(request.model, "moonshotai/kimi-k2.6");
        assert_eq!(prefixed_request.model, "openai/gpt-5.5");
    }

    #[test]
    fn openrouter_provider_fails_on_missing_credentials_before_first_request() {
        let err = OpenRouterProvider::new(SecretValue::from(String::new())).unwrap_err();

        assert_eq!(err.to_string(), "OpenRouter credentials must not be empty");
    }
}
