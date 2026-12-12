//! Cloudflare AI Gateway provider: one gateway URL, two wire formats.
//!
//! Each model is routed to its [`Endpoint`] by the Endpoint Table below; models not listed
//! use Chat Completions.

use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use crate::auth::SecretValue;
use crate::config::cloudflare::CloudflareConfig;
use crate::provider::chat_client::ChatClient;
use crate::provider::responses_client::{ResponsesBackendPolicy, ResponsesClient};
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallScope, ProviderError, ProviderEvent};
use futures::{Stream, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_tracing::TracingMiddleware;
use std::pin::Pin;
use std::time::Duration;
use uuid::Uuid;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const UNAUTHORIZED_HINT: &str = "check CLOUDFLARE_API_TOKEN / miso auth cloudflare; the token needs Account > Workers AI > Read";

/// Models served over the Responses endpoint. Everything else uses Chat Completions.
const RESPONSES_MODELS: &[&str] = &["openai/gpt-6-luna", "z-ai/glm-5.3"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Endpoint {
    Responses,
    ChatCompletions,
}

fn endpoint_for(model: &str) -> Endpoint {
    if RESPONSES_MODELS.contains(&model) {
        Endpoint::Responses
    } else {
        Endpoint::ChatCompletions
    }
}

// T11 builds this from the provider factory; until then only tests reach it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
pub struct CloudflareProvider {
    client: ClientWithMiddleware,
    responses_client: ResponsesClient,
    chat_client: ChatClient,
}

#[cfg_attr(not(test), allow(dead_code))] // T11, see above.
impl CloudflareProvider {
    pub fn new(token: SecretValue, config: &CloudflareConfig) -> Result<Self, ProviderError> {
        Self::with_base_url(token, config.base_url())
    }

    fn with_base_url(token: SecretValue, base_url: &str) -> Result<Self, ProviderError> {
        if token.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "Cloudflare credentials must not be empty".to_string(),
            ));
        }
        Ok(Self {
            client: build_client(token.expose_secret())?,
            responses_client: ResponsesClient::new(ResponsesBackendPolicy {
                provider_label: "Cloudflare",
                backend_label: "cloudflare",
                responses_url: format!("{base_url}/responses"),
                normalize_model: passthrough_model,
                default_instructions: no_default_instructions,
                request_headers: no_request_headers,
                auto_reasoning_continuity: false,
                model_not_found: None,
            }),
            chat_client: ChatClient::new(
                "Cloudflare",
                "cloudflare",
                format!("{base_url}/chat/completions"),
            ),
        })
    }
}

fn build_client(token: &str) -> Result<ClientWithMiddleware, ProviderError> {
    let mut auth = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|err| {
        ProviderError::Credential(format!("invalid Cloudflare bearer token header: {err}"))
    })?;
    auth.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, auth);

    let http_client = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| {
            ProviderError::Internal(format!("failed to build Cloudflare HTTP client: {err}"))
        })?;

    Ok(ClientBuilder::new(http_client)
        .with(TracingMiddleware::default())
        .build())
}

fn passthrough_model(model: &str) -> String {
    model.to_string()
}

fn no_default_instructions() -> Option<String> {
    None
}

fn no_request_headers(_session_id: Uuid) -> Result<HeaderMap, ProviderError> {
    Ok(HeaderMap::new())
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
            Endpoint::Responses => {
                self.responses_client
                    .stream(&self.client, scope.session_id, projection, settings)
                    .await
            }
            Endpoint::ChatCompletions => {
                self.chat_client
                    .stream(&self.client, scope.session_id, projection, settings)
                    .await
            }
        };
        Box::pin(stream.map(with_unauthorized_hint))
    }
}

#[cfg(test)]
mod tests;
