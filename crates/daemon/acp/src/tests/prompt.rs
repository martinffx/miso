//! `session/prompt`: it is sent as a Composer Submission, and it answers once everything has
//! settled, with every update that belongs to it sent first.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{
    ContentBlock, ImageContent, SessionId, SessionNotification, SessionUpdate, StopReason,
};
use uuid::Uuid;

use super::harness::{chunk_text, eventually};
use super::open::{Open, start_reply};
use miso_client::{RpcError, ServerError, ServerMessage, ServerResult, Update};
use miso_core::protocol::{AgentError, Reply};
use miso_core::types::{
    Approver, AssignmentProvenance, DelegatedAssignment, DelegationMetadata, LiveChange,
    RunOutcome, Session, UserMessage, apply_decider,
};
use miso_core::types::{InterruptCause, event::Rejection};

/// The text of the user messages the editor was sent.
fn echoed(updates: &[SessionNotification]) -> Vec<&str> {
    updates
        .iter()
        .filter(|update| matches!(update.update, SessionUpdate::UserMessageChunk(_)))
        .filter_map(|update| chunk_text(&update.update))
        .collect()
}

fn said(updates: &[SessionNotification]) -> String {
    updates
        .iter()
        .filter(|update| matches!(update.update, SessionUpdate::AgentMessageChunk(_)))
        .filter_map(|update| chunk_text(&update.update))
        .collect()
}

// ---- when it answers

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lines_that_come_before_the_reply_are_ours_and_the_prompt_answers_after_its_updates() {
    let mut open = Open::new().await;
    // Another Client's earlier turn is echoed; ours never is.
    open.type_in(None, "from the tui");
    open.take_up();
    open.say("ok");
    open.finish();
    let (prompted, request) = open.prompt("fix the build");

    open.type_in(Some(request), "fix the build");
    open.take_up();
    open.say("on it");
    open.finish();
    open.accept(request);

    let (updates, answer) = open.until_answered().await;
    assert_eq!(answer.unwrap(), StopReason::EndTurn);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(echoed(&updates), ["from the tui"]);
    assert_eq!(said(&updates), "okon it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lines_that_come_after_the_reply_are_ours_too() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("fix the build");

    open.accept(request);
    open.type_in(Some(request), "fix the build");
    open.take_up();
    open.say("on it");
    open.finish();

    let (updates, answer) = open.until_answered().await;
    assert_eq!(answer.unwrap(), StopReason::EndTurn);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    assert!(echoed(&updates).is_empty(), "{updates:?}");
    assert_eq!(said(&updates), "on it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_waits_while_the_turn_is_only_taken_up_and_its_reply_has_not_started() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("go");
    open.accept(request);
    open.type_in(Some(request), "go");
    // The Done line of the turn is not the end: its Assistant Turn follows as a delta.
    let ready = open.script.commit(None, |draft| {
        let turn = draft.session().turns().back().unwrap().id();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    });
    open.conn.feed(ready);
    assert!(prompted.still_open().await);

    let reply = open.script.commit(None, start_reply);
    open.conn.feed(reply);
    open.finish();

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_parked_on_an_approval_keeps_the_prompt_open() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("run pwd");
    open.accept(request);
    open.type_in(Some(request), "run pwd");
    open.take_up();
    let mut tool = None;
    let parked = open.script.commit(None, |draft| {
        let id = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
            })
            .unwrap();
        let gate = miso_core::tool::GateRequest {
            arguments: serde_json::json!({"command": "pwd"}),
            approval: Some(miso_core::tool::ApprovalRequest {
                subject: miso_core::tool::ApprovalSubject::Other,
                title: "Run shell command".into(),
                details: serde_json::json!({}),
            }),
            exclusive_resource: None,
        };
        draft
            .apply_decider(|s| s.prepare_provider_tool(id, gate))
            .unwrap();
        draft.apply_certain_decider(Session::await_tool_response);
        tool = Some(id);
    });
    open.conn.feed(parked);
    assert!(
        !open.script.session().is_executing(),
        "the Session calls a parked call idle"
    );
    assert!(prompted.still_open().await);

    let tool = tool.unwrap();
    let approved = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.approve_provider_tool(tool, Approver::Manual { note: None }))
            .unwrap();
    });
    open.conn.feed(approved);
    assert!(prompted.still_open().await, "approved, not yet done");
    let done = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.start_provider_tool_item(tool))
            .unwrap();
        draft
            .apply_decider(|s| {
                s.settle_provider_tool(
                    tool,
                    miso_core::tool::ToolResult::from_execution(Ok("/work".into()), true),
                )
            })
            .unwrap();
        draft.apply_certain_decider(Session::resume_assistant_continuation);
    });
    open.conn.feed(done);
    assert!(prompted.still_open().await, "the continuation is running");
    open.finish();

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

// ---- background Subagents

pub(super) fn subagent(root: &Session) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look around".into(),
            },
            "look around".into(),
        ),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_subagent_and_the_answer_to_its_result_hold_the_prompt() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("look around in the background");
    open.accept(request);
    open.type_in(Some(request), "look around in the background");
    open.take_up();
    open.say("launched");
    let child = subagent(open.script.session());
    open.conn.update(Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        },
    });
    open.finish();
    assert!(prompted.still_open().await, "the Subagent is unfinished");

    // The Subagent ends: its result is imported in the line before the root says so.
    let mut settled = child.clone();
    apply_decider(&mut settled, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all quiet".into(),
        })
    })
    .unwrap();
    let ended = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&settled));
        draft.emit(LiveChange::ChildEnded {
            session_id: settled.id(),
            context_breakdown: None,
            outcome: settled.delegation().unwrap().outcome().unwrap().clone(),
        });
    });
    open.conn.feed(ended);
    assert!(prompted.still_open().await, "its result is not answered");

    let submitting = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.select_child_results());
    });
    open.conn.feed(submitting);
    assert!(prompted.still_open().await, "the result is being sent");

    // The first event accepts the result and starts the reply, as the turn above did.
    let accepted = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.accept_child_results());
        start_reply(draft);
    });
    open.conn.feed(accepted);
    assert!(prompted.still_open().await, "the answer is streaming");
    open.say("all quiet");
    open.finish();

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

// ---- a second prompt

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_sent_while_one_runs_is_queued_and_both_are_answered() {
    let mut open = Open::new().await;
    let (first, one) = open.prompt("start the tests");
    open.accept(one);
    open.type_in(Some(one), "start the tests");
    open.take_up();
    open.say("running");
    let (second, two) = open.prompt("and then lint");
    open.accept(two);

    // The Agent queues it as steering: a turn of its own after the interrupted one.
    let queued = open.script.commit(Some(two), |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("and then lint")))
            .unwrap();
    });
    open.conn.feed(queued);
    let interrupted = open.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::Steering));
    });
    open.conn.feed(interrupted);
    open.take_up();
    open.say("linting");
    open.finish();

    let (updates, _) = open.until_answered().await;
    assert_eq!(first.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
    assert!(echoed(&updates).is_empty(), "{updates:?}");
}

// ---- how it fails

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_reply_is_an_error_with_its_message() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("go");

    open.conn.reply(
        request,
        Reply::Rejected {
            reason: Rejection::Blank,
        },
    );

    let error = prompted.answer().await.unwrap_err();
    assert_eq!(error.message, "Message is empty");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_reply_is_an_error_with_its_message() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("go");

    open.conn.reply(
        request,
        Reply::Failed {
            message: "the log is full".into(),
        },
    );

    let error = prompted.answer().await.unwrap_err();
    assert_eq!(error.message, "the log is full");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_the_daemon_refuses_is_an_error() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("go");

    open.conn
        .refuse(request, RpcError::Server(ServerError::NotLive));

    let error = prompted.answer().await.unwrap_err();
    assert!(error.message.contains("not live"), "{}", error.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_this_build_cannot_parse_fails_the_prompt_it_answers() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("go");
    let reply = Reply::Failed {
        message: "the log is full".into(),
    };
    let line =
        serde_json::to_string(&ServerMessage::ok(request, ServerResult::Reply(reply))).unwrap();
    let unknown = line.replace("Failed", "Vanished");
    assert_ne!(line, unknown, "the variant tag was changed");

    open.conn.send_line(&unknown);

    let error = prompted.answer().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_error_fails_the_prompt_it_stopped_and_one_from_before_it_does_not() {
    let mut open = Open::new().await;
    open.conn.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Error(Some(AgentError::Other("old trouble".into()))),
    });
    // Seen by the thread before the prompt: another Client's turn follows it.
    open.type_in(None, "from the tui");
    open.take_up();
    open.say("ok");
    open.finish();
    open.editor.updates(2).await;
    let (prompted, request) = open.prompt("go");
    open.accept(request);
    open.type_in(Some(request), "go");
    open.take_up();
    open.say("fine");
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);

    let (failing, request) = open.prompt("again");
    open.accept(request);
    open.type_in(Some(request), "again");
    open.take_up();
    open.say("partial");
    open.interrupt(None);
    open.conn.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Error(Some(AgentError::Other("provider down".into()))),
    });

    let error = failing.answer().await.unwrap_err();
    assert_eq!(error.message, "provider down");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_thread_fails_its_running_prompt_and_later_ones_at_once() {
    let mut open = Open::new().await;
    let (running, _) = open.prompt("go");

    // An older Daemon cannot open a Session without turns again.
    open._daemon.older();
    open.conn.hang_up();

    let error = running.answer().await.unwrap_err();
    assert!(error.message.contains("new thread"), "{}", error.message);
    let thread = open.threads.get(&open.id).unwrap();
    eventually("the thread to end", || thread.failure().is_some()).await;
    let later = open.editor.prompt(&open.id, "anyone there");
    let error = later.answer().await.unwrap_err();
    assert!(error.message.contains("new thread"), "{}", error.message);
}

// ---- what is sent

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_blocks_are_sent_as_one_text_and_an_unsupported_block_is_refused() {
    let mut open = Open::new().await;
    let blocks = vec![
        ContentBlock::from("look at "),
        ContentBlock::from("@src/main.rs please"),
    ];
    let _sent = open.editor.prompt_blocks(&open.id, blocks);
    let (_, text) = open.conn.next_prompt();
    assert_eq!(text, "look at @src/main.rs please");

    let image = ContentBlock::Image(ImageContent::new("AA", "image/png"));
    let refused = open.editor.prompt_blocks(&open.id, vec![image]);
    let error = refused.answer().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    let _next = open.editor.prompt(&open.id, "after");
    let (_, text) = open.conn.next_prompt();
    assert_eq!(text, "after", "the refused prompt was never sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_for_an_unknown_session_is_invalid_params() {
    let open = Open::new().await;

    let error = open
        .editor
        .prompt(&SessionId::new(Uuid::new_v4().to_string()), "hi")
        .answer()
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
}
