use super::*;
use base64::Engine;
use miso_core::projection::PromptTurn;
use miso_core::provider::types::{CallPurpose, CallScope, Refusal, RefusalReason, StopReason};
use miso_core::types::Effort;
use std::io;

#[test]
fn file_reference_snapshots_serialize_through_both_openai_policies() {
    for backend in [OpenAiBackend::PublicApi, OpenAiBackend::ChatGptCodex] {
        responses_client::assert_file_reference_serialization(&responses_policy(backend));
    }
}

fn secret(value: &str) -> SecretValue {
    SecretValue::from(value)
}

fn input_message(
    item: &responses_client::ResponsesInputItem,
) -> &responses_client::ResponsesInputMessage {
    let responses_client::ResponsesInputItem::Message(message) = item else {
        panic!("expected message input item");
    };
    message
}

fn collect_stream_events(chunks: Vec<Result<Vec<u8>, io::Error>>) -> Vec<ProviderEvent> {
    let mut decoder = SseDecoder::default();
    let mut events = Vec::new();
    let mut saw_terminal = false;

    for chunk in chunks {
        match chunk {
            Ok(chunk) => match process_sse_messages(&mut decoder, &chunk) {
                Ok(decoded) => {
                    for event in decoded {
                        if matches!(event, ProviderEvent::Done { .. })
                            || matches!(event, ProviderEvent::Error(_))
                        {
                            saw_terminal = true;
                        }
                        events.push(event);
                    }
                }
                Err(err) => {
                    events.push(ProviderEvent::Error(err));
                    saw_terminal = true;
                }
            },
            Err(err) => {
                events.push(ProviderEvent::Error(ProviderError::Network {
                    message: err.to_string(),
                    retryable: false,
                }));
                saw_terminal = true;
            }
        }
    }

    if !saw_terminal {
        events.push(ProviderEvent::Error(stream_end_error(&decoder)));
    }

    events
}

#[test]
fn provider_build_request_maps_prompt_turns() {
    let prompt = vec![
        PromptTurn::User {
            content: "hello".to_string(),
        },
        PromptTurn::Assistant {
            content: "hi".to_string(),
        },
    ];
    let settings = CallSettings::with_model("openai/gpt-6.1-sol".parse().unwrap());
    let request = build_request(&prompt, &settings, OpenAiBackend::PublicApi);

    assert_eq!(request.input.len(), 3);
    assert_eq!(request.model, "gpt-6.1-sol");
    assert!(request.stream);
    assert!(!request.store);
    assert_eq!(
        input_message(&request.input[0]).content,
        vec![responses_client::ResponsesContentPart::InputText {
            text: "hello".to_string()
        }]
    );
    assert_eq!(
        input_message(&request.input[1]).content,
        vec![responses_client::ResponsesContentPart::OutputText {
            text: "hi".to_string()
        }]
    );
}

#[test]
fn provider_build_request_includes_explicit_reasoning_effort() {
    let settings = CallSettings {
        model: "openai/o3-mini".parse().unwrap(),
        reasoning_effort: Some(Effort::High),
    };
    let request = build_request(&[], &settings, OpenAiBackend::PublicApi);

    assert_eq!(
        request.reasoning,
        Some(responses_client::ResponsesReasoning {
            effort: Some(responses_client::ResponsesReasoningEffort::High),
            summary: Some("auto")
        })
    );
    assert_eq!(request.include, vec!["reasoning.encrypted_content"]);
}

#[test]
fn empty_openai_credentials_fail_during_provider_construction() {
    let err = OpenAiProvider::for_api_key(SecretValue::from(String::new())).unwrap_err();

    assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
}

fn scope() -> CallScope {
    CallScope {
        session_id: Uuid::new_v4(),
        workspace_root: std::path::PathBuf::from("/work"),
        env: miso_core::project::ClientEnv::default(),
        purpose: CallPurpose::Conversation,
    }
}

#[tokio::test]
async fn stale_unauthorized_streams_reuse_new_credentials_and_retry_only_once() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::header};
    for retry_status in [200, 401] {
        let server = MockServer::start().await;
        let (started, mut requests) = tokio::sync::mpsc::unbounded_channel();
        Mock::given(header("authorization", "Bearer access"))
            .respond_with(move |_: &wiremock::Request| {
                started.send(()).unwrap();
                ResponseTemplate::new(401).set_delay(Duration::from_millis(200))
            })
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(header("authorization", "Bearer new"))
            .respond_with(
                ResponseTemplate::new(retry_status)
                    .set_body_string("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
            )
            .expect(2)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let mut provider = OpenAiProvider::for_oauth(
            OAuthCredentials {
                access: secret("access"),
                refresh: secret("refresh"),
                expires: u64::MAX,
                account_id: "acct".to_string(),
            },
            saved_login(&dir),
        )
        .unwrap();
        let mut policy = responses_policy(OpenAiBackend::ChatGptCodex);
        policy.responses_url = server.uri();
        provider.responses_client = ResponsesClient::new(policy);
        let OpenAiCredentials::OAuth(session) = &provider.credentials else {
            panic!("expected OAuth")
        };
        let projection = PromptProjection::new(SystemContext::from_prompt_body(""), vec![]);
        let settings = CallSettings::default();
        let refresh = async {
            // Both HTTP requests must progress before either receives a response.
            requests.recv().await.unwrap();
            requests.recv().await.unwrap();
            let mut state = session.lock().await;
            state
                .refresh_with_tokens(openai_oauth::current_time_ms().unwrap(), |_| async {
                    Ok(openai_oauth::RefreshTokenResponse {
                        access_token: "new".into(),
                        refresh_token: Some("rotated".into()),
                        expires_in: Some(3600),
                        id_token: None,
                    })
                })
                .await
                .unwrap();
        };
        let (first_scope, second_scope) = (scope(), scope());
        let (mut first, mut second, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                provider.stream(&first_scope, &projection, &settings),
                provider.stream(&second_scope, &projection, &settings),
                refresh
            )
        })
        .await
        .expect("provider calls must remain concurrent");
        assert!(
            session.try_lock().is_ok(),
            "returned streams must not hold the refresh mutex"
        );
        for events in [&mut first, &mut second] {
            if retry_status == 200 {
                assert!(matches!(
                    events.next().await,
                    Some(ProviderEvent::Done { .. })
                ));
            } else {
                assert!(matches!(
                    events.next().await,
                    Some(ProviderEvent::Error(ProviderError::Api {
                        status_code: Some(401),
                        ..
                    }))
                ));
            }
            assert!(events.next().await.is_none());
        }
        assert_eq!(session.lock().await.generation, 1);
        server.verify().await;
    }
}

#[tokio::test]
async fn concurrent_unauthorized_requests_refresh_each_generation_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let provider = OpenAiProvider::for_oauth(
        OAuthCredentials {
            access: secret("access"),
            refresh: secret("refresh"),
            expires: u64::MAX,
            account_id: "acct".to_string(),
        },
        saved_login(&dir),
    )
    .unwrap();
    let OpenAiCredentials::OAuth(session) = provider.credentials else {
        panic!("expected OAuth")
    };
    let refreshes = std::sync::atomic::AtomicUsize::new(0);
    let retry = || async {
        session
            .lock()
            .await
            .refresh_if_current_with(0, 1_000, |_| async {
                refreshes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::task::yield_now().await;
                Ok(openai_oauth::RefreshTokenResponse {
                    access_token: "new".into(),
                    refresh_token: Some("rotated".into()),
                    expires_in: Some(3600),
                    id_token: None,
                })
            })
            .await
            .unwrap();
    };
    tokio::join!(retry(), retry(), retry());
    assert_eq!(refreshes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(session.lock().await.generation, 1);
}

#[tokio::test]
async fn oauth_session_refresh_updates_credentials_before_requests() {
    let dir = tempfile::tempdir().unwrap();
    let path = saved_login(&dir);
    let initial_client = build_client("old-access", Some("acct-1"), false).unwrap();
    let mut session = OAuthSession {
        generation: 0,
        auth_path: path,
        credentials: OAuthCredentials {
            access: secret("old-access"),
            refresh: secret("refresh"),
            expires: 1_000,
            account_id: "acct-1".to_string(),
        },
        client: initial_client,
    };

    session
        .refresh_with_tokens(1_000, |_refresh| async {
            Ok(openai_oauth::RefreshTokenResponse {
                id_token: Some({
                    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(r#"{"alg":"none"}"#);
                    let body = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(r#"{"chatgpt_account_id":"acct-2"}"#);
                    format!("{header}.{body}.sig")
                }),
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_in: Some(3600),
            })
        })
        .await
        .unwrap();

    assert_eq!(session.credentials.access.expose_secret(), "new-access");
    assert_eq!(session.credentials.refresh.expose_secret(), "new-refresh");
    assert_eq!(session.credentials.expires, 3_601_000);
    assert_eq!(session.credentials.account_id, "acct-1");
}

#[tokio::test]
async fn oauth_session_refresh_if_needed_skips_when_token_is_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let initial_client = build_client("fresh-access", Some("acct-1"), false).unwrap();
    let mut session = OAuthSession {
        generation: 0,
        auth_path: path,
        credentials: OAuthCredentials {
            access: secret("fresh-access"),
            refresh: secret("fresh-refresh"),
            expires: u64::MAX,
            account_id: "acct-1".to_string(),
        },
        client: initial_client,
    };

    session.refresh_if_needed().await.unwrap();

    assert_eq!(session.credentials.access.expose_secret(), "fresh-access");
    assert_eq!(session.credentials.refresh.expose_secret(), "fresh-refresh");
    assert_eq!(session.credentials.account_id, "acct-1");
}

#[test]
fn openai_prefixed_models_are_normalized_only_for_openai() {
    let request = build_request(
        &[],
        &CallSettings {
            model: "openai/openai/gpt-5.5".parse().unwrap(),
            reasoning_effort: None,
        },
        OpenAiBackend::PublicApi,
    );

    assert_eq!(request.model, "gpt-5.5");
}

#[test]
fn non_prefixed_openai_models_pass_through_unchanged() {
    let request = build_request(
        &[],
        &CallSettings {
            model: "openai/gpt-5.5".parse().unwrap(),
            reasoning_effort: None,
        },
        OpenAiBackend::PublicApi,
    );

    assert_eq!(request.model, "gpt-5.5");
}

#[test]
fn openai_api_key_targets_public_responses_url() {
    assert_eq!(
        OPENAI_API_RESPONSES_URL,
        "https://api.openai.com/v1/responses"
    );
}

#[test]
fn openai_oauth_targets_codex_responses_url() {
    assert_eq!(
        OPENAI_CODEX_RESPONSES_URL,
        "https://chatgpt.com/backend-api/codex/responses"
    );
}

#[test]
fn codex_requests_include_default_instructions_before_system_context() {
    let request = build_request_with_system_context(
        "mode instructions",
        &[],
        &CallSettings::default(),
        OpenAiBackend::ChatGptCodex,
    );

    assert_eq!(
        request.instructions,
        Some(format!("{CODEX_DEFAULT_INSTRUCTIONS}\n\nmode instructions"))
    );
}

#[test]
fn public_api_requests_use_system_context_as_instructions() {
    let request = build_request_with_system_context(
        "mode instructions",
        &[],
        &CallSettings::default(),
        OpenAiBackend::PublicApi,
    );

    assert_eq!(request.instructions, Some("mode instructions".to_string()));
}

#[test]
fn public_api_backend_adds_no_codex_headers() {
    let headers = request_headers_for_backend(OpenAiBackend::PublicApi, Uuid::new_v4()).unwrap();

    assert!(headers.is_empty());
}

#[test]
fn codex_backend_adds_agent_session_headers() {
    let session_id = Uuid::new_v4();
    let headers = request_headers_for_backend(OpenAiBackend::ChatGptCodex, session_id).unwrap();

    assert_eq!(
        headers
            .get("originator")
            .and_then(|value| value.to_str().ok()),
        Some("miso")
    );
    assert_eq!(
        headers
            .get("session-id")
            .and_then(|value| value.to_str().ok()),
        Some(session_id.to_string().as_str())
    );
    assert!(headers.contains_key(USER_AGENT));
}

#[test]
fn parse_sse_message_reads_event_and_data_lines() {
    let message =
        parse_sse_message("event: response\ndata: {\"type\":\"response.completed\"}\n").unwrap();

    assert_eq!(message.event.as_deref(), Some("response"));
    assert_eq!(message.data, "{\"type\":\"response.completed\"}");
}

#[test]
fn parse_sse_message_ignores_event_only_frames() {
    assert!(parse_sse_message("event: ping\n\n").is_none());
}

#[test]
fn sse_decoder_handles_chunked_messages() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .push(b"data: {\"type\":\"response.output_text.delta\",")
            .unwrap()
            .is_empty()
    );
    let messages = decoder.push(b"\"delta\":\"hi\"}\n\n").unwrap();

    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].data,
        "{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}"
    );
}

#[test]
fn sse_decoder_rejects_frames_larger_than_buffer_cap() {
    let mut decoder = SseDecoder::default();
    let err = decoder
        .push(&vec![b'x'; responses_client::MAX_SSE_BUFFER_BYTES + 1])
        .unwrap_err();

    assert_eq!(
        err,
        ProviderError::Parse(format!(
            "SSE frame exceeded {} byte buffer limit",
            responses_client::MAX_SSE_BUFFER_BYTES
        ))
    );
}

#[test]
fn sse_decoder_preserves_split_utf8_across_chunks() {
    let mut decoder = SseDecoder::default();
    let mut first = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"".to_vec();
    first.extend_from_slice(&[0xF0, 0x9F]);
    assert!(decoder.push(&first).unwrap().is_empty());

    let second = vec![0x98, 0x80, b'"', b'}', b'\n', b'\n'];
    let messages = decoder.push(&second).unwrap();

    assert_eq!(messages.len(), 1);
    let event = parse_response_event(&messages[0].data).unwrap();
    assert_eq!(event, Some(ProviderEvent::TextDelta("😀".to_string())));
}

#[test]
fn sse_decoder_reports_incomplete_utf8_frame_at_eof() {
    let mut decoder = SseDecoder::default();
    let mut bytes = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"".to_vec();
    bytes.extend_from_slice(&[0xF0, 0x9F]);
    bytes.extend_from_slice(b"\n\n");

    let err = decoder.push(&bytes).unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn eof_before_terminal_event_returns_provider_error() {
    let events = collect_stream_events(vec![Ok(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n".to_vec(),
    )]);

    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("hi".to_string()),
            ProviderEvent::Error(ProviderError::Network {
                message: "OpenAI Responses stream ended before terminal event".to_string(),
                retryable: false,
            }),
        ]
    );
}

#[test]
fn response_failed_event_is_terminal_even_if_done_frame_follows() {
    let events = collect_stream_events(vec![Ok(
        b"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"denied\",\"code\":\"nope\"}}}\n\ndata: [DONE]\n\n"
            .to_vec(),
    )]);

    assert_eq!(
        events,
        vec![ProviderEvent::Error(ProviderError::Api {
            message: "denied".to_string(),
            status_code: None,
            error_code: Some("nope".to_string()),
            refusal: None,
        })]
    );
}

#[test]
fn parse_response_event_maps_text_delta() {
    let event =
        parse_response_event(r#"{"type":"response.output_text.delta","delta":"hello"}"#).unwrap();

    assert_eq!(event, Some(ProviderEvent::TextDelta("hello".to_string())));
}

#[test]
fn parse_response_event_maps_completed() {
    let event = parse_response_event(r#"{"type":"response.completed","response":{"id":"resp_1"}}"#)
        .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
}

#[test]
fn parse_response_event_maps_failed() {
    let event = parse_response_event(
        r#"{"type":"response.failed","response":{"error":{"message":"denied","code":"nope"}}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Error(ProviderError::Api {
            message: "denied".to_string(),
            status_code: None,
            error_code: Some("nope".to_string()),
            refusal: None,
        }))
    );
}

#[test]
fn parse_response_event_maps_max_output_truncation_to_length_stop() {
    let event = parse_response_event(
        r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Done {
            stop_reason: StopReason::Length,
        })
    );
}

#[test]
fn same_chunk_delta_and_incomplete_preserves_partial_output() {
    let events = collect_stream_events(vec![Ok(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\ndata: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"
            .to_vec(),
    )]);

    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("hi".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::Length,
            },
        ]
    );
}

#[test]
fn parse_response_event_returns_parse_error_for_invalid_json() {
    let err = parse_response_event("not-json").unwrap_err();
    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn non_success_error_includes_status_and_code() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        StatusCode::TOO_MANY_REQUESTS,
        &headers,
        r#"{"error":{"message":"rate limited","code":"too_many_requests"}}"#,
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 429 Too Many Requests [too_many_requests]"
                .to_string(),
            status_code: Some(429),
            error_code: Some("too_many_requests".to_string()),
            refusal: Some(Refusal {
                reason: RefusalReason::RateLimited,
                retry_after: None,
            }),
        }
    );
}

/// What ChatGPT answers for a model the login's plan does not include.
const MODEL_NOT_ON_PLAN: &str = r#"{"detail":"The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account.","error":{"type":"invalid_request_error","code":"model_not_found"}}"#;

#[test]
fn a_model_a_chatgpt_login_may_not_use_says_to_pick_another() {
    let err = non_success_error_for_backend(
        OpenAiBackend::ChatGptCodex,
        StatusCode::BAD_REQUEST,
        &HeaderMap::new(),
        MODEL_NOT_ON_PLAN,
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "Your ChatGPT login cannot use this model; pick another with /model, such as gpt-6-luna"
                .to_string(),
            status_code: Some(400),
            error_code: Some("model_not_found".to_string()),
            refusal: None,
        }
    );
}

#[test]
fn an_unknown_model_on_an_api_key_keeps_the_plain_error() {
    let err = non_success_error(
        StatusCode::BAD_REQUEST,
        &HeaderMap::new(),
        MODEL_NOT_ON_PLAN,
    );

    assert_eq!(
        err.to_string(),
        "API error: OpenAI Responses request failed: 400 Bad Request [model_not_found]"
    );
}

#[test]
fn non_success_error_reads_top_level_message_shape() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        StatusCode::BAD_REQUEST,
        &headers,
        r#"{"message":"bad payload","code":"bad_request"}"#,
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 400 Bad Request [bad_request]".to_string(),
            status_code: Some(400),
            error_code: Some("bad_request".to_string()),
            refusal: None,
        }
    );
}

#[test]
fn non_success_error_falls_back_to_plain_text_body_preview() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        StatusCode::BAD_REQUEST,
        &headers,
        "plain upstream failure body",
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 400 Bad Request".to_string(),
            status_code: Some(400),
            error_code: None,
            refusal: None,
        }
    );
}

#[test]
fn oauth_provider_construction_rejects_blank_access_token() {
    let err = OpenAiProvider::for_oauth(
        OAuthCredentials {
            access: secret(""),
            refresh: secret("refresh"),
            expires: 1_000,
            account_id: "acct".to_string(),
        },
        std::path::PathBuf::from("auth.json"),
    )
    .unwrap_err();

    assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
}

/// An auth.json holding an OpenAI login, which a refresh requires.
fn saved_login(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let path = dir.path().join("auth.json");
    crate::auth::store_openai_oauth_record(
        &path,
        "access".to_string(),
        "refresh".to_string(),
        u64::MAX,
        Some("acct".to_string()),
    )
    .unwrap();
    path
}
