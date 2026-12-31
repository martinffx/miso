//! Finishing a stop the user asked for, and which Sessions have work to wake.

use super::continuation::{FIFTH, FRESH, Run, child_of, child_without_mode, cut_offs, deliveries};
use super::*;

#[test]
fn a_stopped_session_finishes_the_stop_and_continues_nothing() {
    let mut run = Run::new(Session::new());
    run.answering();
    let shell = run.running("shell");
    let waiting = run.gated();
    run.set(Continuation::Stopped);
    assert!(!run.wakes());

    run.recover();

    assert_eq!(run.status(shell), ToolItemStatus::Interrupted);
    assert_eq!(run.status(waiting), ToolItemStatus::Cancelled);
    assert_eq!(
        run.last_answer().interrupt_cause(),
        Some(InterruptCause::UserStop)
    );
    assert_eq!(run.live.continuation(), Continuation::Stopped);
    assert!(!run.wakes());
    assert!(run.recover().is_empty());
}

#[test]
fn a_stopped_root_restores_unsent_messages_and_keeps_results_waiting() {
    let mut run = Run::new(Session::new());
    run.import_result();
    let sending = run.send();
    run.send_results();
    let queued = run.queue_user_turn();
    run.set(Continuation::Stopped);

    run.recover();

    assert!(run.live.user_turn(sending).is_none());
    assert!(run.live.user_turn(queued).is_none());
    let restored: Vec<TurnId> = run
        .live
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
        .collect();
    assert_eq!(restored, [sending, queued]);
    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Pending]);
    assert_eq!(run.live.continuation(), Continuation::Stopped);
    assert!(!run.wakes());
    assert!(run.recover().is_empty());
}

#[test]
fn an_ended_turn_is_left_alone_whatever_ended_it() {
    for cause in [InterruptCause::UserStop, InterruptCause::ProviderFailure] {
        let mut run = Run::new(Session::new());
        run.answering();
        run.running("shell");
        run.step(|s| Ok::<_, ()>(s.interrupt_assistant_turn(cause)));

        assert!(run.recover().is_empty(), "{cause:?}");
        assert!(!run.wakes());
    }
}

#[test]
fn an_unsettled_child_wakes_an_idle_root_unless_it_is_parked_or_stopped() {
    let mut root = Run::new(Session::new());
    root.answering();
    root.finalize();

    root.step(|s| Ok::<_, ()>(s.record_mode("code")));

    let mut child = Run::new(child_of(&root.live));
    assert!(root.live.has_work_to_wake([&child.live]));

    child.start_answer();
    child.running("shell");
    assert!(root.live.has_work_to_wake([&child.live]));

    let mut parked = Run::new(child_of(&root.live));
    parked.start_answer();
    parked.asked();
    parked.await_tools();
    assert!(!root.live.has_work_to_wake([&parked.live]));
    assert!(root.live.has_work_to_wake([&parked.live, &child.live]));

    child.set(Continuation::Stopped);
    assert!(!root.live.has_work_to_wake([&child.live]));
    // Recovery settles a given up one Interrupted, which main answers.
    child.set(Continuation::GivenUp);
    assert!(root.live.has_work_to_wake([&child.live]));

    let mut settled = child_of(&root.live);
    apply_decider(&mut settled, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "found".into(),
        })
    })
    .unwrap();
    // Main has not imported this result yet.
    assert!(root.live.has_work_to_wake([&settled]));
}

#[test]
fn a_parked_root_wakes_for_a_running_child_and_a_stopped_root_for_nothing() {
    let mut root = Run::new(Session::new());
    root.answering();
    root.asked();
    root.await_tools();
    let child = child_of(&root.live);
    assert!(!root.wakes());
    assert!(root.live.has_work_to_wake([&child]));

    root.set(Continuation::Stopped);

    assert!(!root.live.has_work_to_wake([&child]));
}

#[test]
fn a_stopped_root_with_nothing_being_sent_holds_its_queued_follow_up() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    let queued = run.queue_user_turn();
    run.set(Continuation::Stopped);

    assert!(run.recover().is_empty());

    assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
}

#[test]
fn a_stopped_subagent_returns_what_was_being_sent_to_its_earlier_status() {
    let mut run = Run::new(child_of(&Session::new()));
    run.start_answer();
    run.finalize();
    let command = run.shell_call(ToolItemStatus::Completed);
    let message = run.send();
    run.set(Continuation::Stopped);

    run.recover();

    assert_eq!(run.user_status(command), UserTurnStatus::Recorded);
    assert_eq!(run.user_status(message), UserTurnStatus::Ready);
    assert!(run.recover().is_empty());
}

#[test]
fn a_stopped_session_logs_an_empty_answer_behind_an_accepted_send() {
    let root = Session::new();
    for session in [root.clone(), child_of(&root)] {
        let mut run = Run::new(session);
        let id = run.send();
        run.accept(id);
        let queued = run.queue_user_turn();
        run.set(Continuation::Stopped);

        run.recover();

        let turns = run.live.turns();
        assert_eq!(turns.len(), 3);
        let answer = turns[1].as_assistant().unwrap();
        assert!(answer.items().is_empty());
        assert_eq!(answer.interrupt_cause(), Some(InterruptCause::UserStop));
        assert_eq!(run.user_status(id), UserTurnStatus::Done);
        assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
        assert!(run.recover().is_empty());
    }
}

#[test]
fn a_stopped_root_answers_accepted_results_with_an_empty_turn() {
    let mut run = Run::new(Session::new());
    run.import_result();
    run.send_results();
    run.accept_results();
    run.set(Continuation::Stopped);

    run.recover();

    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Accepted]);
    assert_eq!(
        run.last_answer().interrupt_cause(),
        Some(InterruptCause::UserStop)
    );
    assert!(run.recover().is_empty());
}

#[test]
fn a_settled_child_wakes_an_idle_root_until_its_result_is_imported_unless_cancelled() {
    let mut root = Run::new(Session::new());
    root.answering();
    let settled = |root: &Session, outcome: RunOutcome| {
        let mut child = child_of(root);
        apply_decider(&mut child, |s| s.settle_delegation(outcome)).unwrap();
        child
    };
    let done = settled(
        &root.live,
        RunOutcome::Completed {
            response: "found".into(),
        },
    );
    let cancelled = settled(
        &root.live,
        RunOutcome::Cancelled {
            incomplete_response: String::new(),
        },
    );
    root.step(|s| Ok::<_, ()>(s.record_mode("code")));
    // The open turn takes the result with its own continuation.
    root.asked();
    root.await_tools();
    assert!(!root.live.has_work_to_wake([&done]));
    root.step(|s| Ok::<_, ()>(s.interrupt_assistant_turn(InterruptCause::Steering)));

    assert!(root.live.has_work_to_wake([&done]));
    assert!(!root.live.has_work_to_wake([&cancelled]));

    root.step(|s| Ok::<_, ()>(s.import_child_result(&done)));
    assert!(!root.live.has_work_to_wake([&done]));
}

#[test]
fn a_stop_has_work_to_end_in_a_parked_turn_and_not_in_a_queued_message() {
    let mut run = Run::new(Session::new());
    assert!(!run.live.has_work_to_stop());
    run.answering();
    run.asked();
    run.await_tools();
    assert!(run.live.has_work_to_stop());

    let mut idle = Run::new(Session::new());
    idle.answering();
    idle.finalize();
    idle.queue_user_turn();
    assert!(!idle.live.has_work_to_stop());

    let child = child_of(&idle.live);
    idle.live.live_mut().put_child(child);
    assert!(idle.live.has_work_to_stop());
    assert!(!idle.live.has_own_work_to_stop());
}

#[test]
fn a_message_held_behind_a_command_after_a_finished_cancel_is_woken() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.running("shell");
    run.set(Continuation::Stopped);
    run.step(|s| Ok::<_, ()>(s.interrupt_assistant_turn(InterruptCause::UserStop)));

    // The command runs on, so the message waits for it.
    run.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));
    let held = run.queue_user_turn();
    run.recover();

    assert_eq!(run.user_status(held), UserTurnStatus::Ready);
    assert!(run.wakes());
}

#[test]
fn a_given_up_session_stays_given_up_and_a_new_message_lifts_it() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.running("read");
    run.await_tools();
    run.set(FIFTH);
    run.recover();

    assert!(run.recover().is_empty());
    assert_eq!(run.live.continuation(), Continuation::GivenUp);
    assert!(!run.wakes());

    run.queue_user_turn();

    assert_eq!(run.live.continuation(), FRESH);
    assert!(run.wakes());
}

#[test]
fn only_a_session_whose_work_would_continue_says_so() {
    let mut cut_off = Run::new(Session::new());
    cut_off.answering();
    let mut queued = Run::new(Session::new());
    queued.answering();
    queued.finalize();
    queued.queue_user_turn();
    let mut parked = Run::new(Session::new());
    parked.answering();
    parked.asked();
    parked.await_tools();
    for run in [&mut cut_off, &mut queued, &mut parked] {
        run.restart();
        assert!(run.live.would_continue([]));
        for held in [Continuation::Stopped, Continuation::GivenUp] {
            run.set(held);
            assert!(!run.live.would_continue([]));
        }
    }

    let mut idle = Run::new(Session::new());
    idle.answering();
    idle.finalize();
    assert!(!idle.live.would_continue([]));
}

#[test]
fn a_message_queued_before_the_first_event_is_sent_again_when_its_answer_is_cut_off() {
    let mut run = Run::new(Session::new());
    let first = run.send();
    let queued = run.queue_user_turn();
    run.accept(first);
    run.start_answer();
    run.finalize();
    run.select();
    run.accept(queued);
    run.start_answer();
    run.restart();
    assert!(run.wakes());

    run.recover();

    assert_eq!(run.user_status(queued), UserTurnStatus::Ready);
}

#[test]
fn a_command_that_ended_a_turn_is_sent_again_when_no_call_took_it() {
    for (ended, stopped) in [
        (ToolItemStatus::Completed, false),
        (ToolItemStatus::Completed, true),
        (ToolItemStatus::Failed, false),
        (ToolItemStatus::Cancelled, false),
    ] {
        let sent = !stopped && ended != ToolItemStatus::Cancelled;
        let mut run = Run::new(Session::new());
        run.answering();
        let call = run.running("shell");
        run.await_tools();
        let command = run.shell_call(ended);
        run.finish(call);
        run.step(|s| Ok::<_, ()>(s.interrupt_assistant_turn(InterruptCause::Steering)));
        if stopped {
            run.set(Continuation::Stopped);
        }
        run.restart();
        assert_eq!(run.wakes(), sent, "{ended:?}");

        run.recover();

        let status = if sent {
            UserTurnStatus::Ready
        } else {
            UserTurnStatus::Recorded
        };
        let continuation = if stopped {
            Continuation::Stopped
        } else {
            FRESH
        };
        assert_eq!(run.user_status(command), status);
        assert_eq!(run.live.continuation(), continuation);
    }
}

#[test]
fn a_command_cut_off_after_a_turn_ended_is_not_sent() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.asked();
    run.await_tools();
    run.step(|s| Ok::<_, ()>(s.interrupt_assistant_turn(InterruptCause::Steering)));
    run.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));
    run.restart();

    run.recover();

    assert!(!run.wakes());
    assert!(run.recover().is_empty());
}

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

fn interrupted() -> RunOutcome {
    RunOutcome::Interrupted {
        incomplete_response: String::new(),
    }
}

/// An idle root, and a Subagent of it that answered Assignment 0.
fn idle_root_and_answered_child() -> (Run, Run) {
    let mut root = Run::new(Session::new());
    root.answering();
    root.finalize();
    let mut child = Run::new(child_of(&root.live));
    child.answering();
    child.finalize();
    (root, child)
}

fn open_next_assignment(child: &mut Run) {
    child.step(|s| s.settle_delegation(completed("")));
    child.step(|s| s.open_assignment());
}

#[test]
fn a_subagent_with_nothing_left_to_send_settles_the_same_loaded_and_recovered() {
    for case in ["command", "no message", "provider failure", "answered"] {
        let (mut root, mut child) = idle_root_and_answered_child();
        root.step(|s| Ok::<_, ()>(s.record_mode("code")));
        let expected = match case {
            "command" => {
                open_next_assignment(&mut child);
                child.step(|s| Ok::<_, ()>(s.begin_user_shell_call("make")));
                interrupted()
            }
            "no message" => {
                open_next_assignment(&mut child);
                interrupted()
            }
            "provider failure" => {
                open_next_assignment(&mut child);
                child.answering();
                child.step(|s| {
                    Ok::<_, ()>(s.interrupt_assistant_turn(InterruptCause::ProviderFailure))
                });
                interrupted()
            }
            _ => completed(""),
        };

        child.restart();
        let loaded = child.live.recovered_outcome(&root.live);
        assert_eq!(loaded, Some(expected.clone()), "{case}");
        assert!(root.live.has_work_to_wake([&child.live]), "{case}");

        child.recover();

        assert_eq!(
            child.live.recovered_outcome(&root.live),
            Some(expected),
            "{case}"
        );
        assert!(root.live.has_work_to_wake([&child.live]), "{case}");
    }
}

#[test]
fn a_subagent_loading_a_message_stays_open_loaded_and_recovered() {
    let (root, mut child) = idle_root_and_answered_child();
    open_next_assignment(&mut child);
    let id = child.step(|s| s.create_pending_user_turn(UserMessage::new("see @notes.txt")));
    child.step(|s| s.start_user_turn_materialization(id));

    child.restart();
    assert_eq!(child.live.recovered_outcome(&root.live), None);
    child.recover();

    assert_eq!(child.live.recovered_outcome(&root.live), None);
}

#[test]
fn an_abandoned_main_leaves_its_subagents_to_continue() {
    let mut root = Run::new(Session::new());
    root.answering();
    let child = Run::new(child_of(&root.live));

    root.step(|s| Ok::<_, ()>(s.abandon_cut_off_work()));

    assert_eq!(child.live.recovered_outcome(&root.live), None);
    assert!(root.live.has_work_to_wake([&child.live]));
}

#[test]
fn abandoning_only_a_result_on_its_way_keeps_it_waiting_and_adds_no_turn() {
    let mut run = Run::new(Session::new());
    run.answering();
    run.finalize();
    run.import_result();
    run.send_results();
    let turns = run.live.turns().len();

    run.step(|s| Ok::<_, ()>(s.abandon_cut_off_work()));

    assert_eq!(deliveries(&run.live), [ResultDeliveryState::Pending]);
    assert_eq!(run.live.turns().len(), turns);
    assert_eq!(run.live.continuation(), Continuation::NoMode);
}

#[test]
fn a_subagent_cut_off_while_only_loading_a_message_counts_it() {
    let (_, mut child) = idle_root_and_answered_child();
    open_next_assignment(&mut child);
    let id = child.step(|s| s.create_pending_user_turn(UserMessage::new("see @notes.txt")));
    child.step(|s| s.start_user_turn_materialization(id));
    let turns = child.live.turns().len();

    for count in 1..=4 {
        child.recover();
        assert_eq!(child.live.continuation(), cut_offs(count));
    }
    child.recover();

    assert_eq!(child.live.continuation(), Continuation::GivenUp);
    assert_eq!(child.live.turns().len(), turns);
    assert_eq!(child.user_status(id), UserTurnStatus::Materializing);
}

#[test]
fn a_settled_result_wakes_only_a_root_that_logged_a_mode() {
    let (mut root, mut child) = idle_root_and_answered_child();
    child.step(|s| s.settle_delegation(completed("found")));
    assert!(!root.live.has_work_to_wake([&child.live]));

    root.step(|s| Ok::<_, ()>(s.record_mode("code")));

    assert!(root.live.has_work_to_wake([&child.live]));
}

#[test]
fn a_subagent_with_no_mode_wakes_a_root_that_has_one() {
    let (mut root, _) = idle_root_and_answered_child();
    root.step(|s| Ok::<_, ()>(s.record_mode("code")));
    let child = Run::new(child_without_mode(&root.live));

    assert!(root.live.has_work_to_wake([&child.live]));
}
