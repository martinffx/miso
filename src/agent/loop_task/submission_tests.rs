//! Raw Composer submissions resolved by the loop in each phase.
use super::harness::{ChannelProvider, LoopHarness};
use super::*;
use crate::agent::protocol::AcceptedSubmission;
use crate::agent::types::Turn;
use crate::provider::types::ProviderEvent;

fn inert_provider() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

fn submit(harness: &LoopHarness, text: &str) -> SubmissionId {
    let submission_id = uuid::Uuid::new_v4();
    harness.send(Command::SubmitComposer {
        submission_id,
        text: text.into(),
    });
    submission_id
}

/// The first answer (accept or fail) for `id`.
async fn answer(harness: &mut LoopHarness, id: SubmissionId) -> AgentEvent {
    harness
        .events_until(|event| {
            matches!(
                event,
                AgentEvent::SubmissionAccepted { submission_id, .. }
                    | AgentEvent::SubmissionFailed { submission_id, .. }
                    if *submission_id == id
            )
        })
        .await
}

fn user_texts(session: &Session) -> Vec<String> {
    session
        .turns()
        .iter()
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
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "hello");
    assert!(matches!(
        answer(&mut harness, id).await,
        AgentEvent::SubmissionAccepted {
            accepted: AcceptedSubmission::UserTurn,
            ..
        }
    ));
    assert_eq!(user_texts(&harness.record(harness.id)), ["hello"]);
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
    assert!(matches!(
        answer(&mut harness, first).await,
        AgentEvent::SubmissionAccepted { .. }
    ));
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if s.turns().len() == 2),
        )
        .await;

    let second = submit(&harness, "second");
    assert!(matches!(
        answer(&mut harness, second).await,
        AgentEvent::SubmissionAccepted {
            accepted: AcceptedSubmission::UserTurn,
            ..
        }
    ));
    let texts = user_texts(&harness.record(harness.id));
    assert_eq!(texts.concat().matches("first").count(), 1);
    assert!(texts.join("\n").contains("second"), "{texts:?}");
}

#[tokio::test]
async fn startup_gap_submission_is_accepted() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let first = submit(&harness, "first");
    // The provider call has been requested but its stream has not started yet.
    let second = submit(&harness, "second");
    assert!(matches!(
        answer(&mut harness, first).await,
        AgentEvent::SubmissionAccepted { .. }
    ));
    assert!(matches!(
        answer(&mut harness, second).await,
        AgentEvent::SubmissionAccepted {
            accepted: AcceptedSubmission::UserTurn,
            ..
        }
    ));
    drop(streams.recv().await);
    assert!(
        user_texts(&harness.record(harness.id))
            .join("\n")
            .contains("second")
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
    assert!(matches!(
        answer(&mut harness, id).await,
        AgentEvent::SubmissionAccepted {
            accepted: AcceptedSubmission::UserTurn,
            ..
        }
    ));
    let ready = harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if s.has_ready_user_turn()),
        )
        .await;
    let AgentEvent::SessionSnapshot(session) = ready else {
        unreachable!()
    };
    let Turn::User(user) = &session.turns()[0] else {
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
    let mut harness = LoopHarness::root_with_skills(
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
        skills,
    );
    for text in ["/hidden", "/broken"] {
        let id = submit(&harness, text);
        assert!(matches!(
            answer(&mut harness, id).await,
            AgentEvent::SubmissionFailed { .. }
        ));
        assert!(harness.store.read(harness.id).is_err(), "{text} wrote");
    }
    let id = submit(&harness, "still alive");
    assert!(matches!(
        answer(&mut harness, id).await,
        AgentEvent::SubmissionAccepted { .. }
    ));
}

#[tokio::test]
async fn unknown_slash_text_is_an_ordinary_user_turn() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "/unknown x");
    assert!(matches!(
        answer(&mut harness, id).await,
        AgentEvent::SubmissionAccepted {
            accepted: AcceptedSubmission::UserTurn,
            ..
        }
    ));
    assert_eq!(user_texts(&harness.record(harness.id)), ["/unknown x"]);
}

#[tokio::test]
async fn oversized_submission_fails_without_mutation() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(
        &harness,
        &"é".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1),
    );
    let AgentEvent::SubmissionFailed { error, .. } = answer(&mut harness, id).await else {
        panic!("oversized input must fail")
    };
    assert_eq!(error.to_string(), crate::input_limits::INPUT_LIMIT_ERROR);
    assert!(harness.store.read(harness.id).is_err());
}

#[tokio::test]
async fn persistence_failure_fails_the_submission_and_never_acknowledges_it() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let project_dir = harness
        .store
        .session_path(harness.id)
        .parent()
        .unwrap()
        .to_path_buf();
    let _ = std::fs::remove_dir_all(&project_dir);
    std::fs::create_dir_all(project_dir.parent().unwrap()).unwrap();
    std::fs::write(&project_dir, "block session persistence").unwrap();

    let id = submit(&harness, "hello");
    let event = answer(&mut harness, id).await;
    assert!(
        matches!(&event, AgentEvent::SubmissionFailed { error, .. }
            if error.to_string().contains("session persistence failed")),
        "{event:?}"
    );
}

// ---- Built-ins executed by the Agent -------------------------------------

use crate::agent::protocol::{Builtin, UiPicker};
use crate::provider::types::StopReason;

fn builtin_accepted(command: Builtin) -> impl Fn(&AgentEvent) -> bool {
    move |event| {
        matches!(
            event,
            AgentEvent::SubmissionAccepted { accepted: AcceptedSubmission::Builtin(got), .. }
                if *got == command
        )
    }
}

#[tokio::test]
async fn picker_builtins_open_pickers_without_turns_or_store_writes() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    for (text, picker) in [
        ("/", UiPicker::Commands),
        ("/help", UiPicker::Help),
        ("/model", UiPicker::Models),
        ("/theme", UiPicker::Themes),
        ("/mode", UiPicker::Modes),
        ("/agents", UiPicker::Agents),
    ] {
        let id = submit(&harness, text);
        let event = answer(&mut harness, id).await;
        assert!(
            builtin_accepted(Builtin::OpenPicker(picker))(&event),
            "{text}: {event:?}"
        );
        assert!(harness.store.read(harness.id).is_err(), "{text} wrote");
    }
}

#[tokio::test]
async fn picker_builtin_while_streaming_does_not_interrupt_the_stream() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if s.turns().len() == 2),
        )
        .await;

    let id = submit(&harness, "/help");
    let event = answer(&mut harness, id).await;
    assert!(builtin_accepted(Builtin::OpenPicker(UiPicker::Help))(
        &event
    ));

    stream
        .send(ProviderEvent::TextDelta(" two".into()))
        .unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(s)
                if matches!(s.turns().get(1), Some(Turn::Assistant(t)) if t.response_text() == "one two"))
        })
        .await;
    assert_eq!(user_texts(&harness.record(harness.id)), ["hello"]);
}

/// The loop wired through the production `forward_root_events`, so tests see
/// exactly the root-scoped events the UI receives.
struct Forwarded {
    _dir: tempfile::TempDir,
    store: crate::session_store::SessionStore,
    root: uuid::Uuid,
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<AgentEvent>,
}

fn forwarded_root<P: Provider + Send + Sync + 'static>(provider: P) -> Forwarded {
    use crate::agent::session_runtime::StartupSessionMode;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::new(
        dir.path().into(),
        crate::project::Project::from_cwd(dir.path()).unwrap(),
    );
    let (runtime, session) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let root = session.id();
    let (commands, input) = mpsc::unbounded_channel();
    let (root_tx, root_rx) = mpsc::channel(64);
    let (output, events) = mpsc::channel(128);
    tokio::spawn(async move {
        root_tx
            .send(AgentEvent::SessionSnapshot(session.clone()))
            .await
            .unwrap();
        let run = run_agent_loop(
            input,
            root_tx,
            provider,
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(ToolRegistry::default()),
            ToolLimits::default(),
            None,
            None,
            None,
            Arc::default(),
            crate::agent::shell_permissions::LoopRules::None,
            None,
        );
        let _ = tokio::join!(run, forward_root_events(root_rx, output));
    });
    Forwarded {
        _dir: dir,
        store,
        root,
        commands,
        events,
    }
}

/// A snapshot of the active root, whether raw (activation) or root-scoped.
fn root_snapshot(event: &AgentEvent) -> Option<&Session> {
    match event {
        AgentEvent::SessionSnapshot(session) => Some(session),
        AgentEvent::SessionEvent { event, .. } => root_snapshot(event),
        _ => None,
    }
}

impl Forwarded {
    async fn until(&mut self, mut pred: impl FnMut(&AgentEvent) -> bool) -> AgentEvent {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let event = self.events.recv().await.expect("event stream closed");
                if pred(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("expected event")
    }
}

/// `/clear` must report success only after the new Session's snapshot, and the
/// acceptance must be owned by the new root so the UI does not drop it.
async fn assert_clear_acknowledged_under_new_root(forwarded: &mut Forwarded, old: uuid::Uuid) {
    let id = uuid::Uuid::new_v4();
    forwarded
        .commands
        .send(Command::SubmitComposer {
            submission_id: id,
            text: "/clear".into(),
        })
        .unwrap();
    let AgentEvent::SessionSnapshot(fresh) = forwarded
        .until(|event| matches!(event, AgentEvent::SessionSnapshot(s) if s.id() != old))
        .await
    else {
        unreachable!()
    };
    assert!(fresh.turns().is_empty());
    let accepted = forwarded
        .until(|event| {
            matches!(event, AgentEvent::SessionEvent { event, .. }
                if matches!(**event, AgentEvent::SubmissionAccepted { submission_id, .. } if submission_id == id))
        })
        .await;
    let AgentEvent::SessionEvent {
        root_session_id,
        session_id,
        event,
    } = accepted
    else {
        unreachable!()
    };
    assert_eq!((root_session_id, session_id), (fresh.id(), fresh.id()));
    assert!(builtin_accepted(Builtin::NewSession)(&event));
}

#[tokio::test]
async fn clear_while_idle_starts_a_session_and_is_acknowledged_by_the_new_root() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut forwarded = forwarded_root(ChannelProvider(streams_tx));
    let hello = uuid::Uuid::new_v4();
    forwarded
        .commands
        .send(Command::SubmitComposer {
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
        .until(|event| {
            root_snapshot(event).is_some_and(|s| {
                matches!(s.turns().get(1), Some(Turn::Assistant(t)) if t.status() == crate::agent::types::TurnStatus::Finalized)
            })
        })
        .await;

    let old = forwarded.root;
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;
    assert!(forwarded.store.read(old).is_ok(), "old session persisted");
}

#[tokio::test]
async fn clear_while_streaming_interrupts_persists_and_is_acknowledged_by_the_new_root() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut forwarded = forwarded_root(ChannelProvider(streams_tx));
    forwarded
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let stream = streams.recv().await.unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    forwarded
        .until(|event| root_snapshot(event).is_some_and(|s| s.turns().len() == 2))
        .await;

    let old = forwarded.root;
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;
    let persisted = forwarded.store.read(old).unwrap();
    assert!(matches!(
        persisted.session.turns().get(1),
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
        .send(Command::SubmitComposer {
            submission_id: hello,
            text: "hello".into(),
        })
        .unwrap();
    // The provider call has been requested but its stream has not started yet.
    assert_clear_acknowledged_under_new_root(&mut forwarded, old).await;

    let persisted = forwarded.store.read(old).unwrap();
    assert!(
        !persisted.session.turns().iter().any(|turn| matches!(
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
    let event = answer(&mut harness, id).await;
    assert!(builtin_accepted(Builtin::Exit)(&event), "{event:?}");
    harness.send(Command::Shutdown);
    harness.finish().await.expect("loop exits cleanly");
    let session = harness.record(harness.id);
    assert!(
        matches!(
            session.turns().first(),
            Some(Turn::User(user))
                if user.text() == "hello"
                    && user.status() == crate::agent::types::UserTurnStatus::Ready
        ),
        "{:?}",
        session.turns()
    );
}

#[tokio::test]
async fn quit_and_exit_are_acknowledged_and_the_parent_shuts_the_loop_down() {
    for text in ["/quit", "/exit"] {
        let mut harness =
            LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
        let id = submit(&harness, text);
        let event = answer(&mut harness, id).await;
        assert!(builtin_accepted(Builtin::Exit)(&event), "{text}: {event:?}");
        harness.send(Command::Shutdown);
        harness.finish().await.expect("loop exits cleanly");
    }
}

#[tokio::test]
async fn quit_is_acknowledged_and_shutdown_reports_a_persistence_failure() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let hello = submit(&harness, "hello");
    answer(&mut harness, hello).await;
    let project_dir = harness
        .store
        .session_path(harness.id)
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::rename(&project_dir, project_dir.with_extension("backup")).unwrap();
    std::fs::write(&project_dir, "block session persistence").unwrap();

    let id = submit(&harness, "/quit");
    let event = answer(&mut harness, id).await;
    assert!(builtin_accepted(Builtin::Exit)(&event), "{event:?}");
    harness.send(Command::Shutdown);
    let error = harness.finish().await.expect_err("shutdown must fail");
    assert!(
        error.to_string().contains("session persistence failed"),
        "{error}"
    );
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
    harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if s.turns().len() == 2),
        )
        .await;

    let id = submit(&harness, "/quit");
    let event = answer(&mut harness, id).await;
    assert!(builtin_accepted(Builtin::Exit)(&event), "{event:?}");
    harness.send(Command::Shutdown);
    harness.finish().await.expect("loop exits cleanly");
    assert!(matches!(
        harness.record(harness.id).turns().get(1),
        Some(Turn::Assistant(t)) if t.status() == crate::agent::types::TurnStatus::Interrupted
    ));
}

// ---- /provider -----------------------------------------------------------

use crate::agent::protocol::{ProviderAvailability, ProviderEntry};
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
    match answer(harness, id).await {
        AgentEvent::SubmissionFailed { error, .. } => assert_eq!(error.to_string(), FINISH_FIRST),
        other => panic!("/provider should be refused, got {other:?}"),
    }
}

#[tokio::test]
async fn idle_provider_command_lists_providers_with_hints_and_the_current_one() {
    let mut harness = provider_harness(inert_provider(), Vec::new());
    let id = submit(&harness, "/provider");
    let event = answer(&mut harness, id).await;
    let entries = vec![
        ProviderEntry {
            provider: ProviderKind::OpenAi,
            availability: ProviderAvailability::Available,
            current: true,
        },
        ProviderEntry {
            provider: ProviderKind::OpenRouter,
            availability: ProviderAvailability::Missing {
                hint: "set OPENROUTER_API_KEY".into(),
            },
            current: false,
        },
    ];
    assert!(
        builtin_accepted(Builtin::OpenPicker(UiPicker::Providers(entries)))(&event),
        "{event:?}"
    );
    assert!(harness.store.read(harness.id).is_err(), "/provider wrote");
}

#[tokio::test]
async fn provider_command_without_a_provider_switch_is_unavailable() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = submit(&harness, "/provider");
    match answer(&mut harness, id).await {
        AgentEvent::SubmissionFailed { error, .. } => {
            assert_eq!(error.to_string(), "provider switching is unavailable");
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[tokio::test]
async fn provider_command_is_refused_while_streaming() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let mut harness = provider_harness(ChannelProvider(streams_tx), Vec::new());
    submit(&harness, "hello");
    let stream = streams.recv().await.unwrap();
    stream.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if s.turns().len() == 2),
        )
        .await;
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
    let (mut child_runtime, _) = SessionRuntime::start(
        harness.store.clone(),
        crate::agent::session_runtime::StartupSessionMode::New,
    )
    .unwrap();
    child_runtime.persist(&child).unwrap();
    harness.finish_child(child);
    // The wake started a provider call whose stream has not begun.
    started.recv().await.unwrap();
    assert_provider_refused(&mut harness).await;
}

pub(super) fn pending_approval() -> crate::tool::ApprovalRequest {
    crate::tool::ApprovalRequest {
        shell: None,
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
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if !s.awaiting_approvals().is_empty()),
        )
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
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(s) if !s.asked_questions().is_empty()),
        )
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
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(s)
                if matches!(s.turns().last(), Some(Turn::Assistant(t)) if t.response_text() == "delegated"
                    && t.status() == crate::agent::types::TurnStatus::Finalized))
        })
        .await;
    let id = submit(&harness, "/provider");
    let event = answer(&mut harness, id).await;
    assert!(
        matches!(
            event,
            AgentEvent::SubmissionAccepted {
                accepted: AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Providers(_))),
                ..
            }
        ),
        "{event:?}"
    );
}
