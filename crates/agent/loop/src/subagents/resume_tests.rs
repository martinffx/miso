//! A root whose Subagents a stop of Miso left on open Assignments starts them again when its loop
//! starts, and gets one result for each Assignment.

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
