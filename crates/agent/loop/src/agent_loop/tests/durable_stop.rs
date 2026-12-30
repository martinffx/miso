//! A stop the user asked for is saved before anything is ended, so that a restart in the middle
//! of it does not continue the work.

use super::*;
use miso_core::protocol::Reply;
use miso_core::session_log::LogLine;
use miso_core::tool::Tool;
use miso_core::types::event::{SessionEvent, SessionField};
use miso_core::types::{Continuation, InterruptCause, TurnStatus};
use std::time::Duration;
use tokio::sync::oneshot;

type Calls = mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>;

async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), what)
        .await
        .expect("the event arrives")
}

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

fn done(call: &mpsc::UnboundedSender<ProviderEvent>) {
    call.send(ProviderEvent::Done {
        stop_reason: miso_core::provider::types::StopReason::EndTurn,
    })
    .unwrap();
}

fn submit(harness: &LoopHarness, text: &str) {
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    });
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
