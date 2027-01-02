//! HTTP error mapping shared by every provider endpoint client.

use chrono::{DateTime, Utc};
use miso_core::provider::types::{PauseReason, ProviderError, Refusal};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

// review-decision: a 429 or 503 that waiting cannot clear, but that has none of these codes and no
// `retry-after` over 5 minutes, waits until it is cancelled — only its message text tells it from
// load, and a limit on the wait would end unattended work during a long overload. Reconsider if a
// provider marks such a reply with a code or type of its own.
const QUOTA_CODES: &[&str] = &[
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_usage_limit_exceeded",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "spend_limit_reached",
    "usage_limit_reached",
    "usage_not_included",
    "billing_not_active",
];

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
    let reply = ErrorReply::parse(body);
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

    let used_up = status == StatusCode::TOO_MANY_REQUESTS
        && [&reply.code, &reply.kind]
            .into_iter()
            .flatten()
            .any(|code| QUOTA_CODES.contains(&code.as_str()));
    let mut message = match (model_not_found, reply.code.as_deref()) {
        (Some(message), Some("model_not_found")) => message.to_string(),
        (_, code) => user_facing_error_message(provider_label, endpoint_name, status, code),
    };
    // Only the provider can say which limit ran out.
    if used_up && let Some(text) = reply.message.as_deref().and_then(error_body_preview) {
        message = format!("{message}: {text}");
    }

    ProviderError::Api {
        message,
        status_code: Some(status.as_u16()),
        error_code: reply.code,
        refusal: if used_up {
            None
        } else {
            refusal(status, headers, Utc::now())
        },
    }
}

fn refusal(status: StatusCode, headers: &HeaderMap, now: DateTime<Utc>) -> Option<Refusal> {
    let reason = match status.as_u16() {
        429 => PauseReason::RateLimited,
        503 | 529 => PauseReason::Overloaded,
        _ => return None,
    };
    if headers
        .get("x-should-retry")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("false"))
    {
        return None;
    }
    let retry_after = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(delay_count)
        .map(Duration::from_millis)
        .or_else(|| parse_retry_after(headers.get(RETRY_AFTER)?.to_str().ok()?, now));

    Some(Refusal {
        reason,
        retry_after,
    })
}

/// Too many digits for a u64 is still a very long wait.
fn delay_count(value: &str) -> Option<u64> {
    let value = value.trim();
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().unwrap_or(u64::MAX))
}

/// Seconds or an HTTP date. A past date is zero.
fn parse_retry_after(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    if let Some(seconds) = delay_count(value) {
        return Some(Duration::from_secs(seconds));
    }

    let date = DateTime::parse_from_rfc2822(value.trim()).ok()?;
    Some(date.signed_duration_since(now).to_std().unwrap_or_default())
}

#[derive(Default)]
struct ErrorReply {
    message: Option<String>,
    code: Option<String>,
    /// `error.type`.
    kind: Option<String>,
}

impl ErrorReply {
    fn parse(body: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(body) else {
            return Self::default();
        };
        let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);

        Self {
            message: text("/error/message")
                .or_else(|| text("/message"))
                .or_else(|| text("/detail"))
                .or_else(|| text("/error"))
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map(str::to_string),
            code: text("/error/code")
                .or_else(|| text("/code"))
                .map(str::to_string),
            kind: text("/error/type").map(str::to_string),
        }
    }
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
            "Example",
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
                message: "Example Chat Completions request failed: 502 Bad Gateway [upstream]"
                    .to_string(),
                status_code: Some(502),
                error_code: Some("upstream".to_string()),
                refusal: None,
            }
        );
    }

    fn now() -> DateTime<Utc> {
        "2026-12-30T10:00:00Z".parse().unwrap()
    }

    fn failure(status: u16, retry_after: Option<&str>, body: &str) -> (String, Option<Refusal>) {
        let mut headers = HeaderMap::new();
        if let Some(value) = retry_after {
            headers.insert("retry-after", value.parse().unwrap());
        }
        failure_with_headers(status, &headers, body)
    }

    fn failure_with_headers(
        status: u16,
        headers: &HeaderMap,
        body: &str,
    ) -> (String, Option<Refusal>) {
        let status = StatusCode::from_u16(status).unwrap();
        let err = non_success_error(
            "Example",
            "Gateway",
            "Responses",
            None,
            status,
            headers,
            body,
        );
        match err {
            ProviderError::Api {
                message, refusal, ..
            } => (message, refusal),
            other => panic!("expected an API error, got {other:?}"),
        }
    }

    #[test]
    fn a_provider_can_forbid_a_retry_even_with_a_delay() {
        let mut headers = HeaderMap::new();
        headers.insert("x-should-retry", " False ".parse().unwrap());
        headers.insert("retry-after", "7".parse().unwrap());
        for status in [429, 503, 529] {
            assert_eq!(failure_with_headers(status, &headers, "").1, None);
        }
    }

    #[test]
    fn valid_milliseconds_take_precedence_over_retry_after() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "7".parse().unwrap());
        for (value, expected) in [
            ("1250", 1250),
            ("0", 0),
            ("-1", 7000),
            ("soon", 7000),
            ("99999999999999999999999", u64::MAX),
        ] {
            headers.insert("retry-after-ms", value.parse().unwrap());
            let refusal = failure_with_headers(429, &headers, "").1.unwrap();
            assert_eq!(
                refusal.retry_after,
                Some(Duration::from_millis(expected)),
                "{value}"
            );
        }
    }

    #[test]
    fn retry_after_reads_seconds_and_http_dates() {
        let cases = [
            ("45", 45),
            ("0", 0),
            ("Wed, 30 Dec 2026 10:01:30 GMT", 90),
            ("Wed, 30 Dec 2026 09:59:00 GMT", 0),
            ("99999999999999999999999", u64::MAX),
        ];

        for (value, seconds) in cases {
            assert_eq!(
                parse_retry_after(value, now()),
                Some(Duration::from_secs(seconds)),
                "{value}"
            );
        }
    }

    #[test]
    fn an_unreadable_retry_after_is_none() {
        for value in ["", "soon", "-5", "1.5"] {
            assert_eq!(parse_retry_after(value, now()), None, "{value}");
        }
    }

    #[test]
    fn a_refusal_carries_its_reason_and_retry_after() {
        for (status, reason) in [
            (429, PauseReason::RateLimited),
            (503, PauseReason::Overloaded),
            (529, PauseReason::Overloaded),
        ] {
            assert_eq!(
                failure(status, Some("7"), "").1,
                Some(Refusal {
                    reason,
                    retry_after: Some(Duration::from_secs(7)),
                }),
                "{status}"
            );
            for retry_after in [None, Some("soon")] {
                assert_eq!(
                    failure(status, retry_after, "").1,
                    Some(Refusal {
                        reason,
                        retry_after: None,
                    }),
                    "{status}"
                );
            }
        }
    }

    #[test]
    fn other_statuses_are_no_refusal() {
        for status in [400, 401, 402, 500, 502] {
            assert_eq!(failure(status, Some("7"), "").1, None, "{status}");
        }
    }

    #[test]
    fn a_used_up_quota_is_no_refusal_and_shows_the_providers_text() {
        for code in QUOTA_CODES {
            for field in ["code", "type"] {
                let body =
                    format!(r#"{{"error":{{"{field}":"{code}","message":"Out of\n  credit."}}}}"#);
                let (message, refusal) = failure(429, Some("7"), &body);

                assert_eq!(refusal, None, "{field} {code}");
                assert!(message.ends_with(": Out of credit."), "{message}");
            }
        }
    }

    /// The table test above cannot notice a code that the table lacks.
    #[test]
    fn inactive_billing_is_no_refusal() {
        let body = r#"{"error":{"type":"billing_not_active","code":null}}"#;
        assert_eq!(failure(429, None, body).1, None);
    }

    #[test]
    fn a_quota_message_is_cut_to_length() {
        let body = format!(
            r#"{{"error":{{"code":"insufficient_quota","message":"{}"}}}}"#,
            "a".repeat(500)
        );

        let (message, _) = failure(429, None, &body);

        assert_eq!(
            message,
            format!(
                "Example Responses request failed: 429 Too Many Requests [insufficient_quota]: {}...",
                "a".repeat(240)
            )
        );
    }

    #[test]
    fn a_429_with_an_unknown_code_is_a_refusal() {
        let body = r#"{"error":{"code":"rate_limit_exceeded","message":"Slow down."}}"#;

        let (message, refusal) = failure(429, None, body);

        assert!(refusal.is_some());
        assert_eq!(
            message,
            "Example Responses request failed: 429 Too Many Requests [rate_limit_exceeded]"
        );
    }
}
