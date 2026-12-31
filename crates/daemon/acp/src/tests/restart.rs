//! A prompt over a root that was loaded again, by a new Daemon or after a close: the new loop
//! recovers what the old one left half sent and starts what is queued, so a turn that went back is
//! no failure of the prompt. A prompt it will not answer ends all the same.

use agent_client_protocol::v1::schema::StopReason;

use super::harness::{Prompted, Script, Stored};
use super::open::{Open, start_reply};
use super::prompt::subagent;
use super::recover::snapshot;
use super::stop::failed_with;
use miso_client::{Snapshot, Update};
use miso_core::protocol::AgentError;
use miso_core::tool::ToolResult;
use miso_core::types::event::SessionDraft;
use miso_core::types::{ApprovedPlan, LiveChange, RunOutcome, Session, UserMessage, apply_decider};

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

/// `session` as a load leaves it: what was half sent or half delivered goes back.
fn recovered(session: &Session) -> Session {
    let mut draft = SessionDraft::new(session.clone());
    draft.apply_certain_decider(Session::revert_child_results);
    draft.apply_certain_decider(Session::recover_submitting_user_turns);
    draft.apply_certain_decider(Session::recover_open_tool_response_turns);
    draft.into_parts().0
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

    failed_with(prompted.answer().await, "failed before it started");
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

/// The first reply of a Session is in the log only once it holds a tool call or has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_whose_unsaved_reply_the_daemon_lost_ends() {
    let mut open = Open::new().await;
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
    let stored = open.script.session().clone();
    let updates = open.script.commit(None, start_reply);
    open.conn.feed(updates);
    open.say("partial");

    load(&mut open, Loaded::ByANewDaemon, stored, Vec::new());

    failed_with(prompted.answer().await, "ended early");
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
    let mut child = subagent(open.script.session());
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all quiet".into(),
        })
    })
    .unwrap();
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
    let updates = open.script.commit(None, |draft| {
        draft.apply_certain_decider(Session::accept_child_results);
        start_reply(draft);
    });
    open.conn.feed(updates);
    open.say("noted");
    open.finish();

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// The new loop delivers a result that went back to Pending only with its next call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_waiting_for_a_result_a_load_put_back_ends() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.take_up();
    open.say("launched");
    // Its reply is over, and the result of a Subagent it launched is being delivered.
    open.deliver_a_child_result();
    let session = recovered(open.script.session());

    load(&mut open, Loaded::ByANewDaemon, session, Vec::new());

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}
