use super::*;
use crate::provider::responses_client::request::send_request;
use reqwest::header::{AUTHORIZATION, HeaderValue};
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
    send_request(&client, &policy, Uuid::new_v4(), &request)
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
