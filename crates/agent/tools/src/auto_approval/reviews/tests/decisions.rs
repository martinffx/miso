//! Reviews against a Decisions Model: the typed question goes through `decide`, never `stream`.

use super::*;
use miso_core::provider::types::Answer;
use std::collections::BTreeMap;

fn decisions_provider(decisions: Vec<Result<DecisionAnswers, ProviderError>>) -> FakeProvider {
    FakeProvider {
        endpoint: ModelEndpoint::Decisions,
        decisions: Arc::new(Mutex::new(decisions.into())),
        ..FakeProvider::with_events(Vec::new())
    }
}

fn answered(choice: &str, p: f64) -> Result<DecisionAnswers, ProviderError> {
    Ok(DecisionAnswers(BTreeMap::from([(
        "ruling".to_string(),
        Answer::Choice {
            choice: choice.to_string(),
            probabilities: BTreeMap::from([(choice.to_string(), p)]),
        },
    )])))
}

async fn review_one(provider: &FakeProvider, command: &str) -> Ruling {
    let resolver = FakeResolver::ok(
        model_id("openrouter/~typesafe/jev-latest"),
        provider.clone(),
    );
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());
    let (session, _) = reviewing_session(&[command]);
    reviews.sync_with_permissions(&session, None, &resolver);
    tokio::time::timeout(TEST_TIMEOUT + provider.decide_delay, reviews.next())
        .await
        .expect("review settles")
        .2
}

#[tokio::test]
async fn a_decisions_model_review_maps_the_answer_and_never_streams() {
    let provider = decisions_provider(vec![answered("approve", 0.95), answered("deny", 0.9)]);

    assert_eq!(review_one(&provider, "ls").await, Ruling::Approve);
    assert!(matches!(
        review_one(&provider, "rm -rf /tmp/x").await,
        Ruling::Deny(_)
    ));

    assert!(provider.calls().is_empty());
    let requests = provider.decision_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, "~typesafe/jev-latest");
    assert!(requests[0].1.state.contains("ls"));
    assert!(requests[0].1.questions.contains_key("ruling"));
}

/// The provider times each Decisions request itself and may wait out a pause between them.
#[tokio::test(start_paused = true)]
async fn a_decide_call_is_not_timed_by_the_review() {
    let provider = FakeProvider {
        decide_delay: REVIEW_TIMEOUT * 10,
        ..decisions_provider(vec![answered("approve", 0.95)])
    };

    assert_eq!(review_one(&provider, "ls").await, Ruling::Approve);
}

#[tokio::test]
async fn a_decisions_error_escalates_with_the_error() {
    let provider = decisions_provider(vec![Err(ProviderError::Api {
        message: "boom".to_string(),
        status_code: Some(500),
        error_code: None,
        refusal: None,
    })]);

    let Ruling::Escalate(reason) = review_one(&provider, "ls").await else {
        panic!("expected escalation");
    };
    assert!(reason.as_str().contains("boom"));
    assert!(provider.calls().is_empty());
}

#[tokio::test]
async fn a_declined_answer_escalates() {
    let provider = decisions_provider(vec![Ok(DecisionAnswers(BTreeMap::from([(
        "ruling".to_string(),
        Answer::Declined,
    )])))]);

    assert!(matches!(
        review_one(&provider, "ls").await,
        Ruling::Escalate(_)
    ));
}
