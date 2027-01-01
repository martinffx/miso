//! A prompt over a root that was loaded again, by a new Daemon or after a close. Recovery sends
//! what was sent and not answered again, keeps an open reply open, and the new loop goes on, so
//! none of that fails the prompt. A held root (stopped, given up, or without its Mode) sends
//! nothing more, so the prompts it will not answer end.

use agent_client_protocol::v1::schema::StopReason;

use super::harness::{Prompted, Script, Stored};
use super::open::{Open, start_reply};
use super::prompt::subagent;
use super::recover::snapshot;
use super::stop::failed_with;
use miso_client::{Snapshot, Update};
use miso_core::protocol::AgentError;
use miso_core::tool::{GateRequest, ToolResult};
use miso_core::types::event::{SessionDraft, SessionEvent, SessionField};
use miso_core::types::{
    ApprovedPlan, Continuation, LiveChange, MAX_CUT_OFFS, RunOutcome, Session, UserMessage,
    apply_certain_decider, apply_decider,
};

/// What another Client's turn ahead of the prompt holds.
#[derive(Debug, Clone, Copy)]
enum Ahead {
    Typed,
    Plan,
    Shell,
}

/// How the root comes to be loaded again.
#[derive(Debug, Clone, Copy)]
enum Loaded {
    ByANewDaemon,
    AfterAClose,
}

/// `session` as a load leaves it: the root's own recovery steps, in the Live Session's order.
fn recovered(session: &Session) -> Session {
    let mut draft = SessionDraft::new(session.clone());
    draft.apply_certain_decider(Session::recover_cut_off_work);
    draft.apply_certain_decider(Session::recover_materializing_user_turns);
    draft.into_parts().0
}

/// `session` as a load leaves it once the user's stop, or too many cut-offs, hold it.
fn recovered_as(session: &Session, held: Held) -> Session {
    let mut draft = SessionDraft::new(session.clone());
    match held {
        Held::Stopped => draft.apply_certain_decider(Session::record_stop),
        Held::GivenUp => {
            let cut_offs = MAX_CUT_OFFS - 1;
            let set = SessionField::Continuation(Continuation::Allowed { cut_offs });
            draft.apply([SessionEvent::SessionSet(set)]).unwrap();
        }
        // The loop ends the work after the recovery, when it finds no Mode to continue it in.
        Held::NoMode => {}
    }
    let mut session = recovered(draft.session());
    if matches!(held, Held::NoMode) {
        apply_certain_decider(&mut session, Session::abandon_cut_off_work);
    }
    session
}

#[derive(Debug, Clone, Copy)]
enum Held {
    Stopped,
    GivenUp,
    NoMode,
}

/// What the new loop says when it ends the work because it has no Mode to continue it in.
fn told(held: Held) -> Vec<LiveChange> {
    match held {
        Held::NoMode => vec![LiveChange::Error(Some(AgentError::Config(
            "the work a restart cut off was ended".into(),
        )))],
        Held::Stopped | Held::GivenUp => Vec::new(),
    }
}

/// The root is loaded again as `session`, and `open` follows the new loop. `live` is what the new
/// loop has published by the time of the Snapshot.
fn load(open: &mut Open, how: Loaded, session: Session, live: Vec<LiveChange>) {
    match how {
        Loaded::ByANewDaemon => {
            open._daemon.store(vec![Stored {
                session,
                children: Vec::new(),
            }]);
            open.conn.hang_up();
            open.conn = open._daemon.seated();
            open.script = Script::new(open.conn.session());
        }
        Loaded::AfterAClose => {
            open.conn.update(Update::Closed);
            open.conn.serve_open();
            open.conn.serve_attach(Snapshot {
                session: session.clone(),
                live,
                ..snapshot(&open.script)
            });
            open.script.load(session);
        }
    }
}

/// Another Client's turn, being sent, with the editor's prompt "mine" Ready behind it.
async fn behind(open: &mut Open, ahead: Ahead) -> Prompted {
    let updates = open.script.commit(None, |draft| match ahead {
        Ahead::Typed => {
            draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("theirs")))
                .unwrap();
        }
        Ahead::Plan => {
            let message = UserMessage {
                plan: Some(ApprovedPlan {
                    path: "/plans/draft.md".into(),
                    markdown: "# Plan".into(),
                    note: None,
                }),
                ..UserMessage::new("build it")
            };
            draft
                .apply_decider(|s| s.create_pending_user_turn(message))
                .unwrap();
        }
        Ahead::Shell => {
            let (turn, _) = draft.apply_certain_decider(|s| s.begin_user_shell_call("ls"));
            let ran = ToolResult::Interrupted { output: None };
            draft
                .apply_decider(|s| s.settle_user_shell_call(turn, ran))
                .unwrap();
        }
    });
    open.conn.feed(updates);
    open.submit();
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    let turn = open.latest_turn();
    let updates = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    open.conn.feed(updates);
    prompted
}

/// The new loop takes up what is queued and answers it.
async fn answered_by_the_new_loop(open: &mut Open, mut prompted: Prompted, case: &str) {
    assert!(prompted.still_open().await, "{case}");
    open.take_up();
    open.say("done");
    open.finish();
    let answer = prompted.answer().await.map_err(|error| error.message);
    assert_eq!(answer, Ok(StopReason::EndTurn), "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_behind_a_turn_a_load_puts_back_ends_with_the_new_loops_reply() {
    for ahead in [Ahead::Typed, Ahead::Plan, Ahead::Shell] {
        for how in [Loaded::ByANewDaemon, Loaded::AfterAClose] {
            let mut open = Open::new().await;
            let prompted = behind(&mut open, ahead).await;
            let session = recovered(open.script.session());

            load(&mut open, how, session, Vec::new());

            answered_by_the_new_loop(&mut open, prompted, &format!("{ahead:?} {how:?}")).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_that_was_being_sent_when_the_root_was_loaded_again_is_sent_by_the_new_loop() {
    for how in [Loaded::ByANewDaemon, Loaded::AfterAClose] {
        let mut open = Open::new().await;
        let (prompted, request) = open.prompt("mine");
        open.accept(request);
        open.type_in(Some(request), "mine");
        open.submit();
        let session = recovered(open.script.session());

        load(&mut open, how, session, Vec::new());

        answered_by_the_new_loop(&mut open, prompted, &format!("{how:?}")).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_the_new_loop_has_already_failed_fails_the_prompt() {
    let mut open = Open::new().await;
    let prompted = behind(&mut open, Ahead::Typed).await;
    let session = recovered(open.script.session());
    let error = AgentError::Other("not signed in".into());

    load(
        &mut open,
        Loaded::AfterAClose,
        session,
        vec![LiveChange::Error(Some(error))],
    );

    failed_with(prompted.answer().await, "not signed in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_went_back_while_the_thread_lagged_fails_the_prompt_behind_it() {
    let mut open = Open::new().await;
    let prompted = behind(&mut open, Ahead::Typed).await;
    let _missed = open.script.commit(None, |draft| {
        draft
            .apply_decider(Session::revert_all_submitting_user_turns_to_ready)
            .unwrap();
    });

    open.conn.update(Update::Lagged);
    open.conn.serve_attach(snapshot(&open.script));

    failed_with(prompted.answer().await, "failed before it started");
}

/// The editor's prompt "mine", taken up: its turn is Done and nothing has answered it yet.
async fn taken_up(open: &mut Open) -> Prompted {
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.submit();
    let updates = open.script.commit(None, |draft| {
        let turns = draft.session().submitting_user_turn_ids();
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&turns))
            .unwrap();
    });
    open.conn.feed(updates);
    prompted
}

/// The first reply of a Session is in the log only once it holds a tool call or has ended, so a
/// load sends its turn again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_whose_unsaved_reply_the_daemon_lost_ends_with_the_new_loops_reply() {
    let mut open = Open::new().await;
    let prompted = taken_up(&mut open).await;
    let stored = open.script.session().clone();
    let updates = open.script.commit(None, start_reply);
    open.conn.feed(updates);
    open.say("partial");

    let session = recovered(&stored);
    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());

    answered_by_the_new_loop(&mut open, prompted, "lost reply").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_loop_that_failed_before_the_snapshot_fails_the_prompt_it_was_to_send_again() {
    let mut open = Open::new().await;
    let prompted = taken_up(&mut open).await;
    let session = recovered(open.script.session());
    let error = AgentError::Other("not signed in".into());

    load(
        &mut open,
        Loaded::AfterAClose,
        session,
        vec![LiveChange::Error(Some(error))],
    );

    failed_with(prompted.answer().await, "not signed in");
}

/// The editor's prompt "mine", whose reply has a call running.
async fn running_a_call(open: &mut Open) -> Prompted {
    let prompted = taken_up(open).await;
    let updates = open.script.commit(None, |draft| {
        start_reply(draft);
        let call = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"make"}"#)
            })
            .unwrap();
        let gate = GateRequest::new(serde_json::json!({"command": "make"}));
        draft
            .apply_decider(|s| s.prepare_provider_tool(call, gate))
            .unwrap();
        draft
            .apply_decider(|s| s.start_provider_tool_item(call))
            .unwrap();
        draft.apply_certain_decider(Session::await_tool_response);
    });
    open.conn.feed(updates);
    prompted
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_whose_turn_awaits_its_tools_stays_open_while_the_new_loop_continues_it() {
    for how in [Loaded::ByANewDaemon, Loaded::AfterAClose] {
        let mut open = Open::new().await;
        let mut prompted = running_a_call(&mut open).await;
        let session = recovered(open.script.session());

        load(&mut open, how, session, Vec::new());

        assert!(prompted.still_open().await, "{how:?}");
        // Recovery ended the call, so the new loop goes on to tell the model.
        let updates = open.script.commit(None, |draft| {
            draft.apply_certain_decider(Session::resume_assistant_continuation);
        });
        open.conn.feed(updates);
        open.say("done");
        open.finish();
        let answer = prompted.answer().await.map_err(|error| error.message);
        assert_eq!(answer, Ok(StopReason::EndTurn), "{how:?}");
    }
}

/// How a prompt ends on a held root: a stop is the user's, and the rest are failures.
fn ended_by_the_hold(
    answer: Result<StopReason, agent_client_protocol::Error>,
    held: Held,
    case: &str,
) {
    match held {
        Held::Stopped => assert_eq!(answer.unwrap(), StopReason::Cancelled, "{case}"),
        Held::GivenUp => failed_with(answer, "after 5 restarts"),
        Held::NoMode => failed_with(answer, "restart cut off was ended"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_root_ends_the_prompt_it_will_not_answer() {
    for held in [Held::Stopped, Held::GivenUp, Held::NoMode] {
        for how in [Loaded::ByANewDaemon, Loaded::AfterAClose] {
            // Its turn is being sent.
            let mut open = Open::new().await;
            let (prompted, request) = open.prompt("mine");
            open.accept(request);
            open.type_in(Some(request), "mine");
            open.submit();
            let session = recovered_as(open.script.session(), held);
            load(&mut open, how, session, told(held));
            ended_by_the_hold(prompted.answer().await, held, &format!("{held:?} {how:?}"));

            // Its reply is open.
            let mut open = Open::new().await;
            let prompted = running_a_call(&mut open).await;
            let session = recovered_as(open.script.session(), held);
            load(&mut open, how, session, told(held));
            ended_by_the_hold(prompted.answer().await, held, &format!("{held:?} {how:?}"));
        }
    }
}

/// A held root keeps a queued message until a new one, so nothing will answer it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_root_ends_the_prompt_queued_behind_another_turn() {
    for held in [Held::Stopped, Held::GivenUp, Held::NoMode] {
        let mut open = Open::new().await;
        let prompted = behind(&mut open, Ahead::Typed).await;
        let session = recovered_as(open.script.session(), held);

        load(&mut open, Loaded::AfterAClose, session, told(held));

        ended_by_the_hold(prompted.answer().await, held, &format!("{held:?}"));
    }
}

/// A Subagent of `root` that has finished.
fn finished_subagent(root: &Session) -> Session {
    let mut child = subagent(root);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all quiet".into(),
        })
    })
    .unwrap();
    child
}

/// The loop that runs on delivers a finished Subagent's result by itself once its reply ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_connection_leaves_the_prompt_open_until_the_result_is_answered() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.take_up();
    open.say("launched");
    let child = finished_subagent(open.script.session());
    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
    });
    open.conn.feed(updates);
    let session = open.script.session().clone();

    // Only the connection drops: the Daemon answers with its live root, the reply still open.
    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());
    open.finish();
    assert!(
        prompted.still_open().await,
        "the result is not answered yet"
    );

    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(Session::select_child_results);
    });
    open.conn.feed(updates);
    answer_the_result(&mut open);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// Recovery leaves a result that was being delivered Submitting, and the new loop sends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_waiting_for_a_result_a_load_sends_again_ends_with_the_reply_to_it() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.take_up();
    open.say("launched");
    // Its reply is over, and the result of a Subagent it launched is being delivered.
    open.deliver_a_child_result();
    let session = recovered(open.script.session());

    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());

    assert!(prompted.still_open().await);
    answer_the_result(&mut open);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// The loop takes up the result being delivered and answers it.
fn answer_the_result(open: &mut Open) {
    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(Session::accept_child_results);
        start_reply(draft);
    });
    open.conn.feed(updates);
    open.say("noted");
    open.finish();
}

/// A result still Pending with no reply open waits for the new loop's next call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_result_no_call_will_take_does_not_hold_the_prompt_after_a_load() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.take_up();
    open.say("launched");
    let child = finished_subagent(open.script.session());
    // The thread learns of the result and the end of the reply from the Snapshot alone.
    let _missed = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    let session = recovered(open.script.session());

    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// The editor's prompt "mine", whose reply has ended and launched a Subagent whose result is being
/// delivered.
async fn delivering_a_result(open: &mut Open) -> Prompted {
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.take_up();
    open.say("launched");
    open.deliver_a_child_result();
    prompted
}

/// `session` once the new loop's call for the result it was sending has failed.
fn delivery_failed(session: &Session) -> (Session, Vec<LiveChange>) {
    let mut session = recovered(session);
    apply_certain_decider(&mut session, Session::revert_child_results);
    let error = AgentError::Other("not signed in".into());
    (session, vec![LiveChange::Error(Some(error))])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_the_new_loop_failed_to_send_again_fails_the_prompt() {
    let mut open = Open::new().await;
    let prompted = delivering_a_result(&mut open).await;
    let (session, live) = delivery_failed(open.script.session());

    load(&mut open, Loaded::AfterAClose, session, live);

    failed_with(prompted.answer().await, "not signed in");
}

/// A held root sends a result no more, so the prompt that waits for it is not finished. The
/// user's stop says so, also beside an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_root_ends_the_prompt_waiting_for_a_result_it_will_not_send() {
    for held in [Held::Stopped, Held::GivenUp, Held::NoMode] {
        for how in [Loaded::ByANewDaemon, Loaded::AfterAClose] {
            let mut open = Open::new().await;
            let prompted = delivering_a_result(&mut open).await;
            let session = recovered_as(open.script.session(), held);

            // A loop that only abandons a result reports nothing.
            load(&mut open, how, session, Vec::new());

            ended_by_the_hold(prompted.answer().await, held, &format!("{held:?} {how:?}"));
        }
    }

    let mut open = Open::new().await;
    let prompted = delivering_a_result(&mut open).await;
    let session = recovered_as(open.script.session(), Held::Stopped);
    let error = AgentError::Other("not signed in".into());

    let live = vec![LiveChange::Error(Some(error))];
    load(&mut open, Loaded::AfterAClose, session, live);

    ended_by_the_hold(
        prompted.answer().await,
        Held::Stopped,
        "stopped, with an error",
    );
}

/// The reply to a result had begun and was not logged, so nothing shows that it ever started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_reply_to_a_result_that_nothing_answers_again_ends_the_prompt() {
    for failed_call in [true, false] {
        let mut open = Open::new().await;
        let prompted = delivering_a_result(&mut open).await;
        let updates = open.script.commit(None, |draft| {
            draft.apply_certain_decider(Session::accept_child_results);
        });
        open.conn.feed(updates);
        let stored = open.script.session().clone();
        let updates = open.script.commit(None, start_reply);
        open.conn.feed(updates);
        open.say("partial");
        if failed_call {
            let (session, live) = delivery_failed(&stored);
            load(&mut open, Loaded::AfterAClose, session, live);
            failed_with(prompted.answer().await, "not signed in");
        } else {
            // The loop reports nothing when all it abandons is a result, which then waits.
            let session = recovered_as(&stored, Held::NoMode);
            load(&mut open, Loaded::AfterAClose, session, Vec::new());
            failed_with(
                prompted.answer().await,
                "the Mode it ran in is not available",
            );
        }
    }
}

/// A result that arrives while another is being sent goes with the call after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_connection_leaves_the_prompt_open_until_a_later_result_is_answered() {
    let mut open = Open::new().await;
    let mut prompted = delivering_a_result(&mut open).await;
    let child = finished_subagent(open.script.session());
    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
    });
    open.conn.feed(updates);
    let session = open.script.session().clone();

    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());
    answer_the_result(&mut open);
    assert!(
        prompted.still_open().await,
        "one result is not answered yet"
    );

    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(Session::select_child_results);
    });
    open.conn.feed(updates);
    answer_the_result(&mut open);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// Another Client's message is held with the root, and the prompt was answered before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_root_finishes_the_answered_prompt_ahead_of_a_queued_turn() {
    let mut open = Open::new().await;
    let mut prompted = taken_up(&mut open).await;
    let updates = open.script.commit(None, start_reply);
    open.conn.feed(updates);
    open.say("done");
    open.type_in(None, "theirs");
    let turn = open.latest_turn();
    let updates = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    open.conn.feed(updates);
    open.finish();
    assert!(prompted.still_open().await);
    let session = recovered_as(open.script.session(), Held::Stopped);

    load(&mut open, Loaded::AfterAClose, session, Vec::new());

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// A result that was never sent did not go back, so it takes nothing from an answered prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_root_finishes_the_answered_prompt_beside_a_result_no_call_has_taken() {
    let mut open = Open::new().await;
    let mut prompted = taken_up(&mut open).await;
    let updates = open.script.commit(None, start_reply);
    open.conn.feed(updates);
    open.say("done");
    let child = finished_subagent(open.script.session());
    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
    });
    open.conn.feed(updates);
    open.finish();
    assert!(prompted.still_open().await);
    let session = recovered_as(open.script.session(), Held::Stopped);

    load(&mut open, Loaded::AfterAClose, session, Vec::new());

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}
