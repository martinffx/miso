//! Cloudflare AI Gateway provider: one gateway URL, two wire formats.
//!
//! Each model is routed to its [`Endpoint`] by the Endpoint Table below; models not listed
//! use Chat Completions.

use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use crate::auth::SecretValue;
use crate::config::{CloudflareConfig, Endpoint, ProviderDefinition};
use crate::provider::factory::{ConfiguredProvider, build_configured_provider};
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallScope, ProviderError, ProviderEvent};
use futures::{Stream, StreamExt};
use std::pin::Pin;

const UNAUTHORIZED_HINT: &str = "check CLOUDFLARE_API_TOKEN / miso auth cloudflare; the token needs Account > Workers AI > Read";

/// Models served over the Responses endpoint. Everything else uses Chat Completions.
const RESPONSES_MODELS: &[&str] = &["openai/gpt-6-luna", "z-ai/glm-5.3"];

fn endpoint_for(model: &str) -> Endpoint {
    if RESPONSES_MODELS.contains(&model) {
        Endpoint::Responses
    } else {
        Endpoint::ChatCompletions
    }
}

#[derive(Debug)]
pub struct CloudflareProvider {
    responses: ConfiguredProvider,
    chat: ConfiguredProvider,
}

impl CloudflareProvider {
    pub fn new(token: SecretValue, config: &CloudflareConfig) -> Result<Self, ProviderError> {
        Self::with_base_url(token, config.base_url())
    }

    fn with_base_url(token: SecretValue, base_url: &str) -> Result<Self, ProviderError> {
        let responses = build_configured_provider(
            &ProviderDefinition::new(base_url, Endpoint::Responses),
            token.clone(),
            "Cloudflare",
            "cloudflare",
        )?;
        let chat = build_configured_provider(
            &ProviderDefinition::new(base_url, Endpoint::ChatCompletions),
            token,
            "Cloudflare",
            "cloudflare",
        )?;
        Ok(Self { responses, chat })
    }
}

fn with_unauthorized_hint(event: ProviderEvent) -> ProviderEvent {
    match event {
        ProviderEvent::Error(ProviderError::Api {
            message,
            status_code: Some(401),
            error_code,
        }) => ProviderEvent::Error(ProviderError::Api {
            message: format!("{message} ({UNAUTHORIZED_HINT})"),
            status_code: Some(401),
            error_code,
        }),
        other => other,
    }
}

impl Provider for CloudflareProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let stream = match endpoint_for(settings.model.model()) {
            Endpoint::Responses => self.responses.stream(scope, projection, settings).await,
            Endpoint::ChatCompletions => self.chat.stream(scope, projection, settings).await,
        };
        Box::pin(stream.map(with_unauthorized_hint))
    }
}

#[cfg(test)]
mod tests;
