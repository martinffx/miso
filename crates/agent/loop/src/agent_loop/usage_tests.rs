//! Usage recorded by the loop: how a Provider Call's `Usage` event is priced into the Session,
//! and that it never disturbs the delivery of child results.
use super::harness::{ChannelProvider, LoopHarness, seed};
use super::provider_switch_tests::{model, submit};
use super::root_subagent_tests::{RootProvider, terminal_child};
use super::*;
use miso_core::config::{Config, ProviderId};
use miso_core::credentials::CredentialStatus;
use miso_core::model_catalog::Catalog;
use miso_core::provider::types::{
    MicroUsd, ProviderError, ProviderEvent, ProviderUsage, StopReason, TokenCounts,
};
use miso_core::types::event::SessionEvent;
use miso_core::types::{CallCost, CallUsage, ContextFill, ModelUsage, RunOutcome, SessionUsage};

type Streams = mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>;

/// Prices in USD per 1M tokens: `gpt-test` input 2, cache read 0.5, output 8; `gpt-other` input 1
/// and output 1; OpenRouter's `vendor/model` input 2 and output 8.
const CATALOG: &str = r#"{
    "openai": {"models": {
        "gpt-test": {"cost": {"input": 2.0, "output": 8.0, "cache_read": 0.5}, "limit": {"context": 400000}},
        "gpt-other": {"cost": {"input": 1.0, "output": 1.0}, "limit": {"context": 100000}},
        "gpt-capped": {"cost": {"input": 1.0, "output": 1.0}, "limit": {"context": 400000, "input": 272000}}
    }},
    "openrouter": {"models": {
        "vendor/model": {"cost": {"input": 2.0, "output": 8.0}, "limit": {"context": 200000}}
    }}
}"#;

fn catalog() -> ModelCatalog {
    ModelCatalog::loaded(Catalog::parse(CATALOG.as_bytes()).unwrap())
}

fn tokens(input: u64, cached: u64, output: u64) -> TokenCounts {
    TokenCounts {
        input,
        cached,
        output,
    }
}

fn usage_event(tokens: TokenCounts, billed: Option<u64>) -> ProviderEvent {
    ProviderEvent::Usage(ProviderUsage {
        tokens,
        billed: billed.map(MicroUsd),
    })
}

fn done() -> ProviderEvent {
    ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }
}

fn unused_provider() -> Arc<ChannelProvider> {
    let (tx, _rx) = mpsc::unbounded_channel();
    Arc::new(ChannelProvider(tx))
}

/// A root on `model` pricing with `models`, whose provider hands out one stream per call.
fn harness_on(model_id: &str, models: ModelCatalog) -> (LoopHarness, Streams) {
    let (streams_tx, streams) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_models(
        model(model_id),
        models,
        ChannelProvider(streams_tx),
        unused_provider(),
    );
    (harness, streams)
}

/// The one row a Session that only used `id` has.
fn only_row(id: &str, tokens: TokenCounts, cost: u64, cost_incomplete: bool) -> [ModelUsage; 1] {
    [ModelUsage {
        model: model(id),
        tokens,
        cost: MicroUsd(cost),
        cost_incomplete,
    }]
}

/// Runs one call that reports `usage` then finishes, and returns the Session's usage.
async fn usage_of_one_call(
    model_id: &str,
    models: ModelCatalog,
    usage: ProviderEvent,
) -> SessionUsage {
    let (mut harness, mut streams) = harness_on(model_id, models);
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(usage).unwrap();
    stream.send(done()).unwrap();
    harness
        .session_until(|session| !session.usage().is_empty())
        .await
        .usage()
        .clone()
}

#[tokio::test]
async fn a_billed_cost_is_recorded_as_billed() {
    // The catalog would estimate 2,000 + 800; the Provider's 420 wins.
    let usage = usage_of_one_call(
        "openrouter/vendor/model",
        catalog(),
        usage_event(tokens(1000, 0, 100), Some(420)),
    )
    .await;
    assert_eq!(
        usage,
        SessionUsage {
            tokens: tokens(1000, 0, 100),
            cost: MicroUsd(420),
            cost_incomplete: false,
            by_model: only_row("openrouter/vendor/model", tokens(1000, 0, 100), 420, false)
                .into_iter()
                .collect(),
            last_call: Some(ContextFill {
                used: 1100,
                window: Some(200_000)
            }),
        }
    );
}

#[tokio::test]
async fn an_unbilled_call_with_a_catalog_price_is_estimated_with_its_context_window() {
    // 600 fresh at 2 + 400 cached at 0.5 + 100 output at 8 micro-USD per token.
    let usage = usage_of_one_call(
        "openai/gpt-test",
        catalog(),
        usage_event(tokens(1000, 400, 100), None),
    )
    .await;
    assert_eq!(
        usage,
        SessionUsage {
            tokens: tokens(1000, 400, 100),
            cost: MicroUsd(2200),
            cost_incomplete: false,
            by_model: only_row("openai/gpt-test", tokens(1000, 400, 100), 2200, false)
                .into_iter()
                .collect(),
            last_call: Some(ContextFill {
                used: 1100,
                window: Some(400_000)
            }),
        }
    );
}

fn catalog_for_configured_profile() -> ModelCatalog {
    let config: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"openai\"]\n",
    )
    .unwrap();
    let models = ModelCatalog::with_providers(config.providers);
    models.publish(Catalog::parse(CATALOG.as_bytes()).unwrap());
    models
}

#[tokio::test]
async fn a_configured_profiles_call_is_priced_from_its_mapping() {
    // `cf` maps to models.dev's `openai`, so its `gpt-test` is priced and sized like openai's.
    let usage = usage_of_one_call(
        "cf/gpt-test",
        catalog_for_configured_profile(),
        usage_event(tokens(1000, 0, 100), None),
    )
    .await;

    assert_eq!(usage.cost, MicroUsd(2800));
    assert!(!usage.cost_incomplete);
    assert_eq!(usage.last_call.unwrap().window, Some(400_000));
}

#[tokio::test]
async fn context_fill_measures_the_prompt_against_the_input_limit_when_the_catalog_has_one() {
    let capped = usage_of_one_call(
        "openai/gpt-capped",
        catalog(),
        usage_event(tokens(136_000, 0, 50_000), None),
    )
    .await;
    // 136,000 / 272,000, ignoring the 50,000 output tokens.
    assert_eq!(capped.context_percent(), Some(50));

    let uncapped = usage_of_one_call(
        "openai/gpt-test",
        catalog(),
        usage_event(tokens(100_000, 0, 100_000), None),
    )
    .await;
    // (100,000 + 100,000) / 400,000.
    assert_eq!(uncapped.context_percent(), Some(50));
}

#[tokio::test]
async fn an_unknown_model_or_an_empty_catalog_records_unknown_cost_and_no_window() {
    for models in [catalog(), ModelCatalog::empty()] {
        let usage = usage_of_one_call(
            "openai/not-in-catalog",
            models,
            usage_event(tokens(1000, 0, 100), None),
        )
        .await;
        assert_eq!(
            usage,
            SessionUsage {
                tokens: tokens(1000, 0, 100),
                cost: MicroUsd(0),
                cost_incomplete: true,
                by_model: only_row("openai/not-in-catalog", tokens(1000, 0, 100), 0, true)
                    .into_iter()
                    .collect(),
                last_call: Some(ContextFill {
                    used: 1100,
                    window: None
                }),
            }
        );
    }
}

#[tokio::test]
async fn a_same_provider_model_switch_mid_stream_prices_at_the_calls_original_model() {
    let (mut harness, mut streams) = harness_on("openai/gpt-test", catalog());
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    harness.session_until(|s| s.turns().len() == 2).await;

    harness.send(Action::SetModel(model("openai/gpt-other")));
    harness
        .session_until(|s| super::harness::shown_model(s) == Some(model("openai/gpt-other")))
        .await;
    stream
        .send(usage_event(tokens(1000, 0, 100), None))
        .unwrap();
    stream.send(done()).unwrap();

    // gpt-test: 1000 * 2 + 100 * 8. gpt-other would be 1100, with a 100,000 window.
    let session = harness
        .session_until(|session| !session.usage().is_empty())
        .await;
    let usage = session.usage();
    assert!(usage.by_model.iter().eq(&only_row(
        "openai/gpt-test",
        tokens(1000, 0, 100),
        2800,
        false
    )));
    assert_eq!(usage.cost, MicroUsd(2800));
    assert_eq!(usage.last_call.unwrap().window, Some(400_000));
}

/// A root with a provider switch, which lets a test deliver a finished child to it.
fn root_with_children() -> (LoopHarness, Streams) {
    let (streams_tx, streams) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_providers(
        vec![(
            ProviderId::new("openai").unwrap(),
            CredentialStatus::Available,
        )],
        ChannelProvider(streams_tx),
        unused_provider(),
        Vec::new(),
    );
    (harness, streams)
}

/// A settled child that recorded one billed call of 5,000 input and 900 output tokens.
fn child_with_usage(root: uuid::Uuid) -> Session {
    let call = CallUsage {
        tokens: tokens(5000, 0, 900),
        cost: CallCost::Billed(MicroUsd(100_000)),
        context: ContextFill {
            used: 5900,
            window: Some(200_000),
        },
    };
    terminal_child(
        root,
        RunOutcome::Completed {
            response: "done".into(),
        },
    )
    .fold(&SessionEvent::UsageRecorded {
        usage: call,
        model: None,
    })
    .unwrap()
}

#[tokio::test]
async fn usage_then_error_records_usage_and_still_reverts_submitted_child_results() {
    let (mut harness, mut streams) = root_with_children();
    let child = child_with_usage(harness.root);
    seed(&harness.store, &child);
    harness.finish_child(child);
    // The child's result is submitted with the wake's provider call.
    let stream = streams.recv().await.unwrap();
    harness
        .session_until(Session::has_submitting_child_results)
        .await;

    stream.send(usage_event(tokens(10, 0, 5), None)).unwrap();
    stream
        .send(ProviderEvent::Error(ProviderError::Parse("bad".into())))
        .unwrap();

    let session = harness
        .session_until(|session| {
            session.has_pending_child_results() && !session.has_submitting_child_results()
        })
        .await;
    // The failed call's own usage counts beside the child's absorbed usage.
    assert_eq!(session.usage().tokens, tokens(5010, 0, 905));
}

#[tokio::test]
async fn a_childs_usage_reaches_the_roots_totals_after_import() {
    let (mut harness, _streams) = root_with_children();
    let child = child_with_usage(harness.root);
    seed(&harness.store, &child);
    harness.finish_child(child);

    let session = harness
        .session_until(|session| !session.usage().is_empty())
        .await;
    // A child never moves the root's context fill.
    assert_eq!(
        *session.usage(),
        SessionUsage {
            tokens: tokens(5000, 0, 900),
            cost: MicroUsd(100_000),
            cost_incomplete: false,
            by_model: Default::default(),
            last_call: None,
        }
    );
}

/// A child provider whose one call reports `usage` and finishes.
struct UsageChild(ProviderEvent);
impl Provider for UsageChild {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::TextDelta("done".into()),
            self.0.clone(),
            done(),
        ]))
    }
}

#[tokio::test]
async fn a_launched_childs_priced_usage_reaches_the_roots_totals() {
    let mut harness = LoopHarness::root_with_models(
        model("openai/gpt-test"),
        catalog(),
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(UsageChild(usage_event(tokens(1000, 400, 100), None))),
    );
    submit(&harness, "delegate");

    // 600 fresh at 2 + 400 cached at 0.5 + 100 output at 8 micro-USD per token.
    let session = harness
        .session_until(|session| !session.usage().is_empty())
        .await;
    assert_eq!(
        *session.usage(),
        SessionUsage {
            tokens: tokens(1000, 400, 100),
            cost: MicroUsd(2200),
            cost_incomplete: false,
            by_model: only_row("openai/gpt-test", tokens(1000, 400, 100), 2200, false)
                .into_iter()
                .collect(),
            last_call: None,
        }
    );

    let children = harness.store.children(harness.root).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(
        *children[0].session.usage(),
        SessionUsage {
            tokens: tokens(1000, 400, 100),
            cost: MicroUsd(2200),
            cost_incomplete: false,
            by_model: only_row("openai/gpt-test", tokens(1000, 400, 100), 2200, false)
                .into_iter()
                .collect(),
            last_call: Some(ContextFill {
                used: 1100,
                window: Some(400_000)
            }),
        }
    );
}
