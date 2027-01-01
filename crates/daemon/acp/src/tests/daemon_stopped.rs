//! The Daemon saying it is stopping (`miso stop`): the thread stays disconnected until the editor
//! sends its next prompt. What it was running ends with the reason, and a cancel, a change of an
//! option or a late answer starts nothing.

use std::time::Duration;

use agent_client_protocol::v1::schema::{SessionId, StopReason};

use super::approvals::shell_approval;
use super::harness::{
    Conn, Daemon, Editor, Prompted, Script, Seen, Stored, WAIT, chunk_text, with_toggles,
};
use super::open::{Open, start_reply};
use crate::threads::Threads;
use miso_client::{ClientCall, ClientMessage, OpenStart, ServerMessage};
use miso_core::protocol::{Action, Outcome, Reply, RequestId};
use miso_core::types::{Session, UserMessage};

/// How long a check that nothing more was sent waits.
const PAUSE: Duration = Duration::from_millis(150);

/// How many Sessions the Daemon was asked to open, one per connection that reached it.
fn opens(daemon: &Daemon) -> usize {
    daemon
        .asked()
        .iter()
        .filter(|call| matches!(call, ClientCall::Open(_)))
        .count()
}

/// The Daemon stores `session`, as it would after a real stop.
fn stored(open: &Open, session: &Session) {
    open._daemon.store(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }]);
}

/// A thread whose root holds one finished exchange, which a Daemon that comes later can open
/// again.
async fn with_exchange(open: &mut Open) -> Session {
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("hello");
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    // The editor has been sent it all, so what comes next is what follows.
    let updates = until_sent(&mut open.editor, "hello").await;
    assert!(updates.iter().all(|update| update.session_id == open.id));
    open.script.session().clone()
}

/// A thread with a prompt running mid-reply, and the answer the Daemon stopped before giving.
async fn running(open: &mut Open) -> Prompted {
    let (prompted, request) = open.prompt("hi");
    open.accept(request);
    open.type_in(Some(request), "hi");
    open.take_up();
    open.say("partial");
    // The editor has it, so what comes after the wake is what the wake sends.
    assert_eq!(said_next(&mut open.editor, 1).await, ["partial"]);
    prompted
}

/// Sends the notice, and returns once the thread has taken it: the running prompt it had ends
/// with the reason, which the notice alone does.
async fn notice(open: &mut Open, prompted: Prompted) {
    open.conn.send(&ServerMessage::DaemonStopped);
    let error = prompted.answer().await.unwrap_err();
    assert!(error.message.contains("daemon stopped"), "{error:?}");
}

/// A thread following one finished exchange, which the Daemon stores before the thread is
/// stopped by its notice as it exits.
async fn stopped_with_a_log(open: &mut Open) -> Session {
    let clean = with_exchange(open).await;
    stored(open, &clean);
    let prompted = running(open).await;
    notice(open, prompted).await;
    open.conn.hang_up();
    clean
}

/// Stops a thread that followed a Session with no turns, once it has taken the notice: a prompt
/// the Daemon took and never answered ends it, and its User Turn is never written, so the root
/// still has none. Whether that prompt woke the thread or not, it is the notice that answers it.
async fn stopped_with_no_log(open: &mut Open) {
    let dead = open.editor.prompt(&open.id, "dead");
    let _ = open.conn.next_prompt();
    open.conn.send(&ServerMessage::DaemonStopped);
    dead.answer().await.unwrap_err();
    open.conn.hang_up();
}

/// Answers `request` as an accepted submission and writes its User Turn and whole reply, as the
/// loop does, for the Session `conn` holds.
fn answer_with(conn: &mut Conn, script: &mut Script, request: RequestId, text: &str, said: &str) {
    conn.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    let updates = script.commit(Some(request), |draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
        start_reply(draft);
        let delta = draft.session().response_text_delta(said).unwrap();
        draft.stream(&delta).unwrap();
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    conn.feed(updates);
}

/// The Submission a call submits, as its request id and text.
fn submission(call: &ClientMessage) -> (RequestId, String) {
    match &call.call {
        ClientCall::Request(request) => match &request.action {
            Action::SubmitComposer { text, .. } => (call.id, text.clone()),
            other => panic!("expected a submission, got {other:?}"),
        },
        other => panic!("expected a request, got {other:?}"),
    }
}

/// What the Client sends within a moment, which must be nothing.
fn nothing_sent(calls: &std::sync::mpsc::Receiver<ClientMessage>) -> Vec<ClientMessage> {
    let mut sent = Vec::new();
    while let Ok(call) = calls.recv_timeout(PAUSE) {
        sent.push(call);
    }
    sent
}

/// The texts of the next `n` chunks the editor is sent, in order.
async fn said_next(editor: &mut Editor, n: usize) -> Vec<String> {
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

/// The updates the editor is sent up to the chunk `marker`, then the chunk itself.
async fn until_sent(
    editor: &mut Editor,
    marker: &str,
) -> Vec<agent_client_protocol::v1::schema::SessionNotification> {
    let mut updates = Vec::new();
    loop {
        if let Seen::Update(update) = editor.next().await {
            let reached = chunk_text(&update.update) == Some(marker);
            updates.push(*update);
            if reached {
                return updates;
            }
        }
    }
}

// ---- What the notice does

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_prompt_ends_with_the_reason_and_nothing_is_launched() {
    let mut open = Open::new().await;
    let prompted = running(&mut open).await;
    let calls = open.conn.calls();

    notice(&mut open, prompted).await;
    open.conn.hang_up();

    assert!(nothing_sent(&calls).is_empty(), "nothing was sent");
    assert_eq!(opens(&open._daemon), 1, "no Daemon was started again");
    assert!(open.threads.get(&open.id).unwrap().failure().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_after_the_notice_sends_nothing_and_starts_nothing() {
    let mut open = Open::new().await;
    let prompted = running(&mut open).await;
    open.conn.send(&ServerMessage::DaemonStopped);
    prompted.answer().await.unwrap_err();
    let calls = open.conn.calls();

    open.editor.cancel(&open.id);

    assert!(nothing_sent(&calls).is_empty(), "the cancel was dropped");
    assert_eq!(opens(&open._daemon), 1, "no Daemon was started again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_an_option_after_the_notice_is_refused_and_starts_nothing() {
    let mut open = Open::with_capabilities(with_toggles()).await;
    stopped_with_no_log(&mut open).await;

    let changed = open.editor.set_option(&open.id, "yolo", true);

    let error = changed.answer().await.unwrap_err();
    assert!(error.message.contains("stopped"), "{error:?}");
    assert!(open._daemon.none_seated(), "no Daemon was started again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_answer_to_an_approval_is_ignored_and_starts_nothing() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![(
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    )]);
    let (_, asked) = open.editor.asked().await;
    let calls = open.conn.calls();

    // The notice withdraws the request the editor was asked, which says the thread has taken it.
    open.conn.send(&ServerMessage::DaemonStopped);
    asked.withdrawn().await;
    open.conn.hang_up();
    asked.select("allow_once");

    assert!(
        nothing_sent(&calls).is_empty(),
        "the answer decided nothing"
    );
    assert_eq!(opens(&open._daemon), 1, "no Daemon was started again");
}

// ---- The next prompt wakes the thread

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_prompt_opens_once_and_submits_once() {
    let mut open = Open::new().await;
    let session = with_exchange(&mut open).await;
    stored(&open, &session);
    let prompted = running(&mut open).await;
    notice(&mut open, prompted).await;
    open.conn.hang_up();

    let next = open.editor.prompt(&open.id, "again");
    let mut conn = open._daemon.seated();
    assert_eq!(
        conn.opened_with.start,
        OpenStart::Resume { id: session.id() },
        "the Session it followed has a log, so it is reopened"
    );
    let calls = conn.calls();
    let first = calls.recv_timeout(WAIT).expect("the prompt is submitted");
    let (request, text) = submission(&first);
    assert_eq!(text, "again");
    assert!(nothing_sent(&calls).is_empty(), "it is submitted once");
    let mut script = Script::new(conn.session());
    answer_with(&mut conn, &mut script, request, "again", "back");

    assert_eq!(next.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(opens(&open._daemon), 2, "one connection, opened once");
    assert_eq!(said_next(&mut open.editor, 1).await, ["back"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_that_fails_answers_with_an_error_and_a_retry_works() {
    let mut open = Open::new().await;
    let clean = stopped_with_a_log(&mut open).await;
    // The Daemon that comes back no longer stores the Session, so the wake cannot open it.
    open._daemon.store(Vec::new());

    let first = open.editor.prompt(&open.id, "again");
    let error = first.answer().await.unwrap_err();
    assert!(
        error.message.contains("could not connect again"),
        "{error:?}"
    );

    // The thread is still the editor's and still stopped, so its next prompt wakes it.
    stored(&open, &clean);
    let second = open.editor.prompt(&open.id, "and again");
    let mut conn = open._daemon.seated();
    let calls = conn.calls();
    let (request, text) = submission(&calls.recv_timeout(WAIT).expect("the retry is submitted"));
    assert_eq!(text, "and again");
    let mut script = Script::new(conn.session());
    answer_with(&mut conn, &mut script, request, "and again", "done");
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_whose_wake_finds_an_unfinished_recovery_opens_the_session_again() {
    let mut open = Open::new().await;
    let clean = with_exchange(&mut open).await;
    stored(&open, &clean);
    let prompted = running(&mut open).await;
    // The thread fell behind and waits on an attach the Daemon never answers.
    open.conn.update(miso_client::Update::Lagged);
    let pending = open.conn.next_call();
    assert!(matches!(pending.call, ClientCall::Attach(_)));

    notice(&mut open, prompted).await;
    open.conn.hang_up();
    let next = open.editor.prompt(&open.id, "again");
    let mut conn = open._daemon.seated();
    let calls = conn.calls();
    let (request, text) = submission(&calls.recv_timeout(WAIT).expect("the prompt is submitted"));
    assert_eq!(text, "again");
    let mut script = Script::new(conn.session());
    answer_with(&mut conn, &mut script, request, "again", "back");

    assert_eq!(next.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(opens(&open._daemon), 2, "the wake opened the Session once");
}

// ---- No event of the closed connection acts after a wake

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_old_connections_end_does_not_reach_the_thread_after_a_wake() {
    let mut open = Open::new().await;
    let clean = with_exchange(&mut open).await;
    stored(&open, &clean);
    let prompted = running(&mut open).await;
    let handle = open.conn.handle();
    notice(&mut open, prompted).await;
    // The Daemon exits, ending the Client's read end of the connection the notice came on. The
    // wake lets go of it anyway, so nothing but the Daemon's own end closes it: its end must not
    // reach the thread, which by then follows another connection.
    handle
        .shutdown(std::net::Shutdown::Read)
        .or_else(|_| handle.shutdown(std::net::Shutdown::Both))
        .expect("the Daemon's end of the connection ends");

    let next = open.editor.prompt(&open.id, "again");
    let mut conn = open._daemon.seated();
    let calls = conn.calls();
    let (request, text) = submission(&calls.recv_timeout(WAIT).expect("the prompt is submitted"));
    assert_eq!(text, "again");
    let mut script = Script::new(conn.session());
    answer_with(&mut conn, &mut script, request, "again", "back");

    assert_eq!(next.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(opens(&open._daemon), 2, "no connection was made again");
}

// ---- A Session with no turns

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turnless_session_wakes_as_a_new_one_under_the_editors_id() {
    let mut open = Open::new().await;
    stopped_with_no_log(&mut open).await;
    let before = open.id.clone();

    let prompted = open.editor.prompt(&open.id, "hello");
    let mut conn = open._daemon.seated();
    assert_eq!(
        conn.opened_with.start,
        OpenStart::New,
        "a root with no log is opened anew"
    );
    let fresh = conn.session().id();
    assert_ne!(
        fresh.to_string(),
        before.0.to_string(),
        "the Daemon gave it another id"
    );
    // The prompt goes to the Session the Daemon holds now.
    let calls = conn.calls();
    let (request, text) = submission(&calls.recv_timeout(WAIT).expect("the prompt is submitted"));
    assert_eq!(text, "hello");
    let mut script = Script::new(conn.session());
    answer_with(&mut conn, &mut script, request, "hello", "hi back");

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    assert_eq!(open.id, before, "the editor's id stays the thread's");
    // The editor is told nothing of the id the Daemon gave it, and its own prompt is not echoed.
    assert!(
        open.threads
            .get(&SessionId::new(fresh.to_string()))
            .is_none()
    );
    let echoed = until_sent(&mut open.editor, "hi back").await;
    assert!(
        echoed.iter().all(
            |update| update.session_id == before && chunk_text(&update.update) != Some("hello")
        ),
        "{echoed:?}"
    );
    // And everything that follows of the new Session carries the editor's id.
    let marker = script.commit(None, |draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("marker")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
        start_reply(draft);
        let delta = draft.session().response_text_delta("more").unwrap();
        draft.stream(&delta).unwrap();
    });
    conn.feed(marker);
    let later = until_sent(&mut open.editor, "more").await;
    assert!(
        later.iter().all(|update| update.session_id == before),
        "{later:?}"
    );
    assert_eq!(
        later
            .iter()
            .filter_map(|update| chunk_text(&update.update))
            .collect::<Vec<_>>(),
        ["marker", "more"]
    );
    assert!(
        nothing_sent(&calls).is_empty(),
        "nothing more was sent to the Daemon"
    );
}

// ---- Other threads and ordinary disconnects

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notice_stops_only_the_thread_whose_connection_it_came_on() {
    let daemon = Daemon::start();
    let threads = Threads::new(daemon.target());
    let mut editor = Editor::connect(&threads).await;
    let cwd = tempfile::tempdir().unwrap();
    let stopped_id = editor.new_session(cwd.path()).await;
    let mut first = daemon.seated();
    let live_id = editor.new_session(cwd.path()).await;
    let mut second = daemon.seated();
    let stopped_on = SessionId::new(stopped_id.to_string());

    first.send(&ServerMessage::DaemonStopped);
    first.hang_up();
    let mut script = Script::new(second.session());
    let said = script.commit(None, |draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("theirs")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
        start_reply(draft);
        let delta = draft.session().response_text_delta("yes").unwrap();
        draft.stream(&delta).unwrap();
    });
    second.feed(said);

    assert_eq!(said_next(&mut editor, 2).await, ["theirs", "yes"]);
    assert!(threads.get(&stopped_id).unwrap().failure().is_none());
    assert_eq!(opens(&daemon), 2, "no thread asked for another connection");
    assert!(
        editor.next_within(PAUSE).await.is_none_or(
            |seen| !matches!(seen, Seen::Update(update) if update.session_id == stopped_on)
        ),
        "nothing of the stopped thread"
    );
    let _ = live_id;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_drops_with_no_notice_is_reconnected_as_before() {
    let mut open = Open::new().await;
    let mut prompted = running(&mut open).await;
    let session = open.script.session().clone();
    stored(&open, &session);

    open.conn.hang_up();

    open.conn = open._daemon.seated();
    assert_eq!(
        open.conn.opened_with.start,
        OpenStart::Resume { id: session.id() }
    );
    assert_eq!(opens(&open._daemon), 2);
    assert!(prompted.still_open().await, "the prompt goes on");
    open.script = Script::new(open.conn.session());
    open.say(" and more");
    open.finish();
    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}
