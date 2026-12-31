//! A root whose Subagents a stop of Miso left on open Assignments starts them again when its loop
//! starts, and gets one result for each Assignment.

use super::*;
use crate::subagents::{CoordinatorConfig, LaunchContext, SubagentCoordinator};
use miso_core::definitions::AgentCatalog;
use miso_core::shell_permissions::ShellPermissions;
use miso_core::types::DelegationMetadata;
use miso_session::{LiveSession, StartupSessionMode};
use miso_tools::SharedAdmission;

const START: &str = r#"{"action":"start","description":"look","prompt":"look around"}"#;
const RESULT: &str = "Delegated result (input data)";

fn delegation(session: &Session) -> &DelegationMetadata {
    session.delegation().expect("a Subagent")
}

/// Waits for Subagent `id`'s call to be asked about, and approves it.
async fn approve_child(harness: &mut LoopHarness, id: uuid::Uuid) {
    let waiting = harness
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    harness.send_to(
        id,
        Action::ToolApproval {
            tool_item_id: items(&waiting)[0].id(),
            decision: miso_core::protocol::Decision::Approve { note: None },
        },
    );
}

/// The Subagent of the root of `harness` as its log holds it.
fn stored(harness: &LoopHarness, child: uuid::Uuid) -> Session {
    harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session
}

/// A root whose turn ended while the Subagents it started were still working.
struct Delegated {
    first: LoopHarness,
    children: Vec<uuid::Uuid>,
    /// The calls of the first run, held so that nothing answers them.
    _calls: (Calls, Calls),
    _open: Vec<mpsc::UnboundedSender<ProviderEvent>>,
}

/// Starts `count` Subagents from `first`, then ends main's turn. `answer_child` drives each
/// Subagent's first call.
async fn delegate(
    mut first: LoopHarness,
    mut calls: Calls,
    mut child_calls: Calls,
    count: usize,
    answer_child: impl Fn(&mpsc::UnboundedSender<ProviderEvent>),
) -> Delegated {
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &vec![("subagent", START); count],
    );
    let mut open = Vec::new();
    for _ in 0..count {
        let (_, call) = next_call(&mut child_calls).await;
        answer_child(&call);
        open.push(call);
    }
    answer(&next_call(&mut calls).await.1, "started");
    first
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
    let mut children = Vec::new();
    for count in 1..=count {
        children.push(first.child_started(count).await);
    }
    Delegated {
        first,
        children,
        _calls: (calls, child_calls),
        _open: open,
    }
}

async fn delegated(tools: Vec<Arc<dyn Tool>>, count: usize) -> Delegated {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools);
    delegate(first, calls, child_calls, count, |_| {}).await
}

/// A Subagent that said something and is running a `read` when Miso stops.
async fn delegated_and_reading() -> Delegated {
    let read = Arc::new(HoldTool::new("read"));
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools(&[&read]));
    let delegated = delegate(first, calls, child_calls, 1, |call| {
        call.send(ProviderEvent::TextDelta("partial".into()))
            .unwrap();
        call_tools(call, &[("read", "{}")]);
    })
    .await;
    soon(read.entered.notified()).await;
    delegated
}

/// The second run of a root: its providers and the calls they get.
struct Run {
    harness: LoopHarness,
    calls: Calls,
    child_calls: Calls,
}

fn run(restart: &Restart, tools: Vec<Arc<dyn Tool>>, options: RootOptions) -> Run {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let harness = restart.start_with_children(main, Arc::new(child), tools, options);
    Run {
        harness,
        calls,
        child_calls,
    }
}

impl Run {
    /// Answers the call main makes for a result, and returns its prompt once the turn ends.
    async fn answer_result(&mut self) -> PromptProjection {
        let (prompt, call) = next_call(&mut self.calls).await;
        answer(&call, "noted");
        self.harness
            .session_until(|session| results(session) == [ResultDeliveryState::Accepted])
            .await;
        self.harness
            .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
            .await;
        prompt
    }
}

#[tokio::test]
async fn a_root_and_a_subagent_cut_off_both_continue_and_main_gets_one_result() {
    let (main, mut calls) = provider();
    let (child, mut child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), Vec::new());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("subagent", START)]);
    let _child = next_call(&mut child_calls).await;
    let (_, streaming) = next_call(&mut calls).await;
    streaming
        .send(ProviderEvent::TextDelta("half".into()))
        .unwrap();
    let id = first.child_started(1).await;
    let restart = Restart::of(&first).await;

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let (_, main_call) = next_call(&mut second.calls).await;
    answer(&next_call(&mut second.child_calls).await.1, "found");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    answer(&main_call, "waiting");

    let prompt = second.answer_result().await;
    assert_eq!(times(&prompt, RESULT), 1);
    let child = stored(&second.harness, id);
    assert_eq!(delegation(&child).assignment_number(), 0);
    assert_eq!(
        delegation(&child).outcome(),
        Some(&RunOutcome::Completed {
            response: "found".into()
        })
    );
}

#[tokio::test]
async fn a_subagent_that_cannot_be_continued_settles_interrupted_and_wakes_an_idle_root() {
    for missing in ["definition", "Mode", "provider"] {
        let delegated = delegated_and_reading().await;
        let id = delegated.children[0];
        let restart = Restart::of(&delegated.first).await;
        let mut options = RootOptions::default();
        match missing {
            "definition" => restart.edit_child_log(id, r#""general""#, r#""gone""#),
            "Mode" => restart.edit_child_log(id, r#""mode":"code""#, r#""mode":"review""#),
            _ => options.no_child_provider = true,
        }

        let mut second = run(&restart, Vec::new(), options);
        let prompt = second.answer_result().await;

        assert_eq!(times(&prompt, RESULT), 1, "{missing}");
        assert_eq!(
            delegation(&stored(&second.harness, id)).outcome(),
            Some(&RunOutcome::Interrupted {
                incomplete_response: "partial".into()
            }),
            "{missing}"
        );
        assert!(second.child_calls.try_recv().is_err(), "{missing}");
    }
}

#[tokio::test]
async fn a_continuing_subagent_holds_an_idle_root_live() {
    let delegated = delegated(Vec::new(), 1).await;
    let restart = Restart::of(&delegated.first).await;
    let (_seats, watched) = tokio::sync::watch::channel(0);
    let options = RootOptions {
        close: Some(crate::agent_loop::RootClose::new(
            watched,
            Box::new(|| true),
        )),
        ..RootOptions::default()
    };

    let mut second = run(&restart, Vec::new(), options);
    answer(&next_call(&mut second.child_calls).await.1, "found");
    answer(&next_call(&mut second.calls).await.1, "noted");

    second.harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_plan_mode_subagent_stays_in_plan_mode_and_main_answers_it_there() {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), vec![write_tool()]);
    enter_plan_mode(&mut first).await;
    let delegated = delegate(first, calls, child_calls, 1, |_| {}).await;
    let restart = Restart::of(&delegated.first).await;

    let mut second = run(&restart, vec![write_tool()], RootOptions::default());
    let (prompt, call) = next_call(&mut second.child_calls).await;
    assert!(!offers_write(&prompt));
    answer(&call, "found");

    let prompt = second.answer_result().await;
    assert!(!offers_write(&prompt));
    assert_eq!(second.harness.session().live().mode(), "plan");
}

#[tokio::test]
async fn a_subagent_logs_its_mode_when_it_launches() {
    let delegated = delegated(Vec::new(), 1).await;
    let path = delegated
        .first
        .store
        .child_log_path(delegated.first.root, delegated.children[0]);
    let log = std::fs::read_to_string(path).unwrap();

    let created = log.lines().next().unwrap();
    assert!(created.contains(r#""mode":"code""#), "{created}");
}

/// Recovers the root of `restart` with no loop, as one more stop of Miso before anything runs.
/// `then` changes Subagent `child`'s log, or the root's when there is none.
fn recover_and(restart: &Restart, child: Option<uuid::Uuid>) {
    let root = LiveSession::start_mode(
        restart.store.clone(),
        StartupSessionMode::Resume(restart.id),
    )
    .unwrap();
    drop(root);
    if let Some(child) = child {
        let mut child =
            LiveSession::reopen_child(restart.store.clone(), restart.id, child).unwrap();
        child.change(|draft| {
            draft.apply_certain_decider(|s| {
                s.end_assignment(RunOutcome::Completed {
                    response: "found".into(),
                })
            })
        });
    }
}

#[tokio::test]
async fn a_subagent_that_gave_up_settles_interrupted_and_wakes_main() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    // Four cut-offs with nothing done in between; starting the loop counts the fifth.
    for _ in 0..4 {
        recover_and(&restart, None);
    }

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let prompt = second.answer_result().await;

    assert_eq!(times(&prompt, RESULT), 1);
    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert!(second.child_calls.try_recv().is_err());
}

#[tokio::test]
async fn a_result_only_the_subagents_log_holds_is_imported_and_answered_once() {
    let delegated = delegated(Vec::new(), 1).await;
    let restart = Restart::of(&delegated.first).await;
    recover_and(&restart, Some(delegated.children[0]));

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let prompt = second.answer_result().await;
    assert_eq!(times(&prompt, RESULT), 1);

    let restart = Restart::of(&second.harness).await;
    let mut third = run(&restart, Vec::new(), RootOptions::default());
    submit(&third.harness, "next");
    let (prompt, _) = next_call(&mut third.calls).await;
    assert_eq!(times(&prompt, "next"), 1);
    assert_eq!(times(&prompt, RESULT), 1);
    assert!(third.child_calls.try_recv().is_err());
}

#[tokio::test]
async fn a_second_stop_while_continuing_neither_loses_nor_doubles_the_result() {
    let delegated = delegated(Vec::new(), 1).await;
    let restart = Restart::of(&delegated.first).await;
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let (_, call) = next_call(&mut second.child_calls).await;
    call.send(ProviderEvent::TextDelta("half".into())).unwrap();
    let restart = Restart::of(&second.harness).await;

    let mut third = run(&restart, Vec::new(), RootOptions::default());
    answer(&next_call(&mut third.child_calls).await.1, "found");
    let prompt = third.answer_result().await;

    assert_eq!(times(&prompt, RESULT), 1);
    assert_eq!(results(&third.harness.session()).len(), 1);
}

#[tokio::test]
async fn a_subagents_parked_approval_is_asked_again_and_its_answer_reaches_it() {
    let shell = shell_tool();
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools(&[&shell]));
    let mut delegated = delegate(first, calls, child_calls, 1, |call| {
        call_tools(call, &[("shell", "{}")]);
    })
    .await;
    let id = delegated.children[0];
    delegated
        .first
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    let restart = Restart::of(&delegated.first).await;

    let shell = shell_tool();
    let mut second = run(&restart, tools(&[&shell]), RootOptions::default());
    approve_child(&mut second.harness, id).await;
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    answer(&next_call(&mut second.child_calls).await.1, "found");

    let prompt = second.answer_result().await;
    assert_eq!(times(&prompt, RESULT), 1);
}

#[tokio::test]
async fn more_continuing_subagents_than_the_limit_all_start_and_a_new_one_waits() {
    let delegated = delegated(Vec::new(), 2).await;
    let restart = Restart::of(&delegated.first).await;
    let options = RootOptions {
        max_children: Some(1),
        ..RootOptions::default()
    };

    let mut second = run(&restart, Vec::new(), options);
    let _first = next_call(&mut second.child_calls).await;
    let _second = next_call(&mut second.child_calls).await;
    submit(&second.harness, "one more");
    // The first run's calls are `subagent-0` and `subagent-1`, so this one is the third.
    call_tools(
        &next_call(&mut second.calls).await.1,
        &[("none", "{}"), ("none", "{}"), ("subagent", START)],
    );

    let (prompt, _) = next_call(&mut second.calls).await;
    assert_eq!(times(&prompt, "agents.max_concurrent"), 1);
    assert!(second.child_calls.try_recv().is_err());
}

#[tokio::test]
async fn a_cancel_reaches_a_continuing_subagent() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let _child = next_call(&mut second.child_calls).await;

    second.harness.send(second.harness.cancel_action());

    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(second.calls.try_recv().is_err());
}

#[tokio::test]
async fn a_given_up_roots_subagent_goes_on_and_its_result_waits_for_a_message() {
    let shell = shell_tool();
    let (main, mut calls) = provider();
    let (child, mut child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), tools(&[&shell]));
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("subagent", START)]);
    // Parked, so no stop counts against it.
    call_tools(&next_call(&mut child_calls).await.1, &[("shell", "{}")]);
    let id = first.child_started(1).await;
    first
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    let _streaming = next_call(&mut calls).await;
    let restart = Restart::of(&first).await;
    for _ in 0..4 {
        recover_and(&restart, None);
    }

    let shell = shell_tool();
    let mut second = run(&restart, tools(&[&shell]), RootOptions::default());
    assert_eq!(
        second.harness.session().continuation(),
        Continuation::GivenUp
    );
    approve_child(&mut second.harness, id).await;
    shell.release.notify_one();
    answer(&next_call(&mut second.child_calls).await.1, "found");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    submit(&second.harness, "next");

    let (prompt, _) = next_call(&mut second.calls).await;
    assert_eq!(times(&prompt, "next"), 1);
    assert_eq!(times(&prompt, RESULT), 1);
}

#[tokio::test]
async fn a_result_waits_when_mains_mode_is_gone() {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), Vec::new());
    enter_plan_mode(&mut first).await;
    let delegated = delegate(first, calls, child_calls, 1, |_| {}).await;
    let restart = Restart::of(&delegated.first).await;
    replace_logged_mode(&restart, r#""Mode":"review""#);

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    answer(&next_call(&mut second.child_calls).await.1, "found");
    let session = second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;

    assert!(session.live().error().is_none());
    submit(&second.harness, "next");
    let (prompt, _) = next_call(&mut second.calls).await;
    assert_eq!(times(&prompt, "next"), 1);
    assert_eq!(times(&prompt, RESULT), 1);
}

fn log_of(store: &SessionStore, root: uuid::Uuid, child: uuid::Uuid) -> String {
    std::fs::read_to_string(store.child_log_path(root, child)).unwrap()
}

#[tokio::test]
async fn the_users_message_to_a_subagent_lifts_the_wait_for_its_results() {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), Vec::new());
    enter_plan_mode(&mut first).await;
    let delegated = delegate(first, calls, child_calls, 1, |_| {}).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    replace_logged_mode(&restart, r#""Mode":"review""#);
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    answer(&next_call(&mut second.child_calls).await.1, "found");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;

    send_text(&second.harness, id, "look again");
    answer(&next_call(&mut second.child_calls).await.1, "found again");

    let (prompt, _) = next_call(&mut second.calls).await;
    assert_eq!(times(&prompt, RESULT), 2);
}

fn send_text(harness: &LoopHarness, child: uuid::Uuid, text: &str) {
    harness.send_to(
        child,
        Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: text.into(),
        },
    );
}

/// A root with a Subagent that answered and whose result main has read.
async fn idle_subagent(tools: Vec<Arc<dyn Tool>>) -> Delegated {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools);
    let mut delegated = delegate(first, calls, child_calls, 1, |call| answer(call, "first")).await;
    answer(&next_call(&mut delegated._calls.0).await.1, "noted");
    delegated
        .first
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted])
        .await;
    delegated
}

/// Waits until Subagent `child`'s log holds `text`. The writer has no event for a child's lines.
async fn child_logged(harness: &LoopHarness, child: uuid::Uuid, text: &str) {
    soon(async {
        while !log_of(&harness.store, harness.root, child).contains(text) {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_command_cut_off_in_an_idle_subagent_is_reported_to_main_and_not_to_it() {
    let shell = Arc::new(HoldTool::new("shell"));
    let delegated = idle_subagent(tools(&[&shell])).await;
    let id = delegated.children[0];
    delegated.first.send_to(
        id,
        Action::SubmitShell {
            submission_id: uuid::Uuid::new_v4(),
            command: "make".into(),
        },
    );
    soon(shell.entered.notified()).await;
    child_logged(&delegated.first, id, "!make").await;
    let restart = Restart::of(&delegated.first).await;

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let (prompt, call) = next_call(&mut second.calls).await;
    assert_eq!(times(&prompt, RESULT), 2);
    answer(&call, "noted");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted; 2])
        .await;

    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert!(second.child_calls.try_recv().is_err());
}

#[tokio::test]
async fn a_message_a_subagent_was_loading_at_a_restart_is_loaded_and_answered() {
    let read = Arc::new(HoldTool::new("read"));
    let delegated = idle_subagent(tools(&[&read])).await;
    let id = delegated.children[0];
    send_text(&delegated.first, id, "see @notes.txt");
    soon(read.entered.notified()).await;
    child_logged(&delegated.first, id, "see @notes.txt").await;
    let restart = Restart::of(&delegated.first).await;

    let read = Arc::new(HoldTool::new("read"));
    let mut second = run(&restart, tools(&[&read]), RootOptions::default());
    soon(read.entered.notified()).await;
    read.release.notify_one();
    let (prompt, call) = next_call(&mut second.child_calls).await;
    assert_eq!(times(&prompt, "see @notes.txt"), 1);
    answer(&call, "found");
    answer(&next_call(&mut second.calls).await.1, "noted");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted; 2])
        .await;

    assert_eq!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(&RunOutcome::Completed {
            response: "found".into()
        })
    );
}

const STOPPED: &str = r#""Continuation":"Stopped""#;

/// Writes Subagent `child`'s log as `first` holds it, cut after its saved stop: what a crash in
/// the middle of that stop leaves.
fn crash_after_the_stop(restart: &Restart, first: &LoopHarness, child: uuid::Uuid) {
    let log = log_of(&first.store, first.root, child);
    let stop = log
        .lines()
        .position(|line| line.contains(STOPPED))
        .unwrap_or_else(|| panic!("the Subagent logged no stop: {log}"));
    let kept: String = log
        .lines()
        .take(stop + 1)
        .flat_map(|line| [line, "\n"])
        .collect();
    std::fs::write(restart.store.child_log_path(restart.id, child), kept).unwrap();
}

#[tokio::test]
async fn a_crash_while_a_subagent_with_no_turns_stops_does_not_continue_it() {
    let mut delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    delegated.first.send_to(
        id,
        Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        },
    );
    delegated
        .first
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    crash_after_the_stop(&restart, &delegated.first, id);

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;

    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(second.child_calls.try_recv().is_err());
}

#[tokio::test]
async fn a_crash_while_a_cancel_ends_continues_neither_the_idle_root_nor_its_subagent() {
    let read = Arc::new(HoldTool::new("read"));
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools(&[&read]));
    let delegated = delegate(first, calls, child_calls, 1, |call| {
        call_tools(call, &[("read", "{}")]);
    })
    .await;
    let id = delegated.children[0];
    soon(read.entered.notified()).await;
    delegated.first.send(delegated.first.cancel_action());
    soon(read.signalled.notified()).await;
    let restart = Restart::of(&delegated.first).await;
    read.release.notify_one();

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;

    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(second.child_calls.try_recv().is_err());
    assert!(second.calls.try_recv().is_err());
}

#[tokio::test]
async fn a_subagent_messaged_after_a_cancel_continues_after_a_crash() {
    let mut delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    delegated.first.send(delegated.first.cancel_action());
    delegated
        .first
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    assert_eq!(
        delegated.first.session().continuation(),
        Continuation::Stopped
    );
    delegated.first.send_to(
        id,
        Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "look again".into(),
        },
    );
    delegated
        .first
        .session_until(|session| session.continuation() == Continuation::default())
        .await;
    let _call = next_call(&mut delegated._calls.1).await;
    let restart = Restart::of(&delegated.first).await;

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let (prompt, call) = next_call(&mut second.child_calls).await;
    assert_eq!(times(&prompt, "look again"), 1);
    answer(&call, "found");
    // Main gets the new Assignment's result, with the cancelled one it had not yet read.
    answer(&next_call(&mut second.calls).await.1, "noted");
    second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted; 2])
        .await;
}

#[tokio::test]
async fn the_users_stop_of_a_subagent_does_not_lift_the_roots() {
    let shell = shell_tool();
    let (main, mut calls) = provider();
    let (child, mut child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), tools(&[&shell]));
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("subagent", START)]);
    // Parked, so no stop of Miso counts against it.
    call_tools(&next_call(&mut child_calls).await.1, &[("shell", "{}")]);
    let id = first.child_started(1).await;
    first
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    let _streaming = next_call(&mut calls).await;
    let restart = Restart::of(&first).await;
    // A given up root is the one held root whose Subagents still run.
    for _ in 0..4 {
        recover_and(&restart, None);
    }
    let shell = shell_tool();
    let mut second = run(&restart, tools(&[&shell]), RootOptions::default());
    second
        .harness
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;

    second.harness.send_to(
        id,
        Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        },
    );
    let session = second
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;

    assert!(
        session
            .turns()
            .iter()
            .any(|turn| matches!(&**turn, Turn::DelegatedMessage(_)))
    );
    assert_eq!(session.continuation(), Continuation::GivenUp);
}

#[tokio::test]
async fn a_subagent_parked_on_an_approval_survives_an_unattended_close() {
    let shell = shell_tool();
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let (seats, held) = tokio::sync::watch::channel(1);
    let first = LoopHarness::root_with_options(
        main,
        Arc::new(child),
        tools(&[&shell]),
        RootOptions {
            close: Some(crate::agent_loop::RootClose::new(held, Box::new(|| true))),
            ..RootOptions::default()
        },
    );
    let mut delegated = delegate(first, calls, child_calls, 1, |call| {
        call_tools(call, &[("shell", "{}")]);
    })
    .await;
    let id = delegated.children[0];
    delegated
        .first
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    seats.send(0).unwrap();
    let closed = soon(delegated.first.run_ended()).await.unwrap();

    assert_eq!(results(&closed), []);
    assert!(closed.live().error().is_none());
    let child = stored(&delegated.first, id);
    assert!(!delegation(&child).is_settled());
    assert_eq!(statuses(&child), [ToolItemStatus::AwaitingApproval]);
    assert_eq!(last_answer(&child), Some(TurnStatus::AwaitingToolResponse));
    assert!(!log_of(&delegated.first.store, delegated.first.root, id).contains(STOPPED));

    let restart = Restart::of(&delegated.first).await;
    let shell = shell_tool();
    let mut second = run(&restart, tools(&[&shell]), RootOptions::default());
    approve_child(&mut second.harness, id).await;
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    answer(&next_call(&mut second.child_calls).await.1, "found");

    let prompt = second.answer_result().await;
    assert_eq!(times(&prompt, RESULT), 1);
    assert_eq!(shell.executions(), 1);
}

#[tokio::test]
async fn a_running_subagent_that_is_closed_settles_cancelled() {
    let read = Arc::new(HoldTool::new("read"));
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let first = LoopHarness::root(main, Arc::new(child), tools(&[&read]));
    let mut delegated = delegate(first, calls, child_calls, 1, |call| {
        call_tools(call, &[("read", "{}")]);
    })
    .await;
    let id = delegated.children[0];
    soon(read.entered.notified()).await;

    delegated.first.send_command(Command::Shutdown);
    soon(read.signalled.notified()).await;
    read.release.notify_one();
    soon(delegated.first.run_ended()).await.unwrap();

    assert!(matches!(
        delegation(&stored(&delegated.first, id)).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(!log_of(&delegated.first.store, delegated.first.root, id).contains(STOPPED));
}

/// A coordinator starting the Subagent of `restart` again with a provider that never resolves,
/// returned once it is waiting for that provider.
async fn starting_again(restart: &Restart) -> (SubagentCoordinator, ChildEvents) {
    let child = restart
        .store
        .children(restart.id)
        .unwrap()
        .remove(0)
        .session;
    let (resolving, mut entered) = mpsc::unbounded_channel();
    let (coordinator, events) = SubagentCoordinator::start_with(
        CoordinatorConfig {
            delegating_session_id: restart.id,
            env: miso_core::project::ClientEnv::default(),
            store: restart.store.clone(),
            catalog: Arc::new(AgentCatalog::default()),
            limits: ToolLimits::default(),
            admission: SharedAdmission::new(NonZeroUsize::MIN),
            max_concurrent: 1,
            shell_rules: ShellPermissions::prompt_always(),
            models: miso_core::model_catalog::ModelCatalog::empty(),
            auto_approval: None,
        },
        move |_| {
            resolving.send(()).unwrap();
            std::future::pending::<Result<Arc<PromptProvider>, AgentError>>()
        },
        miso_session::ChildFeeds::default(),
    );
    coordinator.handle().resume(
        child,
        Some(LaunchContext {
            settings: miso_core::types::CallSettings::on_openai(),
            mode: miso_core::prompt::PromptModeRegistry::built_in()
                .get("code")
                .unwrap()
                .clone(),
            instructions: Default::default(),
            tools: Arc::default(),
        }),
    );
    soon(entered.recv()).await.unwrap();
    (coordinator, events)
}

type ChildEvents = mpsc::UnboundedReceiver<crate::subagents::ChildEvent>;

#[tokio::test]
async fn a_subagent_still_starting_when_its_root_closes_is_continued_by_the_next_open() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    let before = log_of(&restart.store, restart.id, id);
    let (coordinator, _events) = starting_again(&restart).await;

    soon(coordinator.shutdown()).await.unwrap();

    assert_eq!(log_of(&restart.store, restart.id, id), before);
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    answer(&next_call(&mut second.child_calls).await.1, "found");
    second.answer_result().await;
}

#[tokio::test]
async fn a_subagent_stopped_while_still_starting_logs_the_stop_and_settles_cancelled() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    let (coordinator, _events) = starting_again(&restart).await;

    soon(coordinator.cancel_all()).await.unwrap();

    let log = log_of(&restart.store, restart.id, id);
    assert!(log.contains(STOPPED), "{log}");
    let child = restart.store.read_child(restart.id, id).unwrap().session;
    assert!(matches!(
        delegation(&child).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
}

#[tokio::test]
async fn a_subagent_whose_coordinator_is_gone_settles_nothing() {
    let read = Arc::new(HoldTool::new("read"));
    let (child, mut calls) = provider();
    let mut harness = LoopHarness::child("look", child, tools(&[&read]), ToolLimits::default());
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    soon(read.entered.notified()).await;

    harness.close_commands();
    soon(read.signalled.notified()).await;
    read.release.notify_one();
    soon(harness.run_ended()).await.unwrap();

    let child = stored(&harness, harness.id);
    assert!(!delegation(&child).is_settled());
    assert_eq!(statuses(&child), [ToolItemStatus::Running]);
    assert_eq!(last_answer(&child), Some(TurnStatus::AwaitingToolResponse));
}
