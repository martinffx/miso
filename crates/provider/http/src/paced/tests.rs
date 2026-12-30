use super::*;
use crate::auth::SecretValue;
use crate::http_errors::non_success_error;
use crate::{ConfiguredProvider, OpenAiProvider, OpenRouterProvider};
use chrono::{DateTime, TimeDelta, Utc};
use futures::StreamExt;
use miso_core::config::{Endpoint, ProviderDefinition};
use miso_core::prompt::SystemContext;
use miso_core::provider::types::{CallPurpose, PauseReason, ProviderPause, StopReason};
use reqwest::StatusCode;
use reqwest::header::HeaderMap;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;
use tokio::time::{Instant, sleep};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// What the fake provider answers one call with.
enum Reply {
    Events(Vec<ProviderEvent>),
    After(Duration, Vec<ProviderEvent>),
    Never,
    /// Ends with no event, from a stream that panics if polled again.
    Ends,
}

/// Answers each model's calls from its script, then accepts them.
#[derive(Clone)]
struct Fake(Arc<FakeState>);

struct FakeState {
    script: Mutex<HashMap<String, VecDeque<Reply>>>,
    sent: Mutex<Vec<(String, Instant)>>,
    start: Instant,
}

impl Fake {
    fn new(replies: Vec<Reply>) -> Self {
        let fake = Self(Arc::new(FakeState {
            script: Mutex::default(),
            sent: Mutex::default(),
            start: Instant::now(),
        }));
        fake.script("m", replies);
        fake
    }

    fn script(&self, model: &str, replies: Vec<Reply>) {
        let mut script = self.0.script.lock().unwrap();
        script.entry(model.to_string()).or_default().extend(replies);
    }

    fn send(&self, model: &str) -> Reply {
        let mut sent = self.0.sent.lock().unwrap();
        sent.push((model.to_string(), Instant::now()));
        let mut script = self.0.script.lock().unwrap();
        script
            .get_mut(model)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| Reply::Events(accepted()))
    }

    /// Seconds after the start at which each call was sent.
    fn sent(&self) -> Vec<f64> {
        let sent = self.0.sent.lock().unwrap();
        sent.iter()
            .map(|(_, at)| seconds(*at - self.0.start))
            .collect()
    }

    fn sent_models(&self) -> Vec<String> {
        let sent = self.0.sent.lock().unwrap();
        sent.iter().map(|(model, _)| model.clone()).collect()
    }
}

impl Provider for Fake {
    async fn stream(
        &self,
        _scope: &CallScope,
        _projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        match self.send(settings.model.model()) {
            Reply::Events(events) => Box::pin(futures::stream::iter(events)),
            Reply::After(delay, events) => Box::pin(
                futures::stream::once(sleep(delay))
                    .flat_map(move |()| futures::stream::iter(events.clone())),
            ),
            Reply::Never => Box::pin(futures::stream::pending()),
            Reply::Ends => Box::pin(futures::stream::unfold((), |()| async { None })),
        }
    }

    async fn decide(
        &self,
        model: &str,
        _request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        match self.send(model) {
            Reply::Events(events) => match events.into_iter().next() {
                Some(ProviderEvent::Error(err)) => Err(err),
                _ => Ok(DecisionAnswers::default()),
            },
            _ => std::future::pending().await,
        }
    }

    async fn model_endpoint(&self, _model: &str) -> ModelEndpoint {
        ModelEndpoint::Decisions
    }
}

fn accepted() -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta("ok".to_string()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

fn http_error(status: u16, retry_after: Option<&str>) -> ProviderError {
    let mut headers = HeaderMap::new();
    if let Some(value) = retry_after {
        headers.insert("retry-after", value.parse().unwrap());
    }
    non_success_error(
        "Example",
        "Gateway",
        "Responses",
        None,
        StatusCode::from_u16(status).unwrap(),
        &headers,
        "",
    )
}

fn failed(status: u16, retry_after: Option<&str>) -> Reply {
    Reply::Events(vec![ProviderEvent::Error(http_error(status, retry_after))])
}

fn refused(retry_after: u64) -> Reply {
    failed(429, Some(&retry_after.to_string()))
}

fn seconds(duration: Duration) -> f64 {
    (duration.as_millis() as f64 / 100.0).round() / 10.0
}

fn no_jitter(_: Duration) -> Duration {
    Duration::ZERO
}

fn full_jitter(max: Duration) -> Duration {
    max
}

/// A wall clock that stands still on a whole second, so a reported wait reads exactly.
fn wall() -> DateTime<Utc> {
    DateTime::UNIX_EPOCH
}

fn paced(fake: &Fake) -> Paced<Fake> {
    Paced::with(fake.clone(), no_jitter, wall)
}

fn scope() -> CallScope {
    CallScope {
        session_id: Uuid::nil(),
        workspace_root: "/work".into(),
        env: miso_core::project::ClientEnv::default(),
        purpose: CallPurpose::Conversation,
    }
}

fn projection() -> PromptProjection {
    PromptProjection::new(SystemContext::from_prompt_body(""), Vec::new())
}

fn settings(model: &str) -> CallSettings {
    CallSettings {
        model: format!("openai/{model}").parse().unwrap(),
        reasoning_effort: None,
    }
}

fn request() -> DecisionRequest {
    DecisionRequest {
        state: String::new(),
        questions: BTreeMap::new(),
    }
}

async fn open<P: Provider>(
    provider: &P,
    model: &str,
) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
    provider
        .stream(&scope(), &projection(), &settings(model))
        .await
}

async fn call<P: Provider>(provider: &P, model: &str) -> Vec<ProviderEvent> {
    open(provider, model).await.collect().await
}

/// The reason and the seconds left of a wait, read as it is reported.
fn wait(event: Option<ProviderEvent>) -> (PauseReason, f64) {
    let Some(ProviderEvent::Paused(ProviderPause { reason, retry_at })) = event else {
        panic!("expected a wait, got {event:?}");
    };
    let left = (retry_at - wall()).to_std().unwrap_or_default();
    (reason, seconds(left))
}

/// The waits a call reports before its reply.
async fn waits<P: Provider>(provider: &P, model: &str) -> Vec<f64> {
    let mut stream = open(provider, model).await;
    let mut waits = Vec::new();
    loop {
        match stream.next().await {
            event @ Some(ProviderEvent::Paused(_)) => waits.push(wait(event).1),
            event => {
                assert_eq!(event, accepted().into_iter().next());
                return waits;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_call_waits_for_retry_after_and_is_sent_again() {
    let fake = Fake::new(vec![refused(10)]);
    let mut stream = open(&paced(&fake), "m").await;

    assert_eq!(wait(stream.next().await), (PauseReason::RateLimited, 10.0));
    assert_eq!(stream.collect::<Vec<_>>().await, accepted());
    assert_eq!(fake.sent(), [0.0, 10.0]);
}

#[tokio::test(start_paused = true)]
async fn the_reported_retry_at_is_a_whole_second_and_never_before_the_send() {
    fn mid_second() -> DateTime<Utc> {
        wall() + TimeDelta::milliseconds(250)
    }
    let fake = Fake::new(vec![refused(10)]);
    let paced = Paced::with(fake.clone(), no_jitter, mid_second);
    let mut stream = open(&paced, "m").await;

    let event = stream.next().await;

    let Some(ProviderEvent::Paused(pause)) = event else {
        panic!("expected a wait, got {event:?}");
    };
    assert_eq!(pause.retry_at, wall() + TimeDelta::seconds(11));
    assert_eq!(stream.collect::<Vec<_>>().await, accepted());
    assert_eq!(fake.sent(), [0.0, 10.0]);
}

#[tokio::test(start_paused = true)]
async fn an_accepted_call_yields_exactly_the_inner_events() {
    let mut events = accepted();
    events.insert(1, ProviderEvent::Error(http_error(429, Some("5"))));
    let fake = Fake::new(vec![Reply::Events(events.clone())]);

    assert_eq!(call(&paced(&fake), "m").await, events);
    assert_eq!(fake.sent(), [0.0]);
}

#[tokio::test(start_paused = true)]
async fn without_retry_after_the_step_doubles_to_a_minute_and_resets_when_accepted() {
    let fake = Fake::new((0..20).map(|_| failed(429, None)).collect());
    let paced = paced(&fake);

    let mut expected = vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
    expected.resize(20, 60.0);
    assert_eq!(waits(&paced, "m").await, expected);

    fake.script("m", vec![failed(429, None)]);
    assert_eq!(waits(&paced, "m").await, [1.0]);
}

#[tokio::test(start_paused = true)]
async fn calls_refused_together_raise_the_step_once() {
    let refused_together = || {
        Reply::After(
            Duration::from_millis(100),
            vec![ProviderEvent::Error(http_error(429, None))],
        )
    };
    let fake = Fake::new((0..12).map(|_| refused_together()).collect());
    let paced = paced(&fake);

    tokio::join!(
        call(&paced, "m"),
        call(&paced, "m"),
        call(&paced, "m"),
        call(&paced, "m")
    );

    // Pauses of 1s, 2s and 4s, each after the 0.1s the refusals take.
    let expected: Vec<f64> = [0.0, 1.1, 3.2, 7.3]
        .into_iter()
        .flat_map(|at| [at; 4])
        .collect();
    assert_eq!(fake.sent(), expected);
}

#[tokio::test(start_paused = true)]
async fn a_short_retry_after_does_not_cut_the_step() {
    let fake = Fake::new(vec![refused(0), refused(1), refused(9)]);

    assert_eq!(waits(&paced(&fake), "m").await, [1.0, 2.0, 9.0]);
}

#[tokio::test(start_paused = true)]
async fn every_refusal_status_pauses_with_its_reason() {
    for (status, reason) in [
        (429, PauseReason::RateLimited),
        (503, PauseReason::Overloaded),
        (529, PauseReason::Overloaded),
    ] {
        let fake = Fake::new(vec![failed(status, Some("3"))]);
        let mut stream = open(&paced(&fake), "m").await;

        assert_eq!(wait(stream.next().await), (reason, 3.0), "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn each_waiting_call_adds_up_to_a_quarter_of_the_pause_or_a_second() {
    for (retry_after, expected) in [(2, 3.0), (100, 125.0)] {
        let fake = Fake::new(vec![refused(retry_after)]);
        let paced = Paced::with(fake.clone(), full_jitter, wall);

        assert_eq!(waits(&paced, "m").await, [expected]);
        assert_eq!(fake.sent(), [0.0, expected]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_retry_after_of_five_minutes_is_waited_out() {
    let fake = Fake::new(vec![refused(300)]);

    assert_eq!(waits(&paced(&fake), "m").await, [300.0]);
}

#[tokio::test(start_paused = true)]
async fn a_longer_retry_after_fails_at_once_and_holds_no_one_back() {
    for (retry_after, asked) in [
        ("301", "6m"),
        ("2520", "42m"),
        ("7200", "2h"),
        ("7500", "2h 5m"),
        ("99999999999999999999999", "5124095576030431h 1m"),
    ] {
        let fake = Fake::new(vec![failed(503, Some(retry_after))]);
        let paced = paced(&fake);

        let events = call(&paced, "m").await;

        let [
            ProviderEvent::Error(ProviderError::Api {
                message,
                status_code: Some(503),
                refusal: None,
                ..
            }),
        ] = events.as_slice()
        else {
            panic!("expected one error, got {events:?}");
        };
        assert_eq!(
            message,
            &format!(
                "Example Responses request failed: 503 Service Unavailable; the provider asked to wait {asked}"
            )
        );
        assert_eq!(waits(&paced, "m").await, Vec::<f64>::new());
        assert_eq!(fake.sent(), [0.0, 0.0]);
    }
}

#[tokio::test(start_paused = true)]
async fn calls_to_one_model_share_a_pause_and_other_models_are_sent() {
    let fake = Fake::new(vec![refused(10)]);
    let paced = paced(&fake);
    let mut first = open(&paced, "m").await;
    wait(first.next().await);

    let mut second = open(&paced, "m").await;
    assert_eq!(wait(second.next().await), (PauseReason::RateLimited, 10.0));
    assert_eq!(call(&paced, "other").await, accepted());
    assert_eq!(fake.sent_models(), ["m", "other"]);

    assert_eq!(first.collect::<Vec<_>>().await, accepted());
    assert_eq!(second.collect::<Vec<_>>().await, accepted());
    assert_eq!(fake.sent(), [0.0, 0.0, 10.0, 10.0]);
}

#[tokio::test(start_paused = true)]
async fn calls_waiting_on_one_pause_go_again_at_different_moments() {
    thread_local!(static DRAWS: Cell<u32> = const { Cell::new(0) });
    /// Longer on every draw.
    fn growing_jitter(max: Duration) -> Duration {
        DRAWS.set(DRAWS.get() + 1);
        max * DRAWS.get() / 10
    }
    let fake = Fake::new(vec![refused(40)]);
    let paced = Paced::with(fake.clone(), growing_jitter, wall);
    let mut first = open(&paced, "m").await;
    wait(first.next().await);
    let mut second = open(&paced, "m").await;
    wait(second.next().await);

    tokio::join!(first.collect::<Vec<_>>(), second.collect::<Vec<_>>());

    let sent = fake.sent();
    assert_eq!(sent.len(), 3);
    assert!(40.0 < sent[1] && sent[1] < sent[2], "{sent:?}");
}

#[tokio::test]
async fn the_endpoint_of_a_model_is_the_one_its_provider_reports() {
    let paced = paced(&Fake::new(Vec::new()));
    assert_eq!(paced.model_endpoint("m").await, ModelEndpoint::Decisions);
}

#[tokio::test(start_paused = true)]
async fn the_stream_resolves_before_the_provider_yields_anything() {
    let fake = Fake::new(vec![Reply::Never]);

    let _stream = open(&paced(&fake), "m").await;

    assert_eq!(fake.sent(), [0.0]);
    assert_eq!(Instant::now(), fake.0.start);
}

#[tokio::test(start_paused = true)]
async fn a_late_refusal_lengthens_the_pause_without_raising_the_step() {
    let fake = Fake::new(vec![
        failed(429, None),
        Reply::After(
            Duration::from_millis(500),
            vec![ProviderEvent::Error(http_error(429, Some("10")))],
        ),
        failed(429, None),
    ]);
    let paced = paced(&fake);
    let first = open(&paced, "m").await;
    let second = open(&paced, "m").await;

    let (first, second) = tokio::join!(first.collect::<Vec<_>>(), second.collect::<Vec<_>>());

    // The call refused at 10.5s pauses for the second step, 2s, and holds the other back too.
    // Had the late refusal raised the step, it would be 4s.
    assert_eq!(fake.sent(), [0.0, 0.0, 10.5, 12.5, 12.5]);
    assert!(first.ends_with(&accepted()) && second.ends_with(&accepted()));
}

#[tokio::test(start_paused = true)]
async fn a_pause_lengthened_during_a_sleep_is_reported_again() {
    let fake = Fake::new(vec![
        refused(10),
        Reply::After(
            Duration::from_secs(5),
            vec![ProviderEvent::Error(http_error(503, Some("20")))],
        ),
    ]);
    let paced = paced(&fake);
    let mut first = open(&paced, "m").await;
    let second = open(&paced, "m").await;
    assert_eq!(wait(first.next().await).1, 10.0);

    let (event, _) = tokio::join!(first.next(), second.collect::<Vec<_>>());

    assert_eq!(wait(event), (PauseReason::Overloaded, 15.0));
    assert_eq!(first.collect::<Vec<_>>().await, accepted());
    assert_eq!(fake.sent(), [0.0, 0.0, 25.0, 25.0]);
}

#[tokio::test(start_paused = true)]
async fn a_late_success_does_not_shorten_the_pause() {
    let fake = Fake::new(vec![
        refused(10),
        Reply::After(Duration::from_secs(2), accepted()),
    ]);
    let paced = paced(&fake);
    let first = open(&paced, "m").await;
    let second = open(&paced, "m").await;

    let third = async {
        assert_eq!(second.collect::<Vec<_>>().await, accepted());
        waits(&paced, "m").await
    };
    let (_, third) = tokio::join!(first.collect::<Vec<_>>(), third);

    assert_eq!(third, [8.0]);
    assert_eq!(fake.sent(), [0.0, 0.0, 10.0, 10.0]);
}

#[tokio::test(start_paused = true)]
async fn dropping_a_waiting_stream_sends_nothing_more() {
    let fake = Fake::new(vec![refused(10)]);
    let paced = paced(&fake);
    let mut first = open(&paced, "m").await;
    wait(first.next().await);
    let mut dropped = open(&paced, "m").await;
    wait(dropped.next().await);

    tokio::select! {
        _ = dropped.next() => panic!("the pause is not over"),
        () = sleep(Duration::from_secs(5)) => {}
    }
    drop(dropped);

    assert_eq!(first.collect::<Vec<_>>().await, accepted());
    sleep(Duration::from_secs(60)).await;
    assert_eq!(fake.sent(), [0.0, 10.0]);
}

#[tokio::test]
async fn a_stream_that_ends_with_no_event_is_not_polled_again() {
    let fake = Fake::new(vec![Reply::Ends]);

    assert_eq!(call(&paced(&fake), "m").await, []);
    assert_eq!(fake.sent().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn other_failures_are_passed_through_once() {
    let mut without_refusal = http_error(429, None);
    if let ProviderError::Api { refusal, .. } = &mut without_refusal {
        *refusal = None;
    }
    for error in [
        http_error(500, Some("5")),
        http_error(401, None),
        without_refusal,
        ProviderError::Parse("bad".to_string()),
    ] {
        let events = vec![ProviderEvent::Error(error)];
        let fake = Fake::new(vec![Reply::Events(events.clone())]);
        let paced = paced(&fake);

        assert_eq!(call(&paced, "m").await, events);
        assert_eq!(call(&paced, "m").await, accepted());
        assert_eq!(fake.sent(), [0.0, 0.0]);
    }
}

#[tokio::test(start_paused = true)]
async fn another_failure_leaves_the_step_as_it_was() {
    let fake = Fake::new(vec![
        failed(429, None),
        failed(500, None),
        failed(429, None),
    ]);
    let paced = paced(&fake);

    let _ = call(&paced, "m").await;
    assert_eq!(waits(&paced, "m").await, [2.0]);
}

#[tokio::test(start_paused = true)]
async fn decide_waits_out_a_pause_shared_with_streams() {
    let fake = Fake::new(vec![refused(10), failed(429, None)]);
    let paced = paced(&fake);

    let decided = paced.decide("m", &request()).await;

    assert_eq!(decided, Ok(DecisionAnswers::default()));
    // The second refusal is the second step.
    assert_eq!(fake.sent(), [0.0, 10.0, 12.0]);

    fake.script("m", vec![refused(10)]);
    let mut stream = open(&paced, "m").await;
    wait(stream.next().await);
    assert_eq!(paced.decide("m", &request()).await.map(|_| ()), Ok(()));
    assert_eq!(fake.sent()[3..], [12.0, 22.0]);
}

#[tokio::test(start_paused = true)]
async fn decide_passes_other_failures_and_a_long_wait_through() {
    let fake = Fake::new(vec![failed(500, None), refused(2520)]);
    let paced = paced(&fake);

    assert_eq!(
        paced.decide("m", &request()).await,
        Err(http_error(500, None))
    );
    let error = paced.decide("m", &request()).await.unwrap_err();
    assert!(error.to_string().ends_with("asked to wait 42m"), "{error}");
}

/// A server that refuses the first call to `route`, then answers `ok`.
async fn refusing_once(route: &str, ok: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(ok)
        .expect(1)
        .mount(&server)
        .await;
    server
}

async fn assert_waits_then_answers<P: Provider + Send + Sync + 'static>(provider: P) {
    let paced = Paced::with(provider, no_jitter, wall);
    let events = call(&paced, "m").await;

    assert!(
        matches!(
            events.as_slice(),
            [
                ProviderEvent::Paused(_),
                ProviderEvent::TextDelta(text),
                ..,
                ProviderEvent::Done { .. }
            ] if text == "hi"
        ),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_429_then_a_200_succeeds_on_responses() {
    let ok = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
              data: {\"type\":\"response.completed\",\"response\":{}}\n\n";
    let server = refusing_once("/responses", ResponseTemplate::new(200).set_body_string(ok)).await;
    let provider = OpenAiProvider::for_api_key_at(
        SecretValue::from("sk-test"),
        format!("{}/responses", server.uri()),
    )
    .unwrap();

    assert_waits_then_answers(provider).await;
}

#[tokio::test]
async fn a_429_then_a_200_succeeds_on_chat_completions() {
    let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n\
              data: [DONE]\n\n";
    let server = refusing_once(
        "/chat/completions",
        ResponseTemplate::new(200).set_body_string(ok),
    )
    .await;
    let definition = ProviderDefinition::configured(
        server.uri(),
        Endpoint::ChatCompletions {
            reasoning_field: None,
            token_limit_field: Default::default(),
            stream_usage: false,
        },
        "EXAMPLE_TOKEN",
    );
    let provider = ConfiguredProvider::new(
        &definition,
        SecretValue::from("sk-test"),
        "Example",
        "example",
    )
    .unwrap();

    assert_waits_then_answers(provider).await;
}

#[tokio::test]
async fn a_429_then_a_200_succeeds_on_decisions() {
    let ok = ResponseTemplate::new(200).set_body_string(r#"{"answers":{}}"#);
    let server = refusing_once("/api/alpha/decisions", ok).await;
    let provider = OpenRouterProvider::new(SecretValue::from("sk-test"))
        .unwrap()
        .with_base_url(&server.uri());
    let paced = Paced::with(provider, no_jitter, wall);

    let answers = paced.decide("m", &request()).await;

    assert_eq!(answers, Ok(DecisionAnswers::default()));
}
