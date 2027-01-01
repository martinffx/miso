//! `session/cancel` and the ways a prompt ends when its work is stopped, failed or taken back:
//! the editor's prompt always gets an answer.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{SessionId, StopReason};
use uuid::Uuid;

use super::harness::{Seen, chunk_text, eventually};
use super::open::Open;
use agent_client_protocol::v1::schema::SessionUpdate;
use miso_core::protocol::{
    AgentError, PreparationFailure, PreparationFailureReason, Reply, RequestId,
};
use miso_core::session_log::LOG_WRITE_FAILED;
use miso_core::types::event::Rejection;
use miso_core::types::{InterruptCause, ItemId, LiveChange, Session, TurnId, UserMessage};

impl Open {
    fn restore_unsent(&mut self, cancel: RequestId) {
        let updates = self.script.commit(Some(cancel), |draft| {
            draft.apply_certain_decider(Session::restore_unsent_user_turns);
        });
        self.conn.feed(updates);
    }

    /// Waits until the editor has been sent the agent's `text`, so that the thread has folded
    /// everything the Daemon wrote before it.
    async fn heard(&mut self, text: &str) {
        loop {
            if let Seen::Update(update) = self.editor.next().await
                && matches!(update.update, SessionUpdate::AgentMessageChunk(_))
                && chunk_text(&update.update) == Some(text)
            {
                return;
            }
        }
    }

    /// Waits until the editor has been sent a tool call.
    async fn heard_a_call(&mut self) {
        loop {
            if let Seen::Update(update) = self.editor.next().await
                && matches!(update.update, SessionUpdate::ToolCall(_))
            {
                return;
            }
        }
    }

    /// A call of the open turn waits for the user, so the turn waits for the model: only a
    /// decision or steering ends it from here.
    fn waiting_call(&mut self) -> ItemId {
        let mut call = None;
        let updates = self.script.commit(None, |draft| {
            let id = draft
                .apply_decider(|s| {
                    s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
                })
                .unwrap();
            let approval = miso_core::tool::ApprovalRequest {
                subject: miso_core::tool::ApprovalSubject::Other,
                title: "Run shell command".into(),
                details: serde_json::json!({}),
            };
            let mut gate = miso_core::tool::GateRequest::new(serde_json::json!({"command": "pwd"}));
            gate.approval = Some(approval);
            draft
                .apply_decider(|s| s.prepare_provider_tool(id, gate))
                .unwrap();
            draft.apply_certain_decider(Session::await_tool_response);
            call = Some(id);
        });
        self.conn.feed(updates);
        call.unwrap()
    }

    /// A decision of `request` denies the waiting `call`, and with a prompt queued the same
    /// commit ends the turn, as the loop writes it.
    fn deny_and_steer(&mut self, call: ItemId, request: RequestId) {
        let updates = self.script.commit(Some(request), |draft| {
            let denied = miso_core::tool::ToolResult::from_execution(
                Err(miso_core::tool::ToolError::denied("denied by user")),
                false,
            );
            draft
                .apply_decider(|s| s.settle_provider_tool(call, denied))
                .unwrap();
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::Steering));
        });
        self.conn.feed(updates);
    }

    /// The turn finishes and another Client's turn queues behind it, in one commit, so that
    /// nothing is settled in between.
    fn moves_on(&mut self) {
        let updates = self.script.commit(None, |draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap();
            draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("from a tui")))
                .unwrap();
        });
        self.conn.feed(updates);
    }
}

pub(super) fn failed_with(answer: Result<StopReason, agent_client_protocol::Error>, text: &str) {
    let error = answer.expect_err("the prompt failed");
    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
    assert!(error.message.contains(text), "{}", error.message);
}

// ---- Stop

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_before_the_first_token_answers_cancelled() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.submit();
    assert!(prompted.still_open().await, "and the thread has folded it");

    open.editor.cancel(&open.id);
    let (cancel, named) = open.conn.next_cancel();
    assert_eq!(named, open.latest_turn(), "the latest turn it knows");
    open.accept_cancel(cancel);
    open.restore_unsent(cancel);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_mid_stream_answers_cancelled_after_the_updates_it_belongs_to() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("partial");
    open.heard("partial").await;

    open.editor.cancel(&open.id);
    let (cancel, _) = open.conn.next_cancel();
    open.interrupt(Some(cancel));
    open.accept_cancel(cancel);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_sent_with_the_prompt_is_not_lost() {
    let mut open = Open::new().await;
    let prompted = open.editor.prompt(&open.id, "hi");
    open.editor.cancel(&open.id);

    let (request, _) = open.conn.next_prompt();
    let (cancel, named) = open.conn.next_cancel();

    assert_eq!(named, Uuid::nil(), "no turn is known yet, so it names none");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.submit();
    open.accept_cancel(cancel);
    open.restore_unsent(cancel);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_stop_answers_cancelled_after_the_lines_it_wrote_even_when_they_follow_its_reply()
 {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("running");
    open.waiting_call();
    open.heard_a_call().await;

    open.editor.cancel(&open.id);
    let (cancel, _) = open.conn.next_cancel();
    // The Daemon accepts with the seqs of the lines it is about to write, before writing them.
    let updates = open.script.commit(Some(cancel), |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(Default::default()));
    });
    let seqs: Vec<u64> = updates
        .iter()
        .filter_map(|update| match update {
            miso_client::Update::Committed { lines } => Some(lines),
            _ => None,
        })
        .flatten()
        .map(|line| line.seq)
        .collect();
    open.conn.reply(
        cancel,
        Reply::Accepted {
            seqs: *seqs.iter().min().unwrap()..=*seqs.iter().max().unwrap(),
            outcome: None,
        },
    );
    assert!(prompted.still_open().await, "its lines have not come yet");

    open.conn.feed(updates);

    let (updates, answer) = open.until_answered().await;
    assert!(
        updates
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::ToolCallUpdate(_))),
        "the call it cancelled is reported before the answer: {updates:?}"
    );
    assert_eq!(answer.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_result_delivery_answers_cancelled() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("look around");
    open.accept(request);
    open.type_in(Some(request), "look around");
    open.take_up();
    open.say("launched");
    let child = super::prompt::subagent(open.script.session());
    open.conn.update(miso_client::Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        },
    });
    open.finish();
    // The Subagent's result is imported, and is being sent to the model.
    let mut settled = child.clone();
    miso_core::types::apply_decider(&mut settled, |s| {
        s.settle_delegation(miso_core::types::RunOutcome::Completed {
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
        draft.apply_certain_decider(|s| s.select_child_results());
    });
    open.conn.feed(ended);
    open.heard("launched").await;

    open.editor.cancel(&open.id);
    let (cancel, _) = open.conn.next_cancel();
    let reverted = open.script.commit(Some(cancel), |draft| {
        draft.apply_certain_decider(Session::revert_child_results);
    });
    open.conn.feed(reverted);
    open.accept_cancel(cancel);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_with_a_queued_prompt_leaves_it_running() {
    let mut open = Open::new().await;
    let (first, one) = open.prompt("start the tests");
    open.accept(one);
    open.type_in(Some(one), "start the tests");
    open.take_up();
    open.say("running");
    open.heard("running").await;
    let (second, two) = open.prompt("and then lint");
    open.accept(two);
    open.type_in(Some(two), "and then lint");

    open.editor.cancel(&open.id);
    let (cancel, _) = open.conn.next_cancel();
    open.interrupt(Some(cancel));
    open.accept_cancel(cancel);
    assert_eq!(first.answer().await.unwrap(), StopReason::Cancelled);

    // The queued prompt goes on, as in the TUI, and is answered by its own turn.
    open.take_up();
    open.say("linting");
    open.finish();
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_cancel_ends_the_prompt_as_cancelled() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("partial");

    open.interrupt(Some(Uuid::new_v4()));

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_with_nothing_running_does_nothing() {
    let mut open = Open::new().await;
    open.editor.cancel(&open.id);
    open.editor.cancel(&SessionId::new("no such thread"));

    // The first call the Daemon gets is the prompt: no Cancel was sent before it.
    let prompted = open.editor.prompt(&open.id, "hi");
    let (request, _) = open.conn.next_prompt();
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_for_a_thread_that_has_ended_does_nothing() {
    let mut open = Open::new().await;
    open._daemon.older();
    open.conn.hang_up();
    let thread = open.threads.get(&open.id).unwrap();
    eventually("the thread to end", || thread.failure().is_some()).await;
    let prompted = open.editor.prompt(&open.id, "hi");
    failed_with(prompted.answer().await, "new thread");

    open.editor.cancel(&open.id);

    let again = open.editor.prompt(&open.id, "hi again");
    failed_with(again.answer().await, "new thread");
}

// ---- failure and steering

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_ends_empty_fails_the_prompt() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.submit();

    open.revert();

    failed_with(prompted.answer().await, "failed before it started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_prompt_gives_up_waiting_for_a_reason_while_other_feeds_keep_talking() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.submit();
    open.revert();

    // Updates of a feed this thread does not follow come every 50 ms and change nothing.
    let mut ticks = 0;
    let answer = loop {
        open.conn
            .update_of(Uuid::new_v4(), miso_client::Update::Lagged);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if let Some(answer) = prompted.answered() {
            break answer;
        }
        ticks += 1;
        assert!(ticks < 60, "no answer in three seconds of other feeds");
    };

    assert!(
        ticks <= 20,
        "answered after {ticks} ticks, not within a second"
    );
    failed_with(answer, "failed before it started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_fails_after_acceptance_fails_the_prompt_with_the_error_that_follows() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("partial");

    open.interrupt(None);
    open.conn.update(miso_client::Update::Live {
        after_seq: 0,
        change: LiveChange::Error(Some(AgentError::Other("503 overloaded".into()))),
    });

    failed_with(prompted.answer().await, "503 overloaded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_that_could_not_be_written_fails_every_prompt_for_it_sends_no_more_lines() {
    let mut open = Open::new().await;
    let (running, one) = open.prompt("start the tests");
    open.accept(one);
    open.type_in(Some(one), "start the tests");
    open.take_up();
    open.say("running");
    let (queued, two) = open.prompt("and then lint");
    open.accept(two);
    open.type_in(Some(two), "and then lint");

    open.conn.update(miso_client::Update::Live {
        after_seq: 0,
        change: LiveChange::Error(Some(AgentError::Other(LOG_WRITE_FAILED.into()))),
    });

    failed_with(running.answer().await, "no longer being saved");
    failed_with(queued.answer().await, "no longer being saved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_is_not_reported_as_cancelled() {
    let mut open = Open::new().await;
    let (first, one) = open.prompt("start the tests");
    open.accept(one);
    open.type_in(Some(one), "start the tests");
    open.take_up();
    open.say("running");
    let call = open.waiting_call();
    let (second, two) = open.prompt("and then lint");
    open.accept(two);
    open.type_in(Some(two), "and then lint");

    // A decision's request ends the turn at a tool boundary, in its own commit.
    open.deny_and_steer(call, Uuid::new_v4());
    open.take_up();
    open.say("linting");
    open.finish();

    assert_eq!(first.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
}

// ---- a turn taken back

/// The Daemon takes the Pending turn of `request` back, because `@missing.txt` cannot be read.
fn taken_back(open: &mut Open, request: RequestId) -> TurnId {
    let turn = open
        .script
        .session()
        .turns()
        .iter()
        .find_map(|turn| turn.as_user().map(|user| user.id()))
        .unwrap();
    let updates = open.script.commit(Some(request), |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
        draft.emit(LiveChange::PreparationFailed {
            submission_id: Uuid::new_v4(),
            failures: vec![PreparationFailure {
                token: "@missing.txt".into(),
                reason: PreparationFailureReason::MissingFile,
            }],
        });
    });
    open.conn.feed(updates);
    turn
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_file_fails_the_prompt_with_the_reasons_and_its_text_is_acknowledged_with_the_next_turn()
 {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("read @missing.txt");
    open.accept(request);
    open.type_in(Some(request), "read @missing.txt");

    let turn = taken_back(&mut open, request);

    failed_with(
        prompted.answer().await,
        "could not load @missing.txt: file not found",
    );

    // Nothing is acknowledged while the root has no turns: the next call is the next prompt.
    let later = open.editor.prompt(&open.id, "hi");
    let (next, text) = open.conn.next_prompt();
    assert_eq!(text, "hi");
    open.accept(next);
    open.type_in(Some(next), "hi");
    assert_eq!(open.conn.next_acknowledgement(), vec![turn]);
    drop(later);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tuis_restored_text_is_not_acknowledged() {
    let mut open = Open::new().await;
    // Another Client's Pending turn is echoed to the editor, then taken back.
    let theirs = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("theirs")))
            .unwrap();
    });
    open.conn.feed(theirs);
    let turn = open.script.session().turns().last().unwrap().id();
    let restored = open.script.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    open.conn.feed(restored);
    // The thread has folded all of it once it has sent the editor what comes after.
    open.type_in(None, "more");
    open.take_up();
    open.say("synced");
    open.heard("synced").await;
    open.finish();

    // The next call the Daemon gets is the prompt, not an acknowledgement.
    let prompted = open.editor.prompt(&open.id, "hi");
    let (request, text) = open.conn.next_prompt();
    assert_eq!(text, "hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restoration_that_mixes_our_text_with_a_tuis_is_not_acknowledged() {
    let mut open = Open::new().await;
    // The root has a turn, so only the mix withholds the acknowledgement.
    open.type_in(None, "earlier");
    open.take_up();
    open.say("synced");
    open.heard("synced").await;
    open.finish();
    let (prompted, request) = open.prompt("mine");
    open.accept(request);
    let theirs = open.script.commit(None, |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("theirs")))
            .unwrap();
    });
    open.conn.feed(theirs);
    let turn = open.script.session().turns().last().unwrap().id();
    let appended = open.script.commit(Some(request), |draft| {
        draft
            .apply_decider(|s| s.append_to_user_turn(turn, UserMessage::new("mine")))
            .unwrap();
    });
    open.conn.feed(appended);
    let restored = open.script.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    open.conn.feed(restored);
    assert!(prompted.answer().await.is_err(), "its turn was taken back");

    let later = open.editor.prompt(&open.id, "later");
    let (_, text) = open.conn.next_prompt();
    assert_eq!(text, "later", "nothing was acknowledged before it");
    drop(later);
}

// ---- a Stop that is refused, and another Client's Stop with a prompt queued

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_refused_because_the_turn_moved_is_sent_again_naming_the_latest_turn() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("running");
    open.heard("running").await;

    open.editor.cancel(&open.id);
    let (first, named) = open.conn.next_cancel();
    // Work this thread had not seen moved the turn on before the Cancel arrived.
    open.moves_on();
    open.take_up();
    open.say("again");
    open.conn.reply(
        first,
        Reply::Rejected {
            reason: Rejection::TurnMoved,
        },
    );

    let (second, renamed) = open.conn.next_cancel();
    assert_ne!(named, renamed);
    assert_eq!(renamed, open.latest_turn());
    open.interrupt(Some(second));
    open.accept_cancel(second);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_refused_before_the_turn_moves_is_sent_again_when_it_does() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("running");
    open.heard("running").await;

    open.editor.cancel(&open.id);
    let (first, named) = open.conn.next_cancel();
    // The refusal comes first: the lines that moved the turn on follow it.
    open.conn.reply(
        first,
        Reply::Rejected {
            reason: Rejection::TurnMoved,
        },
    );
    open.moves_on();
    let moved_to = open.latest_turn();

    let (second, renamed) = open.conn.next_cancel();
    assert_ne!(named, renamed);
    assert_eq!(renamed, moved_to);
    open.take_up();
    open.say("again");
    open.interrupt(Some(second));
    open.accept_cancel(second);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_refused_again_with_nothing_new_is_not_repeated_and_the_prompt_settles() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("running");
    open.heard("running").await;
    let moved = || Reply::Rejected {
        reason: Rejection::TurnMoved,
    };

    open.editor.cancel(&open.id);
    let (first, _) = open.conn.next_cancel();
    open.moves_on();
    open.take_up();
    open.say("again");
    open.conn.reply(first, moved());
    let (second, _) = open.conn.next_cancel();
    open.conn.reply(second, moved());

    // No third Cancel: the next call is the next prompt, and the first one settles on its own.
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    let next = open.editor.prompt(&open.id, "next");
    let (_, text) = open.conn.next_prompt();
    assert_eq!(text, "next");
    drop(next);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_is_not_repeated_for_a_prompt_sent_after_it() {
    let mut open = Open::new().await;
    let (first, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("running");
    open.heard("running").await;

    open.editor.cancel(&open.id);
    let (cancel, _) = open.conn.next_cancel();
    let (second, two) = open.prompt("after the stop");
    open.accept(two);
    open.moves_on();
    open.take_up();
    open.say("again");
    open.conn.reply(
        cancel,
        Reply::Rejected {
            reason: Rejection::TurnMoved,
        },
    );

    // The prompt sent after the Stop is not stopped by it: the next call is a prompt, not a Cancel.
    let third = open.editor.prompt(&open.id, "third");
    let (_, text) = open.conn.next_prompt();
    assert_eq!(text, "third");
    drop((first, second, third));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_answers_cancelled_while_our_second_prompt_runs_on() {
    let mut open = Open::new().await;
    let (first, one) = open.prompt("start the tests");
    open.accept(one);
    open.type_in(Some(one), "start the tests");
    open.take_up();
    open.say("running");
    open.heard("running").await;
    let (second, two) = open.prompt("and then lint");
    open.accept(two);
    open.type_in(Some(two), "and then lint");

    open.interrupt(Some(Uuid::new_v4()));
    assert_eq!(first.answer().await.unwrap(), StopReason::Cancelled);

    open.take_up();
    open.say("linting");
    open.finish();
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
}
