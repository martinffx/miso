//! A root whose Subagents a stop of Miso left on open Assignments starts them again when its loop
//! starts, and gets one result for each Assignment.

mod starting;

use super::*;
use miso_core::types::DelegationMetadata;
use miso_session::{LiveSession, StartupSessionMode};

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

        assert_eq!(second.harness.child_started(1).await, id, "{missing}");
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
    let log = log_of(
        &delegated.first.store,
        delegated.first.root,
        delegated.children[0],
    );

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

/// What a crash leaves of a given up root whose Subagent is parked on a `shell` approval.
async fn given_up_with_a_parked_subagent() -> (Restart, uuid::Uuid) {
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
    // A given up root is held, but its Subagents still run.
    for _ in 0..4 {
        recover_and(&restart, None);
    }
    (restart, id)
}

#[tokio::test]
async fn a_given_up_roots_subagent_goes_on_and_its_result_waits_for_a_message() {
    let (restart, id) = given_up_with_a_parked_subagent().await;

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

/// A Plan Mode root and its working Subagent, restarted once that Mode is gone for the root.
async fn mains_mode_gone() -> (Delegated, Restart) {
    let (main, calls) = provider();
    let (child, child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), Vec::new());
    enter_plan_mode(&mut first).await;
    let delegated = delegate(first, calls, child_calls, 1, |_| {}).await;
    let restart = Restart::of(&delegated.first).await;
    replace_logged_mode(&restart, r#""Mode":"review""#);
    (delegated, restart)
}

#[tokio::test]
async fn a_result_waits_when_mains_mode_is_gone() {
    let (_delegated, restart) = mains_mode_gone().await;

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

#[tokio::test]
async fn a_subagent_outlives_two_restarts_when_mains_mode_is_gone() {
    let (main, mut calls) = provider();
    let (child, mut child_calls) = provider();
    let mut first = LoopHarness::root(main, Arc::new(child), Vec::new());
    enter_plan_mode(&mut first).await;
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("subagent", START)]);
    let _child = next_call(&mut child_calls).await;
    let (_, streaming) = next_call(&mut calls).await;
    streaming
        .send(ProviderEvent::TextDelta("half".into()))
        .unwrap();
    first.child_started(1).await;
    let restart = Restart::of(&first).await;
    replace_logged_mode(&restart, r#""Mode":"review""#);

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    second
        .harness
        .session_until(|session| last_answer(session) == Some(TurnStatus::Interrupted))
        .await;
    let _child = next_call(&mut second.child_calls).await;
    let again = Restart::of(&second.harness).await;

    let mut third = run(&again, Vec::new(), RootOptions::default());
    answer(&next_call(&mut third.child_calls).await.1, "found");
    third
        .harness
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
}

#[tokio::test]
async fn a_subagent_settled_by_recovery_gives_a_main_with_no_mode_no_turn_and_no_error() {
    let (delegated, restart) = mains_mode_gone().await;
    let turns = delegated.first.session().turns().len();
    // Without a Mode the Subagent cannot go on, so loading the root settles it.
    restart.edit_child_log(delegated.children[0], r#""mode":"plan""#, r#""unread":0"#);

    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let opened = second
        .harness
        .session_until(|session| session.continuation().holds())
        .await;

    assert_eq!(results(&opened), [ResultDeliveryState::Pending]);
    // The result is the one turn added.
    assert_eq!(opened.turns().len(), turns + 1);
    assert!(opened.live().error().is_none());
    assert!(second.calls.try_recv().is_err());
}

fn log_of(store: &SessionStore, root: uuid::Uuid, child: uuid::Uuid) -> String {
    std::fs::read_to_string(store.child_log_path(root, child)).unwrap()
}

#[tokio::test]
async fn the_users_message_to_a_subagent_lifts_the_wait_for_its_results() {
    let (delegated, restart) = mains_mode_gone().await;
    let id = delegated.children[0];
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
    send_text(&delegated.first, id, "look again");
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
    let (restart, id) = given_up_with_a_parked_subagent().await;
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
async fn a_root_closes_when_its_subagent_parks_after_the_last_client_left() {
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
    let mut delegated = delegate(first, calls, child_calls, 1, |_| {}).await;
    let id = delegated.children[0];
    // The last Client leaves while the Subagent still works.
    seats.send(0).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // The Subagent then parks on an approval: nothing of the root executes.
    call_tools(&delegated._open[0], &[("shell", "{}")]);
    delegated
        .first
        .child_until(id, |child| {
            statuses(child) == [ToolItemStatus::AwaitingApproval]
        })
        .await;
    soon(delegated.first.run_ended()).await.unwrap();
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

#[tokio::test]
async fn a_crash_interrupts_an_external_assignment_once_under_native_main() {
    use miso_core::types::{AssignmentProvenance, DelegatedAssignment};
    let (main, mut calls) = provider();
    let mut first = root(main, Vec::new(), RootOptions::default());
    submit(&first, "go");
    answer(&next_call(&mut calls).await.1, "ready");
    first
        .session_until(|s| last_answer(s) == Some(TurnStatus::Finalized))
        .await;
    let mut child = SessionDraft::new(Session::delegated(
        CallSettings::on_openai(),
        DelegationMetadata::new(
            first.root,
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspector".into(),
        ),
    ));
    child
        .apply_decider(|s| {
            s.bind_acp(
                CallSettings::on_openai().model.provider(),
                "external".to_owned().try_into().unwrap(),
            )
        })
        .unwrap();
    child.apply_certain_decider(|s| s.record_mode("code"));
    let child = child.into_parts().0;
    let id = child.id();
    let mut log = LiveSession::start_child(first.store.clone(), child).unwrap();
    log.change(|d| d.start_assistant_turn()).unwrap();
    log.close().await.unwrap();
    let restart = Restart::of(&first).await;
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    let result = second.answer_result().await;
    assert_eq!(times(&result, RESULT), 1);
    assert!(matches!(
        delegation(&stored(&second.harness, id)).outcome(),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert!(second.child_calls.try_recv().is_err());
    let again = Restart::of(&second.harness).await;
    let root =
        LiveSession::start_mode(again.store.clone(), StartupSessionMode::Resume(again.id)).unwrap();
    assert_eq!(results(root.session()), [ResultDeliveryState::Accepted]);
}
