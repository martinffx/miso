//! The provider a configured Provider Definition makes.

use crate::auth::SecretValue;
use crate::chat_client::ChatClient;
use crate::responses_client::{ResponsesBackendPolicy, ResponsesClient};
use futures::Stream;
use miso_core::config::{CredentialHeader, Endpoint, ProviderDefinition};
use miso_core::projection::PromptProjection;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{CallScope, ProviderError, ProviderEvent};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_tracing::TracingMiddleware;
use std::pin::Pin;
use std::time::Duration;
use uuid::Uuid;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// A provider for one Provider Definition: one HTTP client and the ProviderClient
/// for its Endpoint.
#[derive(Debug)]
pub struct ConfiguredProvider {
    client: ClientWithMiddleware,
    provider_client: ProviderClient,
}

#[derive(Debug)]
enum ProviderClient {
    Responses(ResponsesClient),
    Chat(ChatClient),
}

impl ConfiguredProvider {
    /// Builds a provider from one Provider Definition, `token` for the credential, and the labels
    /// used in logs and error text.
    ///
    /// The HTTP client does not follow redirects: a redirect could carry a custom credential
    /// header to another server, so a 3xx reply stays an API error.
    pub fn new(
        definition: &ProviderDefinition,
        token: SecretValue,
        provider_label: &str,
        backend_label: &str,
    ) -> Result<Self, ProviderError> {
        if token.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(format!(
                "{provider_label} credentials must not be empty"
            )));
        }
        let client =
            build_definition_http_client(&token, definition.credential_header(), provider_label)?;
        let base_url = definition.base_url();
        let extra_headers = definition.extra_headers();
        let extra_body = definition.extra_body().clone();
        let provider_client = match definition.endpoint() {
            Endpoint::Responses => ProviderClient::Responses(
                ResponsesClient::new(ResponsesBackendPolicy {
                    provider_label: provider_label.to_string(),
                    backend_label: backend_label.to_string(),
                    responses_url: format!("{base_url}/responses"),
                    normalize_model: passthrough_model,
                    default_instructions: no_default_instructions,
                    request_headers: no_request_headers,
                    auto_reasoning_continuity: false,
                    model_not_found: None,
                })
                .with_extra_headers(extra_headers)
                .with_extra_body(extra_body),
            ),
            Endpoint::ChatCompletions {
                reasoning_field,
                stream_usage,
                ..
            } => ProviderClient::Chat(ChatClient::new(
                provider_label,
                backend_label,
                format!("{base_url}/chat/completions"),
                extra_headers,
                extra_body,
                *reasoning_field,
                *stream_usage,
            )),
        };
        Ok(Self {
            client,
            provider_client,
        })
    }
}

impl Provider for ConfiguredProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &miso_core::types::CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let session_id = scope.session_id;
        match &self.provider_client {
            ProviderClient::Responses(client) => {
                client
                    .stream(&self.client, session_id, projection, settings)
                    .await
            }
            ProviderClient::Chat(client) => {
                client
                    .stream(&self.client, session_id, projection, settings)
                    .await
            }
        }
    }
}

fn build_definition_http_client(
    token: &SecretValue,
    credential_header: &CredentialHeader,
    provider_label: &str,
) -> Result<ClientWithMiddleware, ProviderError> {
    let token = token.expose_secret();
    let (name, value) = match credential_header {
        CredentialHeader::Bearer => (AUTHORIZATION, format!("Bearer {token}")),
        CredentialHeader::Named(name) => (name.clone(), token.to_string()),
    };
    let mut value = HeaderValue::from_str(&value).map_err(|err| {
        ProviderError::Credential(format!("invalid {provider_label} credential header: {err}"))
    })?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(name, value);
    let http_client = reqwest::Client::builder()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| {
            ProviderError::Internal(format!(
                "failed to build {provider_label} HTTP client: {err}"
            ))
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
