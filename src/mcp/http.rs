//! Reaching a Streamable HTTP server with the headers of its definition.
//!
//! The client follows no redirect, for any request, so a header can never reach another host.
//! A failure is read from `rmcp`'s typed errors into one of `McpFailure`'s fixed reasons; the
//! library's own text, which quotes URLs, is never shown or logged.

use super::McpFailure;
use http::{HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use rmcp::ServiceExt;
use rmcp::model::ClientConfig;
use rmcp::service::{ClientInitializeError, RoleClient, RunningService, ServiceError};
use rmcp::transport::DynamicTransportError;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::common::client_side_sse::ExponentialBackoff;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransportConfig, StreamableHttpError,
};
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

type HttpError = StreamableHttpError<reqwest::Error>;

/// Connects to `url` and shakes hands. `headers` go with every request, the session DELETE
/// included. Nothing is retried or restarted: a lost session or a failed request fails the call
/// that met it.
pub(super) async fn serve(
    info: ClientConfig,
    url: &Url,
    headers: &[(HeaderName, HeaderValue)],
) -> Result<RunningService<RoleClient, ClientConfig>, McpFailure> {
    // `connection_verbose` stays off: it logs the bytes of every request, URL query included.
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .map_err(|_| McpFailure::NotStarted)?;
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str())
        .custom_headers(headers.iter().cloned().collect::<HashMap<_, _>>())
        .reinit_on_expired_session(false);
    // By default a stream that ends is opened again after a growing wait, for ever. The same
    // policy covers the stream that carries a call's answer, so a call whose stream closes early
    // fails and is not resumed.
    let mut never = ExponentialBackoff::default();
    never.max_times = Some(0);
    config.retry_config = Arc::new(never);
    let transport = StreamableHttpClientTransport::with_client(client, config);
    info.serve(transport)
        .await
        .map_err(|error| handshake_failure(&error))
}

fn handshake_failure(error: &ClientInitializeError) -> McpFailure {
    match error {
        ClientInitializeError::TransportError { error, .. } => transport_failure(error),
        _ => McpFailure::HandshakeFailed,
    }
}

/// The reason an HTTP request failed after the handshake, when `rmcp` kept the typed error.
pub(super) fn request_failure(error: &ServiceError) -> Option<McpFailure> {
    match error {
        ServiceError::TransportSend(error) => error.error.downcast_ref::<HttpError>().map(failure),
        _ => None,
    }
}

fn transport_failure(error: &DynamicTransportError) -> McpFailure {
    error
        .error
        .downcast_ref::<HttpError>()
        .map_or(McpFailure::HandshakeFailed, failure)
}

fn failure(error: &HttpError) -> McpFailure {
    match error {
        HttpError::AuthRequired(_) => McpFailure::NeedsCredentials,
        HttpError::InsufficientScope(_) => McpFailure::HttpStatus(403),
        HttpError::HttpStatus(error) => status(error.status),
        HttpError::ReservedHeaderConflict(_) => McpFailure::ReservedHeader,
        // `rmcp` has no typed error for the other statuses, such as a 401 with no challenge or a
        // redirect. Its text starts with the status; only that number is read, and the text goes
        // no further.
        HttpError::UnexpectedServerResponse(text) => {
            leading_status(text).map_or(McpFailure::HandshakeFailed, status)
        }
        HttpError::Client(error) => error
            .status()
            .map_or(McpFailure::Unreachable, |code| status(code.as_u16())),
        _ => McpFailure::HandshakeFailed,
    }
}

fn status(code: u16) -> McpFailure {
    match code {
        401 => McpFailure::NeedsCredentials,
        300..=399 => McpFailure::Redirected,
        _ => McpFailure::HttpStatus(code),
    }
}

/// The number in `HTTP 401 Unauthorized: ...`.
fn leading_status(text: &str) -> Option<u16> {
    text.strip_prefix("HTTP ")?.get(..3)?.parse().ok()
}

#[cfg(test)]
mod tests;
