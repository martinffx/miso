//! HTTP error mapping shared by every provider endpoint client.

use crate::provider::types::ProviderError;
use reqwest::header::HeaderMap;
use reqwest::{Response, StatusCode};
use serde_json::Value;
use std::collections::BTreeMap;

const SAFE_RESPONSE_HEADERS: &[&str] = &[
    "retry-after",
    "x-ratelimit-limit-requests",
    "x-ratelimit-remaining-requests",
    "x-ratelimit-reset-requests",
    "x-ratelimit-limit-tokens",
    "x-ratelimit-remaining-tokens",
    "x-ratelimit-reset-tokens",
    "openai-processing-ms",
    "x-request-id",
    "cf-ray",
];

pub(crate) const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

pub(crate) fn non_success_error(
    provider_label: &str,
    backend_label: &str,
    endpoint_name: &str,
    model_not_found: Option<&str>,
    status: StatusCode,
    headers: &HeaderMap,
    body: &str,
) -> ProviderError {
    let (_body_message, error_code) = extract_error_message_and_code(body);
    let body_preview = error_body_preview(body);

    tracing::warn!(
        status = %status,
        safe_headers = ?collect_safe_headers(headers),
        body_preview = body_preview.as_deref().unwrap_or(""),
        provider = provider_label,
        backend = backend_label,
        endpoint = endpoint_name,
        "provider request failed"
    );

    let message = match (model_not_found, error_code.as_deref()) {
        (Some(message), Some("model_not_found")) => message.to_string(),
        (_, code) => user_facing_error_message(provider_label, endpoint_name, status, code),
    };

    ProviderError::Api {
        message,
        status_code: Some(status.as_u16()),
        error_code,
    }
}

fn extract_error_message_and_code(body: &str) -> (Option<String>, Option<String>) {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return (None, None);
    };

    let message = value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/message").and_then(Value::as_str))
        .or_else(|| value.pointer("/detail").and_then(Value::as_str))
        .or_else(|| value.pointer("/error").and_then(Value::as_str))
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string);
    let error_code = value
        .pointer("/error/code")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/code").and_then(Value::as_str))
        .map(str::to_string);

    (message, error_code)
}

fn user_facing_error_message(
    provider_label: &str,
    endpoint_name: &str,
    status: StatusCode,
    error_code: Option<&str>,
) -> String {
    match error_code {
        Some(code) => format!("{provider_label} {endpoint_name} request failed: {status} [{code}]"),
        None => format!("{provider_label} {endpoint_name} request failed: {status}"),
    }
}

/// Visible to sibling modules (e.g. the SSE event parser) which log a preview of the raw SSE
/// payload alongside parse errors/traces.
pub(crate) fn error_body_preview(body: &str) -> Option<String> {
    let compact = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return None;
    }

    const MAX_BODY_PREVIEW_CHARS: usize = 240;
    let mut chars = compact.chars();
    let preview: String = chars.by_ref().take(MAX_BODY_PREVIEW_CHARS).collect();
    let truncated = chars.next().is_some();

    Some(if truncated {
        format!("{preview}...")
    } else {
        preview
    })
}

fn collect_safe_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    SAFE_RESPONSE_HEADERS
        .iter()
        .filter_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .map(|value| ((*name).to_string(), value.to_string()))
        })
        .collect()
}

pub(crate) fn request_error(error: reqwest_middleware::Error) -> ProviderError {
    ProviderError::Network {
        message: error.to_string(),
        retryable: false,
    }
}

pub(crate) async fn read_error_body_capped(mut response: Response, max_bytes: usize) -> String {
    let mut body = Vec::new();

    while body.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = max_bytes - body.len();
                let take = remaining.min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) => break,
            Err(err) => {
                tracing::debug!(error = %err, "failed reading capped provider error body");
                break;
            }
        }
    }

    String::from_utf8_lossy(&body).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_success_error_names_the_endpoint() {
        let err = non_success_error(
            "Cloudflare",
            "Gateway",
            "Chat Completions",
            None,
            StatusCode::BAD_GATEWAY,
            &HeaderMap::new(),
            r#"{"error":{"code":"upstream"}}"#,
        );

        assert_eq!(
            err,
            ProviderError::Api {
                message: "Cloudflare Chat Completions request failed: 502 Bad Gateway [upstream]"
                    .to_string(),
                status_code: Some(502),
                error_code: Some("upstream".to_string()),
            }
        );
    }
}
