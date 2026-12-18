use super::*;
use crate::provider::responses_client::request::send_request;
use crate::provider::trait_def::Provider;
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use std::io;
use std::sync::{Arc, Mutex};
use tracing::Level;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Clone)]
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scope(session_id: Uuid) -> crate::provider::types::CallScope {
    crate::provider::types::CallScope {
        session_id,
        workspace_root: std::path::PathBuf::from("/work"),
        env: crate::project::ClientEnv::default(),
        purpose: crate::provider::types::CallPurpose::Conversation,
    }
}

/// Sends one request carrying `body-marker` and a credential header, logging at `level`, and
/// returns what was logged.
async fn logged_at(level: Level) -> String {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let url: &'static str = Box::leak(format!("{}/v1/responses", server.uri()).into_boxed_str());
    let policy = ResponsesBackendPolicy {
        responses_url: url.to_string(),
        request_headers: |_session_id| {
            let mut headers = HeaderMap::new();
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_static("Bearer credential-value"),
            );
            Ok(headers)
        },
        ..test_policy()
    };
    let request = build_request(
        &projection(
            "system",
            vec![PromptTurn::User {
                content: "body-marker".into(),
            }],
        ),
        &CallSettings::default(),
        &policy,
    );
    let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(format!("miso={level}"))
        .without_time()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _subscriber = tracing::subscriber::set_default(subscriber);
    // With a single dispatcher, tracing caches a new callsite's interest from whichever thread hits
    // it first, so a parallel test without a subscriber would turn this one's logs off. A second
    // live dispatcher makes it ask every dispatcher instead.
    let _second_dispatcher = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());

    let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new()).build();
    send_request(&client, &policy, Uuid::new_v4(), &[], &request)
        .await
        .unwrap();

    String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
}

#[tokio::test]
async fn the_request_body_is_logged_at_trace_level_without_headers_or_credentials() {
    let log = logged_at(Level::TRACE).await;

    assert!(log.contains("body-marker"), "{log}");
    assert!(!log.contains("credential-value"), "{log}");
    assert!(!log.to_lowercase().contains("authorization"), "{log}");
}

#[tokio::test]
async fn the_request_body_is_not_logged_below_trace_level() {
    let log = logged_at(Level::DEBUG).await;

    assert!(!log.contains("body-marker"), "{log}");
}

const RESPONSES_OK: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                            data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

fn extra_headers(pairs: &[(&str, &str)]) -> Vec<(HeaderName, HeaderValue)> {
    pairs
        .iter()
        .map(|(name, value)| (name.parse().unwrap(), HeaderValue::from_str(value).unwrap()))
        .collect()
}

async fn sent_headers(extra: &[(&str, &str)], session_id: Uuid) -> HeaderMap {
    sent_headers_with_credential_header(extra, None, session_id).await
}

async fn sent_headers_with_credential_header(
    extra: &[(&str, &str)],
    credential_header: Option<&str>,
    session_id: Uuid,
) -> HeaderMap {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&server)
        .await;
    let mut definition = crate::config::ProviderDefinition::configured(
        server.uri(),
        crate::config::Endpoint::Responses,
        "CF_TOKEN",
    )
    .with_extra_headers(extra_headers(extra));
    if let Some(name) = credential_header {
        definition = definition.with_credential_header(crate::config::CredentialHeader::Named(
            name.parse().unwrap(),
        ));
    }
    let provider = crate::provider::factory::build_provider_from_definition(
        &definition,
        crate::auth::SecretValue::from("configured-token"),
        "cf",
        "cf",
    )
    .unwrap();
    let events: Vec<_> = provider
        .stream(
            &scope(session_id),
            &projection(
                "",
                vec![PromptTurn::User {
                    content: "hi".into(),
                }],
            ),
            &CallSettings::default(),
        )
        .await
        .collect()
        .await;
    assert!(
        matches!(events.last(), Some(ProviderEvent::Done { .. })),
        "{events:?}"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    requests[0].headers.clone()
}

#[tokio::test]
async fn an_extra_header_reaches_the_request() {
    let headers = sent_headers(&[("cf-aig-gateway-id", "my-gateway")], Uuid::nil()).await;

    assert_eq!(
        headers.get("cf-aig-gateway-id").unwrap().to_str().unwrap(),
        "my-gateway"
    );
}

#[tokio::test]
async fn session_id_in_an_extra_header_is_replaced_with_the_sessions_id() {
    let session_id = Uuid::new_v4();
    let headers = sent_headers(&[("x-opencode-session", "miso-{session_id}")], session_id).await;

    assert_eq!(
        headers.get("x-opencode-session").unwrap().to_str().unwrap(),
        format!("miso-{session_id}")
    );
}

#[tokio::test]
async fn extra_headers_do_not_replace_misos_own_headers() {
    let headers = sent_headers(
        &[
            ("accept", "application/json"),
            ("content-type", "text/plain"),
            ("authorization", "Bearer wrong"),
            ("cf-aig-gateway-id", "my-gateway"),
        ],
        Uuid::nil(),
    )
    .await;

    assert_eq!(
        headers.get("accept").unwrap().to_str().unwrap(),
        "text/event-stream"
    );
    assert_eq!(
        headers.get("content-type").unwrap().to_str().unwrap(),
        "application/json"
    );
    assert_eq!(
        headers.get("authorization").unwrap().to_str().unwrap(),
        "Bearer configured-token"
    );
    assert_eq!(
        headers.get("cf-aig-gateway-id").unwrap().to_str().unwrap(),
        "my-gateway"
    );
}

#[tokio::test]
async fn extra_headers_do_not_replace_a_custom_credential_header() {
    let headers = sent_headers_with_credential_header(
        &[("x-api-key", "wrong")],
        Some("x-api-key"),
        Uuid::nil(),
    )
    .await;

    let values: Vec<_> = headers.get_all("x-api-key").iter().collect();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_str().unwrap(), "configured-token");
}

#[tokio::test]
async fn a_backend_header_reaches_the_request_and_an_extra_header_of_the_same_name_does_not_replace_it()
 {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&server)
        .await;
    let policy = ResponsesBackendPolicy {
        responses_url: format!("{}/v1/responses", server.uri()),
        request_headers: |_session_id| {
            let mut headers = HeaderMap::new();
            headers.insert(
                HeaderName::from_static("x-backend-header"),
                HeaderValue::from_static("from-policy"),
            );
            Ok(headers)
        },
        ..test_policy()
    };
    let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new()).build();
    let provider = ResponsesClient::new(policy)
        .with_extra_headers(extra_headers(&[("x-backend-header", "from-extra")]));
    let events: Vec<_> = provider
        .stream(
            &client,
            Uuid::nil(),
            &projection(
                "",
                vec![PromptTurn::User {
                    content: "hi".into(),
                }],
            ),
            &CallSettings::default(),
        )
        .await
        .collect()
        .await;
    assert!(
        matches!(events.last(), Some(ProviderEvent::Done { .. })),
        "{events:?}"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let values: Vec<_> = requests[0]
        .headers
        .get_all("x-backend-header")
        .iter()
        .collect();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].to_str().unwrap(), "from-policy");
}
