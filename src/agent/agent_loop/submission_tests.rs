//! Raw Composer submissions resolved by the loop in each phase.
use super::harness::{ChannelProvider, LoopHarness, RootCommands, root_channel};
use super::provider_switch_tests::{answer, submit};
use super::*;
use crate::agent::agent_loop::harness::follower::Follower;
use crate::agent::protocol::Outcome;
use crate::agent::types::Turn;
use crate::agent::types::event::Rejection;
use crate::provider::types::ProviderEvent;
use std::pin::Pin;

fn inert_provider() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

fn user_texts(session: &Session) -> Vec<String> {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .filter_map(|turn| match turn {
            Turn::User(user) => Some(user.text()),
            _ => None,
        })
        .collect()
}

fn skills_with(names: &[(&str, &str)]) -> (tempfile::TempDir, Arc<crate::skills::SkillCatalog>) {
    let root = tempfile::tempdir().unwrap();
    for (name, extra) in names {
        let path = root.path().join(".agents/skills").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Do work\n{extra}---\nFull instructions"),
        )
        .unwrap();
    }
    let catalog = crate::skills::SkillCatalog::discover(
        None,
        root.path(),
        None,
        &crate::config::ToolLimits::default(),
    );
    (root, Arc::new(catalog))
}

#[tokio::test]
async fn idle_submission_is_accepted_as_a_user_turn_with_raw_content() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "hello");
    assert_eq!(answer(id).await, Ok(Outcome::UserTurn));
    assert_eq!(user_texts(&harness.record(harness.id).await), ["hello"]);
}

#[tokio::test]
async fn streaming_submission_steers_in_submission_order() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let first = submit(&harness, "first");
    assert!(answer(first).await.is_ok());
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    harness.session_until(|s| s.turns().len() == 2).await;

    let second = submit(&harness, "second");
    assert_eq!(answer(second).await, Ok(Outcome::UserTurn));
    let texts = user_texts(&harness.record(harness.id).await);
    assert_eq!(texts.concat().matches("first").count(), 1);
    assert!(texts.join("\n").contains("second"), "{texts:?}");
}

#[tokio::test]
async fn startup_gap_submission_is_accepted() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    submit(&harness, "first");
    // The provider call has been requested but its stream has not started yet. The second
    // outcome replaces the first in the Session, so only the second is awaited.
    let second = submit(&harness, "second");
    assert_eq!(answer(second).await, Ok(Outcome::UserTurn));
    drop(streams.recv().await);
    let texts = user_texts(&harness.record(harness.id).await).join("\n");
    assert!(
        texts.contains("first") && texts.contains("second"),
        "{texts}"
    );
}

#[tokio::test]
async fn skill_submission_persists_the_request_and_loads_the_skill() {
    let (_root, skills) = skills_with(&[("review", "")]);
    let limits = crate::config::ToolLimits::default();
    let tools: Vec<Arc<dyn crate::tool::Tool>> = vec![Arc::new(crate::tool::SkillTool::new(
        skills.clone(),
        &limits,
    ))];
    let mut harness =
        LoopHarness::root_with_skills(inert_provider(), Arc::new(inert_provider()), tools, skills);
    let id = submit(&harness, "/review plain arguments");
    assert_eq!(answer(id).await, Ok(Outcome::UserTurn));
    let ready = harness.session_until(|s| s.has_ready_user_turn()).await;
    let session = ready;
    let Turn::User(user) = &*session.turns()[0] else {
        panic!("user turn")
    };
    let item = &user.items()[0];
    assert_eq!(item.text(), "/review plain arguments");
    let request = item.skill_request().expect("skill request");
    assert_eq!(request.name, "review");
    assert_eq!(request.arguments, "plain arguments");
    assert_eq!(user.tool_items()[0].name(), "skill");
}

#[tokio::test]
async fn unusable_skill_fails_without_mutation_and_the_loop_continues() {
    let (_root, skills) = skills_with(&[
        ("hidden", "user-invocable: false\n"),
        ("broken", "name: mismatch\n"),
    ]);
    let harness = LoopHarness::root_with_skills(
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
        skills,
    );
    for text in ["/hidden", "/broken"] {
        let id = submit(&harness, text);
        assert!(answer(id).await.is_err());
        harness.flush().await;
        assert!(harness.store.read(harness.id).is_err(), "{text} wrote");
    }
    let id = submit(&harness, "still alive");
    assert!(answer(id).await.is_ok());
}

#[tokio::test]
async fn unknown_slash_text_is_an_ordinary_user_turn() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "/unknown x");
    assert_eq!(answer(id).await, Ok(Outcome::UserTurn));
    assert_eq!(
        user_texts(&harness.record(harness.id).await),
        ["/unknown x"]
    );
}

#[tokio::test]
async fn the_next_submission_clears_the_last_preparation_failure_and_error() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let first = submit(&harness, "see @missing.txt");
    assert!(answer(first).await.is_ok());
    let failed = harness
        .session_until(|s| s.live().preparation_submission().is_some())
        .await;
    assert_eq!(failed.live().preparation_failures().len(), 1);

    let second = submit(&harness, "/model");
    assert!(accepted_without_outcome(second).await);
    let cleared = harness
        .session_until(|s| s.live().preparation_submission().is_none())
        .await;

    assert!(cleared.live().error().is_none());
    assert!(cleared.live().preparation_failures().is_empty());
}

#[tokio::test]
async fn oversized_submission_fails_without_mutation() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(
        &harness,
        &"é".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1),
    );
    assert_eq!(answer(id).await, Err(Rejection::TooLarge));
    harness.flush().await;
    assert!(harness.store.read(harness.id).is_err());
}

// ---- Built-ins executed by the Agent -------------------------------------

use crate::agent::protocol::Reply;
use crate::provider::types::StopReason;

/// The reply to a submission the Agent accepts without an outcome.
async fn accepted_without_outcome(sent: tokio::sync::oneshot::Receiver<Reply>) -> bool {
    let reply = tokio::time::timeout(std::time::Duration::from_secs(3), sent)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent");
    matches!(reply, Reply::Accepted { outcome: None, .. })
}

#[tokio::test]
async fn client_only_builtins_change_nothing_when_they_reach_the_agent() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    for text in [
        "/",
        "/help",
        "/model",
        "/theme",
        "/mode",
        "/agents",
        "/permissions",
    ] {
        let id = submit(&harness, text);
        assert!(accepted_without_outcome(id).await, "{text}");
        harness.flush().await;
        assert!(harness.store.read(harness.id).is_err(), "{text} wrote");
    }
}

#[tokio::test]
async fn config_opens_without_turns_or_store_writes() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "/config");
    assert_eq!(answer(id).await, Ok(Outcome::Config(Vec::new())));
    harness.flush().await;
    assert!(harness.store.read(harness.id).is_err(), "/config wrote");
}

#[tokio::test]
async fn client_only_builtin_while_streaming_does_not_interrupt_the_stream() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness.session_until(|s| s.turns().len() == 2).await;

    let id = submit(&harness, "/help");
    assert!(accepted_without_outcome(id).await);

    stream
        .send(ProviderEvent::TextDelta(" two".into()))
        .unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    harness
        .session_until(|s| matches!(s.turns().get(1).map(|turn| &**turn), Some(Turn::Assistant(t)) if t.response_text() == "one two"))
        .await;
    assert_eq!(user_texts(&harness.record(harness.id).await), ["hello"]);
}

/// The loop wired with the published Session the UI receives.
struct Forwarded {
    _dir: tempfile::TempDir,
    store: crate::session_store::SessionStore,
    root: uuid::Uuid,
    commands: RootCommands,
    /// The root Session as a Client sees it.
    view: Follower,
    flush: crate::agent::live_session::FlushHandle,
}

fn forwarded_root<P: Provider + Send + Sync + 'static>(provider: P) -> Forwarded {
    use crate::agent::live_session::StartupSessionMode;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::for_test(
        dir.path().into(),
        crate::project::Project::from_cwd(dir.path()).unwrap(),
    );
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let view = Follower::attach(runtime.feed_handle());
    let flush = runtime.flush_handle();
    let root = runtime.session().id();
    let (commands, input) = root_channel(runtime.session().id());
    tokio::spawn(async move {
        let _ = run_agent_loop(LoopConfig::new(
            input,
            provider,
            runtime,
            Arc::new(ToolRegistry::default()),
        ))
        .await;
    });
    Forwarded {
        _dir: dir,
        store,
        root,
        commands,
        view,
        flush,
    }
}

impl Forwarded {
    async fn flush(&self) {
        self.flush.flush().await.unwrap();
    }
}

/// `/clear` is answered `NewSession`, and the new Session replaces the root.
async fn assert_clear_acknowledged_under_new_root(forwarded: &mut Forwarded, old: uuid::Uuid) {
    let (reply, sent) = crate::agent::protocol::ReplySender::channel();
    forwarded
        .commands
        .send_command(Command::Request {
            request_id: uuid::Uuid::new_v4(),
            session_id: old,
            reply,
            action: Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            },
        })
        .unwrap();
    assert_eq!(
        answer(sent).await,
        Ok(Outcome::NewSession { session_id: None })
    );
    let fresh = forwarded.view.session_until(|s| s.id() != old).await;
    assert_ne!(fresh.id(), old);
    assert!(fresh.turns().is_empty());
}

#[tokio::test]
async fn clear_while_idle_starts_a_session_and_is_acknowledged_by_the_new_root() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut forwarded = forwarded_root(ChannelProvider(streams_tx));
    let hello = uuid::Uuid::new_v4();
    forwarded
        .commands
        .send(Action::SubmitComposer {
            submission_id: hello,
            text: "hello".into(),
        })
        .unwrap();
    let stream = streams.recv().await.unwrap();
    stream.send(ProviderEvent::TextDelta("hi".into())).unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    forwarded
        .view
        .session_until(|s| {
            matches!(s.turns().get(1).map(|turn| &**turn), Some(Turn::Assistant(t)) if t.status() == crate::agent::types::TurnStatus::Finalized)
        })
        .await;

    let old = forwarded.root;
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;
    forwarded.flush().await;
    assert!(forwarded.store.read(old).is_ok(), "old session persisted");
}

#[tokio::test]
async fn clear_while_streaming_interrupts_persists_and_is_acknowledged_by_the_new_root() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut forwarded = forwarded_root(ChannelProvider(streams_tx));
    forwarded
        .commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    forwarded.view.session_until(|s| s.turns().len() == 2).await;

    let old = forwarded.root;
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;
    forwarded.flush().await;
    let persisted = forwarded.store.read(old).unwrap();
    assert!(matches!(
        persisted.session.turns().get(1).map(|turn| &**turn),
        Some(Turn::Assistant(t)) if t.status() == crate::agent::types::TurnStatus::Interrupted
    ));
}

#[tokio::test]
async fn clear_during_the_startup_gap_replaces_the_session_without_an_orphaned_submitting_turn() {
    let (streams_tx, _streams) = mpsc::unbounded_channel();
    let mut forwarded = forwarded_root(ChannelProvider(streams_tx));
    let old = forwarded.root;
    let hello = uuid::Uuid::new_v4();
    forwarded
        .commands
        .send(Action::SubmitComposer {
            submission_id: hello,
            text: "hello".into(),
        })
        .unwrap();
    // The provider call has been requested but its stream has not started yet.
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;

    forwarded.flush().await;
    let persisted = forwarded.store.read(old).unwrap();
    assert!(
        !persisted
            .session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .any(|turn| matches!(
                turn,
                Turn::User(user) if user.status() == crate::agent::types::UserTurnStatus::Submitting
            )),
        "{:?}",
        persisted.session.turns()
    );
}

#[tokio::test]
async fn quit_during_the_startup_gap_persists_the_recovered_user_turn_as_ready() {
    let (streams_tx, _streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    submit(&harness, "hello");
    let id = submit(&harness, "/quit");
    assert_eq!(answer(id).await, Ok(Outcome::Exit));
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.expect("loop exits cleanly");
    let session = harness.record(harness.id).await;
    assert!(
        matches!(
            session.turns().front().map(|turn| &**turn),
            Some(Turn::User(user))
                if user.text() == "hello"
                    && user.status() == crate::agent::types::UserTurnStatus::Ready
        ),
        "{:?}",
        session.turns()
    );
}

#[tokio::test]
async fn quit_is_acknowledged_and_the_parent_shuts_the_loop_down() {
    for text in ["/quit"] {
        let mut harness =
            LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
        let id = submit(&harness, text);
        assert_eq!(answer(id).await, Ok(Outcome::Exit), "{text}");
        harness.send_command(Command::Shutdown);
        harness.run_ended().await.expect("loop exits cleanly");
    }
}

#[tokio::test]
async fn quit_while_streaming_interrupts_persists_and_ends_the_loop() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    harness.session_until(|s| s.turns().len() == 2).await;

    let id = submit(&harness, "/quit");
    assert_eq!(answer(id).await, Ok(Outcome::Exit));
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.expect("loop exits cleanly");
    assert!(matches!(
        harness.record(harness.id).await.turns().get(1).map(|turn| &**turn),
        Some(Turn::Assistant(t)) if t.status() == crate::agent::types::TurnStatus::Interrupted
    ));
}

// ---- /provider -----------------------------------------------------------

use crate::agent::protocol::ProviderStatus;
use crate::auth::CredentialStatus;
use crate::config::ProviderKind;

const FINISH_FIRST: &str = "finish or stop the current turn first";

fn provider_statuses() -> Vec<(ProviderKind, CredentialStatus)> {
    vec![
        (ProviderKind::OpenAi, CredentialStatus::Available),
        (
            ProviderKind::OpenRouter,
            CredentialStatus::Missing {
                hint: "set OPENROUTER_API_KEY".into(),
            },
        ),
    ]
}

fn provider_harness<P: Provider + Send + Sync + 'static>(
    provider: P,
    tools: Vec<Arc<dyn crate::tool::Tool>>,
) -> LoopHarness {
    LoopHarness::root_with_providers(
        provider_statuses(),
        provider,
        Arc::new(inert_provider()),
        tools,
    )
}

/// `/provider` is refused with the exact message and no picker.
async fn assert_provider_refused(harness: &mut LoopHarness) {
    let id = submit(harness, "/provider");
    let result = answer(id).await;
    assert_eq!(result.unwrap_err().to_string(), FINISH_FIRST);
}

#[tokio::test]
async fn idle_provider_command_lists_providers_with_hints_and_the_current_one() {
    let harness = provider_harness(inert_provider(), Vec::new());
    let id = submit(&harness, "/provider");
    let result = answer(id).await;
    let entries = vec![
        ProviderStatus {
            kind: ProviderKind::OpenAi,
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderStatus {
            kind: ProviderKind::OpenRouter,
            status: CredentialStatus::Missing {
                hint: "set OPENROUTER_API_KEY".into(),
            },
            current: false,
        },
    ];
    assert_eq!(result, Ok(Outcome::Providers(entries)));
    harness.flush().await;
    assert!(harness.store.read(harness.id).is_err(), "/provider wrote");
}

#[tokio::test]
async fn provider_command_without_a_provider_switch_is_unavailable() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "/provider");
    let result = answer(id).await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "provider switching is unavailable"
    );
}

#[tokio::test]
async fn provider_command_is_refused_while_streaming() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = provider_harness(ChannelProvider(streams_tx), Vec::new());
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness.session_until(|s| s.turns().len() == 2).await;
    assert_provider_refused(&mut harness).await;
}

/// A provider whose stream never starts, holding the loop in its startup gap.
struct StalledStartup(mpsc::UnboundedSender<()>);
impl Provider for StalledStartup {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let _ = self.0.send(());
        futures::future::pending().await
    }
}

#[tokio::test]
async fn provider_command_is_refused_during_startup_after_a_subagent_wake() {
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let mut harness = provider_harness(StalledStartup(started_tx), Vec::new());
    let child = super::root_subagent_tests::terminal_child(
        harness.root,
        crate::agent::types::RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    super::harness::seed(&harness.store, &child);
    harness.finish_child(child);
    // The wake started a provider call whose stream has not begun.
    started.recv().await.unwrap();
    assert_provider_refused(&mut harness).await;
}

pub(super) fn pending_approval() -> crate::tool::ApprovalRequest {
    crate::tool::ApprovalRequest {
        subject: crate::tool::ApprovalSubject::Other,
        title: "Run shell command".into(),
        details: serde_json::json!({}),
    }
}

/// One finished provider call issuing `name` with `arguments`.
pub(super) fn finished_call(name: &str, arguments: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::ToolCallStarted {
            item_id: "item".into(),
            call_id: "call".into(),
            name: name.into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "item".into(),
            arguments: arguments.into(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

#[tokio::test]
async fn provider_command_is_refused_while_an_approval_is_pending() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let shell = Arc::new(super::harness::HoldTool::new("shell").approval(pending_approval()));
    let mut harness = provider_harness(
        ChannelProvider(streams_tx),
        vec![shell as Arc<dyn crate::tool::Tool>],
    );
    submit(&harness, "run it");
    let stream = streams.recv().await.unwrap();
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        stream.send(event).unwrap();
    }
    harness
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    assert_provider_refused(&mut harness).await;
}

#[tokio::test]
async fn provider_command_is_refused_while_a_question_is_pending() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let question = Arc::new(crate::agent::tools::question::QuestionTool::new());
    let mut harness = provider_harness(
        ChannelProvider(streams_tx),
        vec![question as Arc<dyn crate::tool::Tool>],
    );
    submit(&harness, "ask me");
    let stream = streams.recv().await.unwrap();
    let arguments = serde_json::json!({"questions":[{"id":"q","question":"Choose?","options":[{"label":"Rust"}]}]});
    for event in finished_call("question", &arguments.to_string()) {
        stream.send(event).unwrap();
    }
    harness
        .session_until(|s| !s.asked_questions().is_empty())
        .await;
    assert_provider_refused(&mut harness).await;
}

#[tokio::test]
async fn provider_command_is_refused_while_tools_run() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let shell = Arc::new(super::harness::HoldTool::new("shell"));
    let mut harness = provider_harness(
        ChannelProvider(streams_tx),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    submit(&harness, "run it");
    let stream = streams.recv().await.unwrap();
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        stream.send(event).unwrap();
    }
    shell.entered.notified().await;
    assert_provider_refused(&mut harness).await;
    shell.release.notify_one();
}

#[tokio::test]
async fn provider_command_is_refused_while_file_references_resolve() {
    let read = Arc::new(super::harness::HoldTool::new("read"));
    let mut harness = provider_harness(
        inert_provider(),
        vec![read.clone() as Arc<dyn crate::tool::Tool>],
    );
    submit(&harness, "read @context.txt");
    read.entered.notified().await;
    assert_provider_refused(&mut harness).await;
    read.release.notify_one();
}

#[tokio::test]
async fn provider_command_is_accepted_while_only_background_children_run() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let (launched, mut launches) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root_with_providers(
        provider_statuses(),
        ChannelProvider(streams_tx),
        Arc::new(super::root_subagent_tests::ChildProvider(launched)),
        Vec::new(),
    );
    submit(&harness, "delegate");
    let stream = streams.recv().await.unwrap();
    for event in finished_call(
        "spawn_agent",
        r#"{"description":"inspection","prompt":"inspect"}"#,
    ) {
        stream.send(event).unwrap();
    }
    // The root continues after the spawn, answers and finishes; the child keeps running.
    let continuation = streams.recv().await.unwrap();
    continuation
        .send(ProviderEvent::TextDelta("delegated".into()))
        .unwrap();
    continuation
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    launches.recv().await.unwrap();
    harness
        .session_until(|s| {
            matches!(s.turns().last().map(|turn| &**turn),
                Some(Turn::Assistant(t)) if t.response_text() == "delegated"
                    && t.status() == crate::agent::types::TurnStatus::Finalized)
        })
        .await;
    let id = submit(&harness, "/provider");
    let result = answer(id).await;
    assert!(matches!(result, Ok(Outcome::Providers(_))), "{result:?}");
}

#[tokio::test]
async fn user_submission_clears_a_fully_completed_todo_list_but_keeps_incomplete_ones() {
    use super::harness::{LoopHarness, seed};
    use crate::agent::todo::{TodoItem, TodoStatus};
    use crate::agent::types::apply_decider;
    use crate::project::Project;
    use crate::session_store::SessionStore;

    fn seeded_harness(todos: Vec<TodoItem>) -> LoopHarness {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let mut session = Session::default();
        apply_decider(&mut session, |s| s.replace_todos(todos)).unwrap();
        let id = session.id();
        seed(&store, &session);
        LoopHarness::root_resumed(
            dir,
            store,
            id,
            inert_provider(),
            Arc::new(inert_provider()),
            Vec::new(),
        )
    }

    // Incomplete list: preserved across a user submission.
    let partial = seeded_harness(vec![
        TodoItem {
            content: "first".into(),
            status: TodoStatus::Done,
        },
        TodoItem {
            content: "second".into(),
            status: TodoStatus::Todo,
        },
    ]);
    let id = submit(&partial, "keep incomplete");
    assert!(matches!(answer(id).await, Ok(Outcome::UserTurn)));
    assert_eq!(partial.session().todos().len(), 2);

    // Fully completed list: cleared on the next user submission.
    let completed = seeded_harness(vec![
        TodoItem {
            content: "first".into(),
            status: TodoStatus::Done,
        },
        TodoItem {
            content: "second".into(),
            status: TodoStatus::Done,
        },
    ]);
    let id = submit(&completed, "next prompt");
    assert!(matches!(answer(id).await, Ok(Outcome::UserTurn)));
    assert!(completed.session().todos().is_empty());
}
