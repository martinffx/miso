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
    let session = harness
        .session_until(|s| s.live().context_breakdown().is_some())
        .await;
    let breakdown = session.live().context_breakdown().unwrap();
    assert_eq!(breakdown.model, model(model_id));
    assert_eq!(Some(breakdown.fill), session.usage().last_call);
    assert_eq!(
        breakdown.items.iter().map(|item| item.tokens).sum::<u64>(),
        breakdown.fill.used
    );
    session.usage().clone()
}

#[tokio::test]
async fn every_usage_report_invalidates_the_previous_breakdown_even_at_identical_fill() {
    use miso_core::replica::Replica;
    use miso_core::session_log::SessionUpdate;
    use miso_session::Start;

    let (mut harness, mut streams) = harness_on("openai/gpt-test", catalog());
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream
        .send(usage_event(tokens(1000, 0, 100), None))
        .unwrap();
    let first = harness
        .session_until(|s| s.live().context_breakdown().is_some())
        .await;
    let mut follower = harness.feed.attach(None).await.unwrap();
    let Start::Snapshot { seq, session } = follower.start.clone() else {
        unreachable!()
    };
    assert_eq!(
        first.live().context_breakdown(),
        session.live().context_breakdown()
    );
    let mut replica = Replica::new(seq, *session);
    stream.send(usage_event(tokens(900, 0, 200), None)).unwrap();
    let recorded = follower.recv().await.unwrap().unwrap();
    assert!(matches!(recorded, SessionUpdate::Committed(_)));
    replica.apply(&recorded).unwrap();
    assert_eq!(replica.session().usage().last_call, first.usage().last_call);
    assert!(replica.session().live().context_breakdown().is_none());
    replica
        .apply(&follower.recv().await.unwrap().unwrap())
        .unwrap();
    let detail = replica.session().live().context_breakdown().unwrap();
    assert_eq!(Some(detail.fill), first.usage().last_call);
    assert_ne!(Some(detail), first.live().context_breakdown());
    assert_eq!(replica.session().usage().tokens, tokens(1900, 0, 300));
    let replay = harness.record(harness.root).await;
    assert_eq!(replay.usage(), replica.session().usage());
    assert!(replay.live().context_breakdown().is_none());
}

#[tokio::test]
async fn a_reload_changes_the_next_projection_and_preserves_the_pending_estimate() {
    use crate::fake_providers::FakeProviders;
    use miso_core::instructions::{InstructionFile, InstructionScope, InstructionSet};
    use miso_core::project::{ClientEnv, Project, ProjectContext, SessionOrigin};
    use miso_core::prompt::PromptModeRegistry;
    use miso_core::types::ContextKind;

    let (send, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root_with_switch_in_workspace(
        FakeProviders::switch(|_| panic!("unexpected provider switch"), Vec::new),
        ChannelProvider(send),
        unused_provider(),
        Config::on_openai().model,
    );
    submit(&harness, "first");
    let stream = streams.recv().await.unwrap();
    let dir = harness.config_path();
    let cwd = dir.parent().unwrap();
    let context = ProjectContext {
        origin: SessionOrigin::new(cwd.to_owned(), cwd.to_owned()).unwrap(),
        project: Project::from_cwd(cwd).unwrap(),
        env: ClientEnv::from_vars([("HOME", cwd)]),
        instructions: InstructionSet::new(vec![InstructionFile::new(
            InstructionScope::Local,
            "AGENTS.md",
            "reloaded instructions",
        )]),
        skills: Default::default(),
        agents: Default::default(),
    };
    harness.send_command(Command::Reload(Box::new(crate::RootReload {
        config: harness.session().live().config().unwrap().clone(),
        prompt_modes: PromptModeRegistry::built_in(),
        context: Arc::new(context),
        tool_limits: Default::default(),
        shell_rules: Default::default(),
        config_mcp_rules: Default::default(),
        read_roots: Vec::new(),
        sandbox: Arc::new(miso_tools::ShellSandbox::Off),
        max_children: 1,
        changed_providers: Vec::new(),
    })));
    stream
        .send(ProviderEvent::TextDelta("answer".into()))
        .unwrap();
    stream.send(usage_event(tokens(1000, 0, 0), None)).unwrap();
    stream.send(done()).unwrap();
    let first = harness
        .session_until(|s| s.live().context_breakdown().is_some() && !s.is_in_flight())
        .await;
    let has_file = |s: &Session| {
        s.live()
            .context_breakdown()
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i.kind, ContextKind::Instruction(_)))
    };
    assert!(!has_file(&first));
    submit(&harness, "next");
    let next = streams.recv().await.unwrap();
    next.send(usage_event(tokens(2000, 0, 0), None)).unwrap();
    let second = harness
        .session_until(|s| {
            s.live()
                .context_breakdown()
                .is_some_and(|d| d.fill.used == 2000)
        })
        .await;
    assert!(has_file(&second));
}

#[tokio::test]
async fn cancellation_or_failure_without_usage_keeps_the_last_reported_breakdown() {
    let (mut harness, mut streams) = harness_on("openai/gpt-test", catalog());
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(usage_event(tokens(200, 0, 0), None)).unwrap();
    let previous = harness
        .session_until(|s| s.live().context_breakdown().is_some())
        .await;
    stream
        .send(ProviderEvent::TextDelta("started".into()))
        .unwrap();
    harness.session_until(Session::is_in_flight).await;
    harness.send(harness.cancel_action());
    let cancelled = harness.session_until(|s| !s.is_in_flight()).await;
    assert_eq!(
        cancelled.live().context_breakdown(),
        previous.live().context_breakdown()
    );
    submit(&harness, "again");
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::Error(ProviderError::Parse("bad".into())))
        .unwrap();
    let failed = harness.session_until(|s| s.live().error().is_some()).await;
    assert_eq!(
        failed.live().context_breakdown(),
        previous.live().context_breakdown()
    );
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
        .session_until(|session| session.live().context_breakdown().is_some())
        .await;
    assert_eq!(
        session.live().context_breakdown().unwrap().model,
        model("openai/gpt-test")
    );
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
    assert_eq!(session.live().context_breakdown().unwrap().fill.used, 15);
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

#[tokio::test]
async fn absorbing_a_childs_usage_preserves_the_roots_breakdown() {
    let (mut harness, mut streams) = root_with_children();
    submit(&harness, "work");
    let stream = streams.recv().await.unwrap();
    stream
        .send(usage_event(tokens(100, 0, 25), Some(1)))
        .unwrap();
    let root = harness
        .session_until(|s| s.live().context_breakdown().is_some())
        .await;
    let child = child_with_usage(harness.root);
    seed(&harness.store, &child);
    harness.finish_child(child);
    let session = harness
        .session_until(|s| s.usage().tokens.input == 5100)
        .await;
    assert_eq!(
        session.live().context_breakdown(),
        root.live().context_breakdown()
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
