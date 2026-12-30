use super::*;
use crate::auth::SecretValue;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn provider(server: &MockServer) -> OpenRouterProvider {
    OpenRouterProvider::new(SecretValue::from("sk-test"))
        .unwrap()
        .with_base_url(&server.uri())
}

fn request() -> DecisionRequest {
    DecisionRequest {
        state: "Command: ls".to_string(),
        questions: BTreeMap::from([(
            "ruling".to_string(),
            ChoiceQuestion {
                instructions: "Decide.".to_string(),
                criteria: BTreeMap::from([
                    ("approve".to_string(), "safe".to_string()),
                    ("deny".to_string(), "unsafe".to_string()),
                ]),
            },
        )]),
    }
}

fn decisions_record() -> serde_json::Value {
    json!({
        "id": "typesafe/jev-1.14",
        "architecture": {"output_modalities": ["decisions"]},
        "endpoints": ["/api/alpha/decisions"],
    })
}

fn text_record() -> serde_json::Value {
    json!({
        "id": "google/gemini-4-neon",
        "architecture": {"output_modalities": ["text"]},
        "endpoints": ["/api/v1/chat/completions", "/api/v1/responses"],
    })
}

#[test]
fn model_record_with_decisions_endpoint_is_a_decisions_model() {
    let record = ModelRecord::parse(&decisions_record().to_string()).unwrap();
    assert_eq!(record.endpoint(), ModelEndpoint::Decisions);
}

#[test]
fn model_record_with_decisions_modality_only_is_a_decisions_model() {
    let body = json!({"architecture": {"output_modalities": ["decisions"]}}).to_string();
    assert_eq!(
        ModelRecord::parse(&body).unwrap().endpoint(),
        ModelEndpoint::Decisions
    );
}

#[test]
fn text_model_record_uses_responses() {
    let record = ModelRecord::parse(&text_record().to_string()).unwrap();
    assert_eq!(record.endpoint(), ModelEndpoint::Responses);
}

#[test]
fn model_record_wrapped_in_data_is_read() {
    let body = json!({"data": decisions_record()}).to_string();
    assert_eq!(
        ModelRecord::parse(&body).unwrap().endpoint(),
        ModelEndpoint::Decisions
    );
}

#[test]
fn answers_parse_choice_refusal_and_unknown_types() {
    let body = json!({
        "id": "gen-dec-1",
        "answers": {
            "ruling": {
                "type": "choice",
                "choice": "deny",
                "probabilities": {"approve": 0.05, "deny": 0.9, "escalate": 0.05},
                "confidence": 0.9
            },
            "refused": {"type": "refusal"},
            "other": {"type": "number", "value": 3}
        }
    })
    .to_string();
    let answers = parse_answers(&body).unwrap();

    let Some(Answer::Choice {
        choice,
        probabilities,
    }) = answers.get("ruling")
    else {
        panic!("expected a choice answer");
    };
    assert_eq!(choice, "deny");
    assert_eq!(probabilities["deny"], 0.9);
    assert_eq!(answers.get("refused"), Some(&Answer::Declined));
    assert_eq!(answers.get("other"), Some(&Answer::Declined));
    assert_eq!(answers.get("missing"), None);
}

#[test]
fn malformed_answers_are_a_parse_error() {
    assert!(matches!(
        parse_answers("not json"),
        Err(ProviderError::Parse(_))
    ));
}

#[tokio::test]
async fn model_endpoint_is_looked_up_once_per_slug() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/model/~typesafe/jev-latest"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(decisions_record()))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server);

    assert_eq!(
        provider.lookup_endpoint("~typesafe/jev-latest").await,
        ModelEndpoint::Decisions
    );
    assert_eq!(
        provider.lookup_endpoint("~typesafe/jev-latest").await,
        ModelEndpoint::Decisions
    );
}

#[tokio::test]
async fn failed_lookup_assumes_responses_and_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/model/typesafe/jev-1.14"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server);

    for _ in 0..2 {
        assert_eq!(
            provider.lookup_endpoint("typesafe/jev-1.14").await,
            ModelEndpoint::Responses
        );
    }
}

#[tokio::test]
async fn decide_posts_the_typed_questions_and_parses_answers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/alpha/decisions"))
        .and(header("authorization", "Bearer sk-test"))
        .and(body_json(json!({
            "model": "typesafe/jev-1.14",
            "state": "Command: ls",
            "questions": {"ruling": {
                "type": "choice",
                "instructions": "Decide.",
                "criteria": {"approve": "safe", "deny": "unsafe"}
            }}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "answers": {"ruling": {
                "type": "choice",
                "choice": "approve",
                "probabilities": {"approve": 0.97, "deny": 0.03}
            }}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let answers = provider(&server)
        .post_decision("typesafe/jev-1.14", &request())
        .await
        .unwrap();

    assert!(matches!(
        answers.get("ruling"),
        Some(Answer::Choice { choice, .. }) if choice == "approve"
    ));
}

#[tokio::test]
async fn decide_maps_http_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/alpha/decisions"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": {"message": "bad", "code": "invalid_request"}
        })))
        .mount(&server)
        .await;

    let err = provider(&server)
        .post_decision("typesafe/jev-1.14", &request())
        .await
        .unwrap_err();

    assert!(matches!(
        err,
        ProviderError::Api {
            status_code: Some(400),
            ..
        }
    ));
}

const SHORT_LIMIT: Duration = Duration::from_millis(200);

/// The call under `SHORT_LIMIT`, failing instead of hanging if the limit is not applied.
async fn decide_briefly(provider: &OpenRouterProvider) -> Result<DecisionAnswers, ProviderError> {
    let request = request();
    let call = provider.post_decision_within(SHORT_LIMIT, "typesafe/jev-1.14", &request);
    tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("the call ends at its limit")
}

fn assert_timed_out(result: Result<DecisionAnswers, ProviderError>) {
    assert_eq!(
        result,
        Err(ProviderError::Network {
            message: "the decisions request timed out".to_string(),
            retryable: false,
        })
    );
}

#[tokio::test]
async fn a_decisions_reply_slow_to_start_times_out() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;

    assert_timed_out(decide_briefly(&provider(&server)).await);
}

#[tokio::test]
async fn a_decisions_reply_whose_body_stalls_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{")
            .unwrap();
        // Holds the connection open until the client gives up.
        let _ = stream.read_to_end(&mut Vec::new());
    });
    let provider = OpenRouterProvider::new(SecretValue::from("sk-test"))
        .unwrap()
        .with_base_url(&url);

    assert_timed_out(decide_briefly(&provider).await);
}
