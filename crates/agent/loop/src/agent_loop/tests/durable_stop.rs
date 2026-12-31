//! A stop the user asked for is saved before anything is ended, so that a restart in the middle
//! of it does not continue the work.

use super::resume::{done, soon, submit};
use super::*;
use crate::agent_loop::harness::RootOptions;
use miso_core::protocol::Reply;
use miso_core::session_log::LogLine;
use miso_core::tool::Tool;
use miso_core::types::event::{SessionEvent, SessionField};
use miso_core::types::{Continuation, InterruptCause, TurnStatus};
use tokio::sync::oneshot;

type Calls = mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>;

fn provider() -> (ChannelProvider, Calls) {
    let (calls_tx, calls) = mpsc::unbounded_channel();
    (ChannelProvider(calls_tx), calls)
}

/// Answers `call` with one call of the tool `name`.
fn call_tool(call: &mpsc::UnboundedSender<ProviderEvent>, name: &str, arguments: &str) {
    // A Session takes each call id once.
    let id = uuid::Uuid::new_v4().to_string();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: id.clone(),
        call_id: id.clone(),
        name: name.into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: id,
        arguments: arguments.into(),
    })
    .unwrap();
    done(call);
}

/// A root whose turn is running the tool `write`, which holds on after it is cancelled.
async fn root_running_a_tool() -> (
    LoopHarness,
    miso_session::WriterFaults,
    Arc<HoldTool>,
    Calls,
) {
    let tool = Arc::new(HoldTool::new("write"));
    let (provider, mut calls) = provider();
    let (harness, faults) = LoopHarness::root_with_writer_faults(
        provider,
        Arc::new(inert_provider()),
        vec![tool.clone() as Arc<dyn Tool>],
    );
    submit(&harness, "go");
    call_tool(&soon(calls.recv()).await.unwrap(), "write", "{}");
    soon(tool.entered.notified()).await;
    (harness, faults, tool, calls)
}

/// The log of Session `id` as it is on disk now, without waiting for the writer.
fn stored(harness: &LoopHarness, id: uuid::Uuid) -> Session {
    harness
        .store
        .read(id)
        .or_else(|_| harness.store.read_child(harness.root, id))
        .expect("session record")
        .session
}

fn log_lines(path: std::path::PathBuf) -> Vec<LogLine> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn logs_a_stop(lines: &[LogLine]) -> bool {
    lines.iter().any(|line| {
        matches!(
            line.event,
            SessionEvent::SessionSet(SessionField::Continuation(Continuation::Stopped))
        )
    })
}

fn last_answer(session: &Session) -> (TurnStatus, Option<InterruptCause>) {
    let answer = session
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .expect("an Assistant Turn");
    (answer.status(), answer.interrupt_cause())
}

async fn accepted(reply: oneshot::Receiver<Reply>) -> (std::ops::RangeInclusive<u64>, bool) {
    match soon(reply).await.unwrap() {
        Reply::Accepted { seqs, outcome } => (seqs, outcome.is_some()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_cancel_is_saved_while_its_tool_is_still_ending() {
    let (harness, _, tool, _calls) = root_running_a_tool().await;
    let (request_id, id) = (uuid::Uuid::new_v4(), harness.root);
    let (reply, receiver) = miso_core::protocol::ReplySender::channel();

    harness.send_command(Command::Request {
        request_id,
        session_id: id,
        reply,
        action: harness.cancel_action(),
    });
    soon(tool.signalled.notified()).await;

    let copy = stored(&harness, id);
    assert_eq!(copy.continuation(), Continuation::Stopped);
    assert_eq!(last_answer(&copy).0, TurnStatus::AwaitingToolResponse);
    let mut recovered = SessionDraft::new(copy.clone());
    recovered.apply_certain_decider(Session::recover_cut_off_work);
    assert_eq!(
        last_answer(recovered.session()),
        (TurnStatus::Interrupted, Some(InterruptCause::UserStop))
    );

    tool.release.notify_one();
    // The reply names the Cancel's own lines, and the stop is not one of them.
    let (seqs, has_outcome) = accepted(receiver).await;
    assert!(!has_outcome);
    assert!(!seqs.is_empty());
    harness.flush().await;
    let lines = log_lines(harness.store.log_path(id));
    assert!(lines.iter().map(|line| line.seq).eq(1..=lines.len() as u64));
    for line in &lines {
        assert_eq!(
            seqs.contains(&line.seq),
            line.request_id == Some(request_id),
            "{line:?}"
        );
    }
}

#[tokio::test]
async fn a_message_after_a_cancel_starts_and_lifts_the_stop() {
    let (harness, _, tool, mut calls) = root_running_a_tool().await;
    harness.send(harness.cancel_action());
    submit(&harness, "again");
    soon(tool.signalled.notified()).await;
    tool.release.notify_one();

    let call = soon(calls.recv()).await.unwrap();
    call.send(ProviderEvent::TextDelta("hi".into())).unwrap();
    done(&call);
    let mut harness = harness;
    harness
        .session_until(|session| last_answer(session).0 == TurnStatus::Finalized)
        .await;
    assert_eq!(
        harness.record(harness.root).await.continuation(),
        Continuation::default()
    );
}

#[tokio::test]
async fn a_failed_write_does_not_block_the_stop() {
    let (harness, faults, tool, _calls) = root_running_a_tool().await;
    harness.flush().await;
    faults.fail_write_after(0);
    let reply = harness.request(harness.cancel_action());

    soon(tool.signalled.notified()).await;
    tool.release.notify_one();
    soon(reply).await.unwrap();
}

#[tokio::test]
async fn cancelling_an_idle_session_logs_nothing() {
    let (harness, _) = LoopHarness::root_with_writer_faults(
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let id = harness.root;
    harness.flush().await;
    let before = log_lines(harness.store.log_path(id)).len();

    let (seqs, _) = accepted(harness.request(harness.cancel_action())).await;

    assert!(seqs.is_empty());
    harness.flush().await;
    assert_eq!(log_lines(harness.store.log_path(id)).len(), before);
}

#[tokio::test]
async fn steering_and_send_now_log_no_stop() {
    let (mut harness, _, tool, mut calls) = root_running_a_tool().await;
    submit(&harness, "steer");
    harness
        .session_until(|session| session.has_ready_user_turn())
        .await;
    tool.release.notify_one();
    call_tool(&soon(calls.recv()).await.unwrap(), "write", "{}");
    soon(tool.entered.notified()).await;

    submit(&harness, "now");
    harness
        .session_until(|session| session.has_ready_user_turn())
        .await;
    harness.send(Action::SendQueued);
    soon(tool.signalled.notified()).await;
    tool.release.notify_one();
    soon(calls.recv()).await.unwrap();

    harness.flush().await;
    assert!(!logs_a_stop(&log_lines(
        harness.store.log_path(harness.root)
    )));
}

#[tokio::test]
async fn clearing_saves_the_stop_before_its_tool_ends() {
    let (mut harness, _, tool, _calls) = root_running_a_tool().await;

    harness.send_command(Command::Clear);
    soon(tool.signalled.notified()).await;
    assert_eq!(
        stored(&harness, harness.root).continuation(),
        Continuation::Stopped
    );
    tool.release.notify_one();

    let ended = harness.run_ended().await.unwrap();
    assert_eq!(
        last_answer(&ended),
        (TurnStatus::Interrupted, Some(InterruptCause::Restart))
    );
}

#[tokio::test]
async fn a_shutdown_logs_no_stop() {
    let (mut harness, _, tool, _calls) = root_running_a_tool().await;

    harness.send_command(Command::Shutdown);
    soon(tool.signalled.notified()).await;
    tool.release.notify_one();
    harness.run_ended().await.unwrap();

    assert!(!logs_a_stop(&log_lines(
        harness.store.log_path(harness.root)
    )));
}

/// An idle root whose Subagent is running the tool `write`. The root's turn has finished.
struct Delegating {
    harness: LoopHarness,
    faults: miso_session::WriterFaults,
    tool: Arc<HoldTool>,
    child: uuid::Uuid,
}

async fn idle_root_with_a_running_subagent() -> Delegating {
    let tool = Arc::new(HoldTool::new("write"));
    let (root_provider, mut root_calls) = provider();
    let (child_provider, mut child_calls) = provider();
    let (mut harness, faults) = LoopHarness::root_with_writer_faults(
        root_provider,
        Arc::new(child_provider),
        vec![tool.clone() as Arc<dyn Tool>],
    );
    submit(&harness, "delegate");
    call_tool(
        &soon(root_calls.recv()).await.unwrap(),
        "subagent",
        r#"{"action":"start","description":"inspect","prompt":"inspect"}"#,
    );
    let child = harness.child_started(1).await;
    call_tool(&soon(child_calls.recv()).await.unwrap(), "write", "{}");
    soon(tool.entered.notified()).await;
    let answer = soon(root_calls.recv()).await.unwrap();
    answer
        .send(ProviderEvent::TextDelta("waiting".into()))
        .unwrap();
    done(&answer);
    harness
        .session_until(|session| last_answer(session).0 == TurnStatus::Finalized)
        .await;
    harness.flush().await;
    Delegating {
        harness,
        faults,
        tool,
        child,
    }
}

#[tokio::test]
async fn an_idle_roots_stop_is_saved_before_its_subagent_is_cancelled() {
    let Delegating {
        harness,
        faults,
        tool,
        ..
    } = idle_root_with_a_running_subagent().await;
    let pause = faults.pause();

    harness.send(harness.cancel_action());
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(
        futures::FutureExt::now_or_never(tool.signalled.notified()).is_none(),
        "the Subagent was cancelled before the stop was saved"
    );
    drop(pause);
    soon(tool.signalled.notified()).await;

    assert_eq!(
        stored(&harness, harness.root).continuation(),
        Continuation::Stopped
    );
    tool.release.notify_one();
}

#[tokio::test]
async fn a_shutdown_logs_no_stop_in_a_subagent() {
    let Delegating {
        mut harness,
        tool,
        child,
        ..
    } = idle_root_with_a_running_subagent().await;

    harness.send_command(Command::Shutdown);
    soon(tool.signalled.notified()).await;
    tool.release.notify_one();
    harness.run_ended().await.unwrap();

    for path in [
        harness.store.log_path(harness.root),
        harness.store.child_log_path(harness.root, child),
    ] {
        assert!(!logs_a_stop(&log_lines(path)));
    }
}

#[tokio::test]
async fn cancelling_a_subagent_saves_its_stop_and_not_the_roots() {
    let Delegating {
        harness,
        tool,
        child,
        ..
    } = idle_root_with_a_running_subagent().await;
    let turn_id = stored(&harness, child).current_turn_id();

    harness.send_to(child, Action::Cancel { turn_id });
    soon(tool.signalled.notified()).await;

    assert_eq!(
        stored(&harness, child).continuation(),
        Continuation::Stopped
    );
    assert_eq!(
        stored(&harness, harness.root).continuation(),
        Continuation::default()
    );
    tool.release.notify_one();
}

#[derive(Debug, Clone, Copy)]
enum PlanExit {
    Mode,
    Dismiss,
    Reload,
}

/// A root in Plan Mode whose turn runs the tool `probe` with a plan waiting for review, and whose
/// Subagent runs the tool `write`.
struct Planning {
    harness: LoopHarness,
    probe: Arc<HoldTool>,
    write: Arc<HoldTool>,
    root_calls: Calls,
    child_calls: Calls,
    home: tempfile::TempDir,
    /// Plan review needs an attached terminal for as long as this lives.
    _terminal: Arc<()>,
}

async fn planning_root_with_a_running_subagent() -> Planning {
    let home = tempfile::tempdir().unwrap();
    let probe = Arc::new(HoldTool::new("probe"));
    let write = Arc::new(HoldTool::new("write"));
    let (root_provider, mut root_calls) = provider();
    let (child_provider, mut child_calls) = provider();
    let mut harness = LoopHarness::root_with_options(
        root_provider,
        Arc::new(child_provider),
        vec![
            probe.clone() as Arc<dyn Tool>,
            write.clone(),
            // The loop runs plan calls itself; the registry only has to offer the name.
            Arc::new(HoldTool::new("plan")),
        ],
        RootOptions {
            env: miso_core::project::ClientEnv::from_vars([("HOME", home.path())]),
            ..RootOptions::default()
        },
    );
    let terminal = Arc::new(());
    harness.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    harness.send(Action::SetMode("plan".into()));
    submit(&harness, "delegate");
    call_tool(
        &soon(root_calls.recv()).await.unwrap(),
        "subagent",
        r#"{"action":"start","description":"inspect","prompt":"inspect"}"#,
    );
    harness.child_started(1).await;
    call_tool(&soon(child_calls.recv()).await.unwrap(), "write", "{}");
    soon(write.entered.notified()).await;
    let answer = soon(root_calls.recv()).await.unwrap();
    for (name, arguments) in [
        ("probe", "{}"),
        (
            "plan",
            r#"{"action":"start","topic":"test","markdown":"plan"}"#,
        ),
        ("plan", r#"{"action":"request_approval"}"#),
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        answer
            .send(ProviderEvent::ToolCallStarted {
                item_id: id.clone(),
                call_id: id.clone(),
                name: name.into(),
            })
            .unwrap();
        answer
            .send(ProviderEvent::ToolCallArgumentsDone {
                item_id: id,
                arguments: arguments.into(),
            })
            .unwrap();
    }
    done(&answer);
    soon(probe.entered.notified()).await;
    harness
        .session_until(|session| session.plan_review().is_some())
        .await;
    Planning {
        harness,
        probe,
        write,
        root_calls,
        child_calls,
        home,
        _terminal: terminal,
    }
}

impl Planning {
    fn leave(&self, exit: PlanExit) {
        let session = self.harness.session();
        match exit {
            PlanExit::Mode => self.harness.send(Action::SetMode("code".into())),
            PlanExit::Dismiss => self.harness.send(Action::PlanDecision {
                session_id: session.id(),
                review_id: session.plan_review().unwrap().review_id,
                decision: miso_core::types::PlanDecision::Dismiss,
            }),
            // The reloaded config's saved Mode is `code`.
            PlanExit::Reload => {
                let dir = self.home.path();
                self.harness
                    .send_command(Command::Reload(Box::new(crate::RootReload {
                        config: session.live().config().unwrap().clone(),
                        prompt_modes: miso_core::prompt::PromptModeRegistry::built_in(),
                        context: Arc::new(miso_core::project::ProjectContext {
                            origin: miso_core::project::SessionOrigin::new(dir.into(), dir.into())
                                .unwrap(),
                            project: miso_core::project::Project::from_cwd(dir).unwrap(),
                            env: miso_core::project::ClientEnv::from_vars([("HOME", dir)]),
                            instructions: Default::default(),
                            skills: Default::default(),
                            agents: Default::default(),
                        }),
                        tool_limits: Default::default(),
                        shell_rules: Default::default(),
                        config_mcp_rules: Default::default(),
                        read_roots: Vec::new(),
                        sandbox: Arc::new(miso_tools::ShellSandbox::Off),
                        max_children: 4,
                        changed_providers: Vec::new(),
                    })));
            }
        }
    }
}

#[tokio::test]
async fn a_plan_exit_saves_the_stop_while_the_turn_ends_and_lifts_it_after() {
    for exit in [PlanExit::Mode, PlanExit::Dismiss, PlanExit::Reload] {
        let mut planning = planning_root_with_a_running_subagent().await;
        let root = planning.harness.root;

        planning.leave(exit);
        let signalled = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            planning.probe.signalled.notified(),
        );
        if signalled.await.is_err() {
            let session = planning.harness.session();
            panic!(
                "{exit:?}: the tool was not cancelled; error {:?}, mode {}, {:?}, turns {:#?}",
                session.live().error(),
                session.live().mode(),
                session.continuation(),
                session.turns(),
            );
        }
        assert_eq!(
            stored(&planning.harness, root).continuation(),
            Continuation::Stopped,
            "{exit:?}"
        );
        assert_eq!(
            stored(&planning.harness, root).logged_mode(),
            Some("plan"),
            "{exit:?}"
        );
        planning.probe.release.notify_one();
        planning
            .harness
            .session_until(|session| {
                !session.has_active_assistant_turn()
                    && session.continuation() == Continuation::default()
            })
            .await;
        planning.harness.flush().await;
        let lines = log_lines(planning.harness.store.log_path(root));
        let set = |wanted| {
            lines.iter().rposition(|line| {
                matches!(
                    &line.event,
                    SessionEvent::SessionSet(SessionField::Continuation(held)) if *held == wanted
                )
            })
        };
        assert!(
            set(Continuation::Stopped) < set(Continuation::default()),
            "{exit:?}"
        );
        assert!(set(Continuation::Stopped).is_some(), "{exit:?}");
        assert!(
            futures::FutureExt::now_or_never(planning.write.signalled.notified()).is_none(),
            "{exit:?}: the Subagent was cancelled"
        );

        // The Subagent finishes, its result wakes main, and a cut-off in that answer continues.
        planning.write.release.notify_one();
        let answer = soon(planning.child_calls.recv()).await.unwrap();
        answer
            .send(ProviderEvent::TextDelta("found".into()))
            .unwrap();
        done(&answer);
        let _main = soon(planning.root_calls.recv()).await.unwrap();
        planning.harness.flush().await;
        let mut recovered = SessionDraft::new(stored(&planning.harness, root));
        recovered.apply_certain_decider(Session::recover_cut_off_work);
        assert_eq!(
            recovered.session().continuation(),
            Continuation::Allowed { cut_offs: 1 },
            "{exit:?}"
        );
        assert!(
            recovered.session().has_submitting_child_results(),
            "{exit:?}"
        );
    }
}

#[tokio::test]
async fn a_result_that_arrives_as_a_cancel_ends_starts_no_call() {
    let tool = Arc::new(HoldTool::new("write"));
    let (provider, mut calls) = provider();
    let mut harness = LoopHarness::root_with_options(
        provider,
        Arc::new(inert_provider()),
        vec![tool.clone() as Arc<dyn Tool>],
        RootOptions {
            script_child_events: true,
            ..RootOptions::default()
        },
    );
    submit(&harness, "go");
    call_tool(&soon(calls.recv()).await.unwrap(), "write", "{}");
    soon(tool.entered.notified()).await;
    let child = Session::delegated_from(
        Session::default(),
        miso_core::types::DelegationMetadata::new(
            harness.root,
            "spawn-1".into(),
            "general".into(),
            None,
            miso_core::types::DelegatedAssignment {
                provenance: miso_core::types::AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "inspect".into(),
        )
        .settled(miso_core::types::RunOutcome::Completed {
            response: "found".into(),
        }),
    );

    let cancelled = harness.request(harness.cancel_action());
    soon(tool.signalled.notified()).await;
    // Queued while the Cancel drains, so main takes it in once the drain ends.
    harness.finish_child(child);
    tool.release.notify_one();
    soon(cancelled).await.unwrap();
    harness
        .session_until(|session| session.has_pending_child_results())
        .await;
    // A second reply shows the loop has been past the point where it starts calls.
    soon(harness.request(harness.cancel_action()))
        .await
        .unwrap();

    assert!(harness.session().has_pending_child_results());
    assert_eq!(harness.session().continuation(), Continuation::Stopped);
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn cancelling_a_call_held_for_a_config_save_logs_a_stop() {
    let (provider, mut calls) = provider();
    let harness =
        LoopHarness::root_with_config(provider, Arc::new(inert_provider()), Default::default());
    // All three are queued before the loop runs, and it takes a command before a save's end.
    harness.send(Action::SetSetting(miso_core::config::Setting::Theme(
        "dracula".into(),
    )));
    submit(&harness, "go");
    let cancelled = harness.request(harness.cancel_action());
    soon(cancelled).await.unwrap();

    harness.flush().await;
    assert!(logs_a_stop(&log_lines(
        harness.store.log_path(harness.root)
    )));
    assert_eq!(harness.session().pending_restorations().len(), 1);
    assert!(calls.try_recv().is_err());
}

/// A stopped or given up Session can still have a message to load: one queued before the stop,
/// which activation prepares. Leaving Plan Mode ends that load, and the earlier stop is not its
/// to lift.
#[tokio::test]
async fn a_plan_exit_does_not_lift_an_earlier_stop() {
    for held in [Continuation::Stopped, Continuation::GivenUp] {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let store = SessionStore::for_test_in(&dir);
        let mut seeding =
            miso_session::LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        seeding.change(|draft| {
            draft
                .apply_decider(|s| {
                    s.create_pending_user_turn(miso_core::types::UserMessage::new("see @notes.txt"))
                })
                .unwrap();
            draft
                .apply([SessionEvent::SessionSet(SessionField::Continuation(held))])
                .unwrap();
        });
        seeding.flush_blocking_for_test().unwrap();
        let id = seeding.session().id();
        drop(seeding);
        let read = Arc::new(HoldTool::new("read"));
        let (provider, _calls) = provider();
        let mut harness = LoopHarness::root_resumed(
            dir,
            store,
            id,
            provider,
            Arc::new(inert_provider()),
            vec![read.clone() as Arc<dyn Tool>],
        );
        soon(read.entered.notified()).await;
        assert_eq!(harness.session().continuation(), held);

        harness.send(Action::SetMode("plan".into()));
        harness.send(Action::SetMode("code".into()));
        soon(read.signalled.notified()).await;
        read.release.notify_one();
        harness
            .session_until(|session| !session.has_own_work_to_stop())
            .await;

        assert_eq!(harness.session().continuation(), held);
    }
}
