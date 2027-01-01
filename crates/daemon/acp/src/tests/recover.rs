//! A thread that falls behind, loses its feed or its Daemon attaches again or connects again, and
//! the editor is sent what it lacks: no text twice, none missing. A prompt that was running when
//! the Daemon was lost stays open across the reconnect and ends with the turn the new Daemon
//! continues, unless the Snapshot has no item of it; nothing is sent again.

use std::time::Duration;

use agent_client_protocol::v1::schema::{SessionNotification, SessionUpdate, StopReason};
use chrono::Utc;
use uuid::Uuid;

use super::approvals::{await_response, gate, shell_approval};
use super::follow::{started, subagent};
use super::harness::{
    Conn, Editor, HeldChild, Prompted, Script, Seen, Stored, chunk_text, take_up, with_subagents,
    with_toggles,
};
use super::open::{Open, start_reply};
use miso_client::{ListedSubagent, Snapshot, Update};
use miso_core::protocol::Reply;
use miso_core::session_log::LogLine;
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{Session, UserMessage};

/// The texts of the next `n` chunks the editor is sent, in order.
async fn texts(editor: &mut Editor, n: usize) -> Vec<String> {
    let mut texts = Vec::new();
    while texts.len() < n {
        if let Seen::Update(update) = editor.next().await
            && let Some(text) = chunk_text(&update.update)
        {
            texts.push(text.to_owned());
        }
    }
    texts
}

/// What the Daemon holds of `script`'s Session, as an attach answers it.
pub(super) fn snapshot(script: &Script) -> Snapshot {
    Snapshot {
        seq: script.seq(),
        session: script.session().clone(),
        live: Vec::new(),
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    }
}

fn stream(draft: &mut SessionDraft, text: &str) {
    let delta = draft.session().response_text_delta(text).unwrap();
    draft.stream(&delta).unwrap();
}

/// What makes a thread attach again.
enum Gap {
    Lagged,
    /// An update that does not fold.
    Unfolded,
    Closed,
}

/// A thread that has told the editor "hi" and "hel", then cannot follow `gap`, and misses "lo".
async fn the_text_comes_once_after(gap: Gap) {
    let mut open = Open::new().await;
    open.tell("hi");
    let reply = open.script.commit(None, start_reply);
    open.conn.feed(reply);
    open.say("hel");
    assert_eq!(texts(&mut open.editor, 2).await, ["hi", "hel"]);
    let _missed = open.script.commit(None, |draft| stream(draft, "lo"));

    match gap {
        Gap::Lagged => open.conn.update(Update::Lagged),
        Gap::Unfolded => {
            // The removal of a turn the Session never had.
            let line = LogLine {
                seq: open.script.seq() + 1,
                at: Utc::now(),
                request_id: None,
                event: SessionEvent::TurnRemoved {
                    turn_id: Uuid::new_v4(),
                },
                end: true,
            };
            open.conn.update(Update::Committed { lines: vec![line] });
        }
        Gap::Closed => {
            open.conn.update(Update::Closed);
            open.conn.serve_open();
        }
    }
    open.conn.serve_attach(snapshot(&open.script));
    open.say("!");

    assert_eq!(texts(&mut open.editor, 2).await, ["lo", "!"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_lag_the_editor_has_no_text_twice_and_none_missing() {
    the_text_comes_once_after(Gap::Lagged).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_an_update_that_does_not_fold_the_editor_has_no_text_twice_and_none_missing() {
    the_text_comes_once_after(Gap::Unfolded).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_closed_feed_the_editor_has_no_text_twice_and_none_missing() {
    the_text_comes_once_after(Gap::Closed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_whose_lines_were_missed_is_matched_by_its_text() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("fix the build");
    open.accept(request);
    // The lines that carry the request, and the whole reply, come while the thread lags.
    let _missed = open.script.commit(Some(request), |draft| {
        take_up(draft, "fix the build");
        start_reply(draft);
        stream(draft, "done");
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });

    open.conn.update(Update::Lagged);
    open.conn.serve_attach(snapshot(&open.script));

    let (updates, answer) = open.until_answered().await;
    assert_eq!(answer.unwrap(), StopReason::EndTurn);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    let echoed = updates
        .iter()
        .filter(|update| matches!(update.update, SessionUpdate::UserMessageChunk(_)));
    assert_eq!(echoed.count(), 0, "{updates:?}");
}

/// A thread with a prompt that the Daemon never answered, which the Daemon loses while it still
/// holds the Session as it then was, with "away" said that the editor has not been sent. The
/// prompt's answer and the new Daemon connection.
async fn after_a_lost_daemon(open: &mut Open) -> (Conn, Result<StopReason, String>) {
    open.tell("hi");
    let (prompted, _request) = open.prompt("go on");
    assert_eq!(texts(&mut open.editor, 1).await, ["hi"]);
    let reply = open.script.commit(None, start_reply);
    let _away = open.script.commit(None, |draft| {
        stream(draft, "away");
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    drop(reply);
    open._daemon.store(vec![Stored {
        session: open.script.session().clone(),
        children: Vec::new(),
    }]);

    open.conn.hang_up();

    let answer = prompted.answer().await.map_err(|error| error.message);
    (open._daemon.seated(), answer)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_the_daemon_never_took_fails_on_a_lost_daemon_and_nothing_is_sent_again() {
    let mut open = Open::new().await;

    let (mut second, answer) = after_a_lost_daemon(&mut open).await;

    assert!(answer.unwrap_err().contains("lost"));
    // What the editor missed comes once, and the first call on the new connection is the next
    // prompt, not "go on".
    assert_eq!(texts(&mut open.editor, 1).await, ["away"]);
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(second.next_prompt().1, "again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_prompt_the_new_snapshot_lacks_fails_on_a_lost_daemon() {
    let mut open = Open::new().await;
    // The Session has a turn, so that it can be resumed.
    open.tell("hi");
    assert_eq!(texts(&mut open.editor, 1).await, ["hi"]);
    let (prompted, request) = open.prompt("go on");
    open.accept(request);
    // Its lines never came, and the Snapshot holds no such item.
    open._daemon.store(vec![Stored {
        session: open.script.session().clone(),
        children: Vec::new(),
    }]);

    open.conn.hang_up();

    let error = prompted.answer().await.unwrap_err();
    assert!(error.message.contains("lost"), "{error:?}");
    open.conn = open._daemon.seated();
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(open.conn.next_prompt().1, "again");
}

/// A thread with prompt "go on" taken up and streaming "partial", which the Daemon loses while it
/// still holds that turn, and the thread has connected again: `open.conn` is the new connection.
async fn lost_mid_turn(open: &mut Open) -> Prompted {
    let (prompted, request) = open.prompt("go on");
    open.accept(request);
    open.type_in(Some(request), "go on");
    open.take_up();
    open.say("partial");
    assert_eq!(texts(&mut open.editor, 1).await, ["partial"]);
    open._daemon.store(vec![Stored {
        session: open.script.session().clone(),
        children: Vec::new(),
    }]);

    open.conn.hang_up();

    open.conn = open._daemon.seated();
    open.script = Script::new(open.conn.session());
    prompted
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_prompt_ends_with_the_turn_the_new_daemon_continues_and_nothing_is_sent_again() {
    let mut open = Open::new().await;
    let mut prompted = lost_mid_turn(&mut open).await;
    assert!(
        prompted.still_open().await,
        "it stays open across the reconnect"
    );

    open.say(" and more");
    open.finish();

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    // The first call on the new connection is the next prompt, not "go on" again.
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(open.conn.next_prompt().1, "again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_after_a_reconnect_cancels_the_recovered_turn() {
    let mut open = Open::new().await;
    let prompted = lost_mid_turn(&mut open).await;

    open.editor.cancel(&open.id);
    let (cancel, named) = open.conn.next_cancel();
    assert_eq!(
        named,
        open.latest_turn(),
        "the turn the new Daemon continues"
    );
    open.interrupt(Some(cancel));
    open.accept_cancel(cancel);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_reconnect_fails_the_open_prompt_with_the_reason() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("go on");
    open.accept(request);
    open.type_in(Some(request), "go on");
    open.take_up();
    // The Daemon stores nothing, so it cannot resume the Session.

    open.conn.hang_up();

    let error = prompted.answer().await.unwrap_err();
    assert!(
        error.message.contains("could not connect again"),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thread_works_after_a_reconnect() {
    let mut open = Open::new().await;
    let (mut second, _) = after_a_lost_daemon(&mut open).await;
    texts(&mut open.editor, 1).await;

    let prompted = open.editor.prompt(&open.id, "again");
    let (request, _) = second.next_prompt();
    let mut script = Script::new(second.session());
    second.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(miso_core::protocol::Outcome::UserTurn),
        },
    );
    let lines = script.commit(Some(request), |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("again")))
            .unwrap();
        take_up_turn(draft);
        start_reply(draft);
        stream(draft, "back");
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    second.feed(lines);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(texts(&mut open.editor, 1).await, ["back"]);
}

/// The loop takes the pending User Turn up, as a prompt's does.
fn take_up_turn(draft: &mut SessionDraft) {
    let turn = draft.session().turns().back().unwrap().id();
    draft
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lag_leaves_what_each_subagent_sent_sent_once() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let session = subagent(open.script.session());
    let mut child = Script::new(&session);
    open.conn.update(started(&session));
    open.conn.update_of(session.id(), child.created());
    let said = child.commit(None, |draft| {
        start_reply(draft);
        stream(draft, "abc");
    });
    for update in said {
        open.conn.update_of(session.id(), update);
    }
    assert_eq!(texts(&mut open.editor, 1).await, ["abc"]);
    let _missed = child.commit(None, |draft| stream(draft, "def"));

    open.conn.update(Update::Lagged);
    let listed = HeldChild {
        session_id: session.id(),
        seq: child.seq(),
        session: child.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    open.conn.serve_attach_loaded(
        Snapshot {
            subagents: vec![ListedSubagent::of(&listed.session).expect("a Subagent")],
            ..snapshot(&open.script)
        },
        vec![listed],
    );
    let more = child.commit(None, |draft| stream(draft, "!"));
    for update in more {
        open.conn.update_of(session.id(), update);
    }

    let mut seen: Vec<SessionNotification> = Vec::new();
    while seen.iter().filter_map(|u| chunk_text(&u.update)).count() < 2 {
        if let Seen::Update(update) = open.editor.next().await {
            seen.push(*update);
        }
    }
    let said: Vec<_> = seen
        .iter()
        .filter_map(|u| chunk_text(&u.update).map(|text| (u.session_id.to_string(), text)))
        .collect();
    assert_eq!(
        said,
        [
            (session.id().to_string(), "def"),
            (session.id().to_string(), "!")
        ]
    );
    assert!(
        !seen
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::SubagentUpdate(_))),
        "the Subagent is not announced again: {seen:?}"
    );
    assert!(
        open.editor
            .next_within(Duration::from_millis(100))
            .await
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_that_lags_is_rebuilt_and_its_approval_is_asked_on_it() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let session = subagent(open.script.session());
    let mut child = Script::new(&session);
    open.conn.update(started(&session));
    open.conn.update_of(session.id(), child.created());
    let said = child.commit(None, |draft| {
        start_reply(draft);
        stream(draft, "abc");
    });
    for update in said {
        open.conn.update_of(session.id(), update);
    }
    assert_eq!(texts(&mut open.editor, 1).await, ["abc"]);
    // The Subagent says more, and starts to wait on the user, while its feed lags.
    let _missed = child.commit(None, |draft| {
        stream(draft, "def");
        gate(draft, "child", shell_approval("cargo build", &[], None));
        await_response(draft);
    });

    open.conn.update_of(session.id(), Update::Lagged);
    let listed = HeldChild {
        session_id: session.id(),
        seq: child.seq(),
        session: child.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    open.conn.serve_attach_loaded(
        Snapshot {
            subagents: vec![ListedSubagent::of(&listed.session).expect("a Subagent")],
            ..snapshot(&open.script)
        },
        vec![listed],
    );

    let (updates, asked) = open.editor.asked().await;
    assert_eq!(
        asked.request.session_id.to_string(),
        session.id().to_string()
    );
    let said: Vec<_> = updates
        .iter()
        .filter_map(|u| chunk_text(&u.update))
        .collect();
    assert_eq!(said, ["def"]);
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::SubagentUpdate(_))),
        "the Subagent is not announced again: {updates:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_an_option_in_flight_when_the_daemon_is_lost_is_answered_with_an_error() {
    let mut open = Open::with_capabilities(with_toggles()).await;
    let changed = open.editor.set_option(&open.id, "yolo", true);
    let (_request, _action) = open.conn.next_request();
    open._daemon.store(vec![Stored {
        session: open.script.session().clone(),
        children: Vec::new(),
    }]);

    open.conn.hang_up();

    let error = changed.answer().await.unwrap_err();
    assert!(error.message.contains("lost"), "{error:?}");
}

/// Over what one `turns` reply holds, so each turn of it comes in a reply of its own.
fn long_text() -> String {
    "x".repeat(1_200 * 1024)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_that_lags_with_a_reply_over_1_mib_stays_open_to_its_real_end() {
    let mut open = Open::new().await;
    let (prompted, request) = open.prompt("fix the build");
    open.accept(request);
    let _missed = open.script.commit(Some(request), |draft| {
        take_up(draft, "fix the build");
        start_reply(draft);
        stream(draft, &long_text());
    });

    open.conn.update(Update::Lagged);
    // The reply alone fills the first page, and the prompt's own turn is in the next.
    open.conn.serve_attach(snapshot(&open.script));
    // The thread goes on following: an answer would have come before this text.
    open.say("the end");
    loop {
        match open.editor.next().await {
            Seen::Update(update) if chunk_text(&update.update) == Some("the end") => break,
            Seen::Answered(answer) => panic!("the prompt ended too early: {answer:?}"),
            _ => {}
        }
    }
    let done = open.script.commit(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    open.conn.feed(done);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}
