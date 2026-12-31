//! A root that waits only on the user closes when no Client holds it, and leaves its turn open:
//! the next one to open it is asked again.

use super::*;
use crate::agent_loop::RootClose;
use futures::FutureExt;
use miso_core::protocol::{QuestionId, QuestionResponse};
use miso_core::question::QuestionReply;
use miso_core::types::{ApprovalNote, PlanDecision, UserTurnStatus};
use tokio::sync::watch;

/// A daemon root's close over `seats` Clients. Nothing changes the count, so it stays.
fn closing_over(seats: usize, options: RootOptions) -> RootOptions {
    let (_seats, held) = watch::channel(seats);
    RootOptions {
        close: Some(RootClose::new(held, Box::new(|| true))),
        ..options
    }
}

/// Opens `restart` with no Client six times, more than the cut-offs that end work, and checks
/// that each close leaves the turn waiting as it was.
async fn close_unattended_six_times(
    restart: &Restart,
    offered: impl Fn() -> Vec<Arc<dyn Tool>>,
    options: impl Fn() -> RootOptions,
    waiting: impl Fn(&Session) -> bool,
) {
    for round in 0..6 {
        let (provider, mut calls) = provider();
        let mut unattended = restart.start_with(provider, offered(), closing_over(0, options()));
        let closed = soon(unattended.run_ended()).await.unwrap();

        assert!(waiting(&closed), "round {round}: {closed:?}");
        assert_eq!(last_answer(&closed), Some(TurnStatus::AwaitingToolResponse));
        assert_eq!(closed.continuation(), Continuation::default());
        assert!(calls.try_recv().is_err(), "round {round}");
    }
}

/// A root parked on the approval of a shell call, as a restart would find it.
async fn parked_on_an_approval() -> Restart {
    let shell = shell_tool();
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&shell]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("shell", "{}")]);
    first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    Restart::of(&first).await
}

#[tokio::test]
async fn unattended_closes_keep_an_approval_waiting() {
    let restart = parked_on_an_approval().await;
    let shell = shell_tool();

    close_unattended_six_times(
        &restart,
        || tools(&[&shell]),
        RootOptions::default,
        |session| statuses(session) == [ToolItemStatus::AwaitingApproval],
    )
    .await;

    assert!(
        shell.entered.notified().now_or_never().is_none(),
        "no close let the call past its gate"
    );
    let (provider, mut calls) = provider();
    let mut opened = restart.start(provider, tools(&[&shell]));
    let waiting = opened
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    approve(&opened, items(&waiting)[0].id());
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "held"), 1);
    answer(&call, "done");
    opened
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

fn question_tools() -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(miso_tools::QuestionTool::new())]
}

#[tokio::test]
async fn unattended_closes_keep_a_question_waiting() {
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, question_tools(), RootOptions::default());
    submit(&first, "go");
    let asked = r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Rust"}]}]}"#;
    call_tools(&next_call(&mut calls).await.1, &[("question", asked)]);
    first
        .session_until(|session| !session.asked_questions().is_empty())
        .await;
    let restart = Restart::of(&first).await;

    close_unattended_six_times(&restart, question_tools, RootOptions::default, |session| {
        session.asked_questions().len() == 1
    })
    .await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start(provider, question_tools());
    let waiting = opened
        .session_until(|session| !session.asked_questions().is_empty())
        .await;
    opened.send(Action::QuestionResponse(QuestionResponse {
        id: QuestionId {
            session_id: waiting.id(),
            tool_item_id: waiting.asked_questions()[0].0,
        },
        reply: QuestionReply::Declined {},
    }));
    let (_, call) = next_call(&mut calls).await;
    answer(&call, "done");
    opened
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

/// The loop runs plan calls itself; the registry only has to offer the name.
fn plan_tools() -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(HoldTool::new("plan"))]
}

#[tokio::test]
async fn unattended_closes_keep_a_plan_review_waiting() {
    let home = tempfile::tempdir().unwrap();
    let at_home = || RootOptions {
        env: miso_core::project::ClientEnv::from_vars([("HOME", home.path())]),
        ..RootOptions::default()
    };
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, plan_tools(), at_home());
    let terminal = Arc::new(());
    first.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    enter_plan_mode(&mut first).await;
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[
            (
                "plan",
                r#"{"action":"write","topic":"test","markdown":"plan"}"#,
            ),
            ("plan", r#"{"action":"request_approval"}"#),
        ],
    );
    first
        .session_until(|session| session.plan_review().is_some())
        .await;
    let restart = Restart::of(&first).await;

    close_unattended_six_times(&restart, plan_tools, at_home, |session| {
        session.plan_review().is_some()
    })
    .await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start_with(provider, plan_tools(), at_home());
    opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    let waiting = opened
        .session_until(|session| session.plan_review().is_some())
        .await;
    opened.send(Action::PlanDecision {
        session_id: waiting.id(),
        review_id: waiting.plan_review().unwrap().review_id,
        decision: PlanDecision::Revise(ApprovalNote::parse("shorter").unwrap()),
    });
    let (prompt, call) = next_call(&mut calls).await;
    assert!(times(&prompt, "shorter") > 0);
    answer(&call, "done");
    opened
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

/// Only an unattended close leaves a parked turn open: a `Shutdown` and a `/clear` that no
/// other Client holds off still end it.
#[tokio::test]
async fn a_command_that_ends_the_loop_ends_a_parked_turn() {
    for command in [Command::Shutdown, Command::Clear] {
        let restart = parked_on_an_approval().await;
        let (provider, _calls) = provider();
        let mut held = restart.start_with(
            provider,
            tools(&[&shell_tool()]),
            closing_over(1, RootOptions::default()),
        );
        held.session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
            .await;

        held.send_command(command);
        let ended = soon(held.run_ended()).await.unwrap();

        assert_eq!(last_answer(&ended), Some(TurnStatus::Interrupted));
        assert_eq!(statuses(&ended), [ToolItemStatus::Cancelled]);
    }
}

#[tokio::test]
async fn an_approval_and_a_queued_message_in_a_log_without_a_mode_do_not_go_on() {
    let (first_provider, mut calls) = provider();
    let mut first = root(
        first_provider,
        tools(&[&shell_tool()]),
        RootOptions::default(),
    );
    enter_plan_mode(&mut first).await;
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("shell", "{}")]);
    first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    submit(&first, "queued");
    first.session_until(Session::has_ready_user_turn).await;
    let restart = Restart::of(&first).await;
    replace_logged_mode(&restart, NO_MODE);

    let shell = shell_tool();
    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&shell]));
    let opened = second
        .session_until(|session| statuses(session) == [ToolItemStatus::Cancelled])
        .await;
    assert_eq!(opened.continuation(), Continuation::NoMode);
    assert!(calls.try_recv().is_err());

    submit(&second, "next");
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "queued"), 1);
    assert_eq!(times(&prompt, "next"), 1);
    assert_eq!(shell.executions(), 0);
}

/// A root whose response has asked for approval of a draft and not yet ended, with the call that
/// is still streaming it. `beside` are the calls it made after asking.
async fn asking_for_approval(
    home: &std::path::Path,
    terminal: &Arc<()>,
    offered: Vec<Arc<dyn Tool>>,
    beside: &[(&str, &str)],
) -> (LoopHarness, Calls, mpsc::UnboundedSender<ProviderEvent>) {
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, offered, at_home(home));
    first.send_command(Command::PlanReviews(Arc::downgrade(terminal)));
    enter_plan_mode(&mut first).await;
    submit(&first, "go");
    let (_, call) = next_call(&mut calls).await;
    let write = (
        "plan",
        r#"{"action":"write","topic":"test","markdown":"plan"}"#,
    );
    let ask = ("plan", r#"{"action":"request_approval"}"#);
    let asked = [write, ask].into_iter().chain(beside.iter().copied());
    for (index, (name, arguments)) in asked.enumerate() {
        let id = format!("cut-{index}");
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
    }
    first
        .session_until(|session| session.pending_plan_review().is_some())
        .await;
    (first, calls, call)
}

fn at_home(home: &std::path::Path) -> RootOptions {
    RootOptions {
        env: miso_core::project::ClientEnv::from_vars([("HOME", home)]),
        ..RootOptions::default()
    }
}

async fn queue(harness: &mut LoopHarness, text: &str) {
    submit(harness, text);
    harness
        .session_until(|session| {
            session
                .turns()
                .iter()
                .filter_map(|turn| turn.as_user())
                .any(|user| user.text() == text && user.status() == UserTurnStatus::Ready)
        })
        .await;
}

/// Recorded as the call's arguments complete, so it can be in the log though the response never
/// ended.
#[tokio::test]
async fn a_plan_review_cut_off_mid_response_opens_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let terminal = Arc::new(());
    let (first, _calls, _call) =
        asking_for_approval(home.path(), &terminal, plan_tools(), &[]).await;
    let restart = Restart::of(&first).await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start_with(provider, plan_tools(), at_home(home.path()));
    opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    let waiting = opened
        .session_until(|session| session.plan_review().is_some() && session.live().mode() == "plan")
        .await;

    assert_eq!(waiting.plan_review().unwrap().markdown, "plan");
    assert!(waiting.active_plan().is_some());
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn a_message_queued_before_the_response_ended_goes_first_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let terminal = Arc::new(());
    let (mut first, _calls, _call) =
        asking_for_approval(home.path(), &terminal, plan_tools(), &[]).await;
    queue(&mut first, "also cover errors").await;
    let restart = Restart::of(&first).await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start_with(provider, plan_tools(), at_home(home.path()));
    opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    let (prompt, call) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, "also cover errors"), 1);
    assert_eq!(times(&prompt, "No review was shown"), 1);
    assert!(opened.session().pending_plan_review().is_none());
    assert_eq!(opened.session().live().mode(), "plan");

    // The copied Session Store has its own drafts folder, so the draft is written again.
    call_tools(
        &call,
        &[
            (
                "plan",
                r#"{"action":"write","topic":"test","markdown":"plan"}"#,
            ),
            ("plan", r#"{"action":"request_approval"}"#),
        ],
    );
    opened
        .session_until(|session| session.plan_review().is_some())
        .await;
}

/// It was presented before the message arrived, so it stays, as without a restart.
#[tokio::test]
async fn a_review_already_open_stays_open_over_a_later_message_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let terminal = Arc::new(());
    let (mut first, _calls, call) =
        asking_for_approval(home.path(), &terminal, plan_tools(), &[]).await;
    done(&call);
    first
        .session_until(|session| session.plan_review().is_some())
        .await;
    queue(&mut first, "also cover errors").await;
    let restart = Restart::of(&first).await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start_with(provider, plan_tools(), at_home(home.path()));
    opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    let waiting = opened
        .session_until(|session| session.plan_review().is_some() && session.live().mode() == "plan")
        .await;
    assert!(calls.try_recv().is_err());

    opened.send(Action::PlanDecision {
        session_id: waiting.id(),
        review_id: waiting.plan_review().unwrap().review_id,
        decision: PlanDecision::Revise(ApprovalNote::parse("shorter").unwrap()),
    });
    let (prompt, _call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "also cover errors"), 1);
}

#[tokio::test]
async fn a_question_beside_the_cut_off_request_is_answered_before_the_queued_message_goes() {
    let home = tempfile::tempdir().unwrap();
    let terminal = Arc::new(());
    let offered = || {
        let mut offered = plan_tools();
        offered.extend(question_tools());
        offered
    };
    let question =
        r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Rust"}]}]}"#;
    let (mut first, _calls, _call) =
        asking_for_approval(home.path(), &terminal, offered(), &[("question", question)]).await;
    // Answerable only once the response ends, so wait for the call to be running.
    first
        .session_until(|session| statuses(session).contains(&ToolItemStatus::Running))
        .await;
    queue(&mut first, "also cover errors").await;
    let restart = Restart::of(&first).await;

    let (provider, mut calls) = provider();
    let mut opened = restart.start_with(provider, offered(), at_home(home.path()));
    opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    let waiting = opened
        .session_until(|session| {
            !session.asked_questions().is_empty() && session.live().mode() == "plan"
        })
        .await;
    assert!(waiting.pending_plan_review().is_none());
    assert!(calls.try_recv().is_err());

    opened.send(Action::QuestionResponse(QuestionResponse {
        id: QuestionId {
            session_id: waiting.id(),
            tool_item_id: waiting.asked_questions()[0].0,
        },
        reply: QuestionReply::Declined {},
    }));
    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "also cover errors"), 1);
    assert_eq!(times(&prompt, "No review was shown"), 1);
    answer(&call, "done");
    opened
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

/// A `!` command holds no message, so the review opens as the response would have opened it.
#[tokio::test]
async fn a_shell_command_at_the_cut_off_does_not_hold_the_review_back() {
    for settled in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let terminal = Arc::new(());
        let shell = Arc::new(HoldTool::new("shell"));
        let offered = |shell: &Arc<HoldTool>| {
            let mut offered = plan_tools();
            offered.extend(tools(&[shell]));
            offered
        };
        let (mut first, _calls, _call) =
            asking_for_approval(home.path(), &terminal, offered(&shell), &[]).await;
        first.send(Action::SubmitShell {
            submission_id: uuid::Uuid::new_v4(),
            command: "make".into(),
        });
        soon(shell.entered.notified()).await;
        if settled {
            shell.release.notify_one();
            first.session_until(Session::has_recorded_shell_call).await;
        }
        let restart = Restart::of(&first).await;

        let (provider, mut calls) = provider();
        let mut opened = restart.start_with(
            provider,
            offered(&Arc::new(HoldTool::new("shell"))),
            at_home(home.path()),
        );
        opened.send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
        opened
            .session_until(|session| {
                session.plan_review().is_some() && session.live().mode() == "plan"
            })
            .await;
        assert!(calls.try_recv().is_err(), "settled: {settled}");
        shell.release.notify_one();
    }
}
