//! A thread whose Daemon restarts waits for it, holding what the editor asks meanwhile, and then
//! puts back what a reloaded Session loses: its Mode, and for one with no turns its Model. A
//! Session with no turns comes back as an empty one under its id.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use agent_client_protocol::v1::schema::{ClientCapabilities, StopReason};

use super::harness::{
    Daemon, Prompted, Script, Seen, Stored, WAIT, chunk_text, eventually, take_up,
};
use super::open::{Open, start_reply};
use miso_client::{Catalogs, ClientCall, ClientMessage, OpenStart, Snapshot, Update};
use miso_core::config::{ConfigState, ModelId};
use miso_core::prompt::ModeCatalogEntry;
use miso_core::protocol::{Action, Outcome, Reply, RequestId};
use miso_core::types::event::{Rejection, SessionDraft};
use miso_core::types::{InterruptCause, LiveChange, Session, TurnId, UserMessage};

pub(super) fn catalogs(modes: &[&str]) -> Catalogs {
    Catalogs {
        modes: modes
            .iter()
            .map(|id| ModeCatalogEntry::new(*id, *id))
            .collect(),
        ..Catalogs::default()
    }
}

/// The config of the Daemon: new Sessions open in `code`.
pub(super) fn config() -> ConfigState {
    ConfigState::for_test(BTreeMap::new(), Path::new("/miso.toml"))
}

/// The live state of a root that is in `mode`.
pub(super) fn in_mode(mode: &str) -> Vec<LiveChange> {
    let config = config();
    vec![
        LiveChange::Config(Arc::new(config)),
        LiveChange::Mode(mode.into()),
    ]
}

pub(super) fn default_model() -> ModelId {
    config().effective_model()
}

pub(super) fn other_model() -> ModelId {
    "openai/gpt-other".parse().unwrap()
}

pub(super) fn changed(session: &Session, steps: impl FnOnce(&mut SessionDraft)) -> Session {
    let mut draft = SessionDraft::new(session.clone());
    steps(&mut draft);
    draft.into_parts().0
}

pub(super) fn on_model(session: &Session, model: ModelId) -> Session {
    changed(session, |draft| draft.set_model(model))
}

/// `session` with a turn, which ran in `mode`.
pub(super) fn with_a_turn_in(session: &Session, mode: &str) -> Session {
    changed(session, |draft| {
        take_up(draft, "hi");
        draft.apply_certain_decider(|s| s.record_mode(mode));
    })
}

/// A thread on a Daemon whose new Sessions open in `code` on the default model.
pub(super) async fn thread(modes: &[&str]) -> Open {
    thread_of(on_model(&Session::default(), default_model()), modes).await
}

/// A thread that is on `session`, in `code`, from the start.
pub(super) async fn thread_of(session: Session, modes: &[&str]) -> Open {
    let daemon =
        Daemon::serving(miso_session::test_origin(), catalogs(modes)).showing(in_mode("code"));
    daemon.seat_next(session);
    Open::on(daemon, ClientCapabilities::new()).await
}

/// The thread follows its root as `session` in `mode`.
pub(super) fn now(open: &mut Open, session: Session, mode: &str) {
    open.conn.update(Update::Lagged);
    open.conn.serve_attach(Snapshot {
        live: in_mode(mode),
        ..super::recover::snapshot(&Script::new(&session))
    });
}

/// The Daemon restarts, and loads the Session as `stored`, in `mode`.
pub(super) fn restart(open: &mut Open, stored: Session, mode: &str) {
    open._daemon.store(vec![Stored {
        session: stored,
        children: Vec::new(),
    }]);
    open._daemon.show(in_mode(mode));
    open.conn.hang_up();
    open.conn = open._daemon.seated();
}

pub(super) fn set_mode(mode: &str) -> Action {
    Action::SetMode(mode.into())
}

/// The first call after the restart is the next prompt: nothing was restored.
pub(super) fn nothing_is_restored(open: &mut Open) {
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(open.conn.next_prompt().1, "again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_with_no_turns_keeps_its_id_mode_and_model() {
    let mut open = thread(&["code", "plan"]).await;
    let id = open.conn.session().id();
    let launched = open.conn.opened_with.cwd.clone();
    let picked = on_model(open.conn.session(), other_model());
    now(&mut open, picked, "plan");

    let reloaded = on_model(&Session::empty_root(id), default_model());
    restart(&mut open, reloaded, "code");

    assert_eq!(open.conn.opened_with.start, OpenStart::Empty { id });
    assert_eq!(open.conn.opened_with.cwd, launched);
    let (mode, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    let (request, action) = open.conn.next_request();
    assert_eq!(action, Action::SetModel(other_model()));
    open.conn.reply(mode, accepted());
    // A switch of provider refuses a prompt that arrives during it, so the prompt waits.
    let _prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(Duration::from_millis(100)).await;
    open.conn.reply(request, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

/// The folder the thread was opened in may have become a repository of its own since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_is_resumed_from_its_workspace_root() {
    let mut open = thread(&["code"]).await;
    let session = with_a_turn_in(open.conn.session(), "code");
    now(&mut open, session.clone(), "code");

    restart(&mut open, session, "code");

    let root = miso_session::test_origin().workspace_root().to_path_buf();
    assert_eq!(open.conn.opened_with.cwd, root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_plan_mode_thread_stays_in_plan_mode_and_keeps_the_logged_model() {
    let mut open = thread(&["code", "plan"]).await;
    let planned = with_a_turn_in(open.conn.session(), "plan");
    now(&mut open, on_model(&planned, other_model()), "plan");

    restart(&mut open, on_model(&planned, default_model()), "code");

    let id = open.conn.session().id();
    assert_eq!(open.conn.opened_with.start, OpenStart::Resume { id });
    let (request, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(request, accepted());
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_another_client_set_meanwhile_is_left() {
    let mut open = thread(&["code", "plan"]).await;
    let planned = with_a_turn_in(open.conn.session(), "plan");
    now(&mut open, planned.clone(), "plan");

    let since = changed(&planned, |draft| {
        draft.apply_certain_decider(|s| s.record_mode("code"));
    });
    restart(&mut open, since, "code");
    // A prompt held until then would end: the Mode shown is not the one the root is in.
    followed_again(&mut open).await;

    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_that_is_not_the_one_a_reload_gives_is_left() {
    let mut open = thread(&["code", "plan", "review"]).await;
    let session = open.conn.session().clone();
    now(&mut open, session.clone(), "plan");

    // A root with no turns logs no Mode, so only what it is in says another Client set one.
    restart(&mut open, session, "review");
    // A prompt held until then would end: the Mode shown is not the one the root is in.
    followed_again(&mut open).await;

    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continued_work_keeps_the_mode_it_was_given() {
    let mut open = thread(&["code", "plan"]).await;
    let working = changed(&with_a_turn_in(open.conn.session(), "code"), start_reply);
    now(&mut open, working.clone(), "plan");

    restart(&mut open, working, "code");
    // A prompt held until then would end: the Mode shown is not the one the root is in.
    followed_again(&mut open).await;

    nothing_is_restored(&mut open);
}

/// Waits until the thread is back on its new connection: what arrives there reaches the editor.
pub(super) async fn followed_again(open: &mut Open) {
    open.conn.tell("back");
    loop {
        if let Seen::Update(update) = open.editor.next().await
            && chunk_text(&update.update) == Some("back")
        {
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_that_no_longer_exists_is_not_asked_for() {
    let mut open = thread(&["code"]).await;
    let session = open.conn.session().clone();
    now(&mut open, session.clone(), "plan");

    restart(&mut open, session, "code");
    followed_again(&mut open).await;

    nothing_is_restored(&mut open);
}

/// A thread of a Session with a turn whose Daemon has gone and turns it away.
pub(super) async fn waiting() -> (Open, Session) {
    let mut open = thread(&["code"]).await;
    let session = with_a_turn_in(open.conn.session(), "code");
    now(&mut open, session.clone(), "code");
    open._daemon.store(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }]);
    open._daemon.away(true);
    open.conn.hang_up();
    eventually("the thread to try again", || open._daemon.turned_away() > 0).await;
    (open, session)
}

pub(super) fn back(open: &mut Open) {
    open._daemon.away(false);
    open.conn = open._daemon.seated();
}

async fn still_waits(prompted: &mut Prompted) {
    assert!(prompted.still_open().await, "it waits for the Daemon");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_sent_while_the_daemon_is_gone_is_sent_once_it_is_back() {
    let (mut open, _) = waiting().await;
    let mut prompted = open.editor.prompt(&open.id, "meanwhile");
    still_waits(&mut prompted).await;

    back(&mut open);

    let (request, text) = open.conn.next_prompt();
    assert_eq!(text, "meanwhile");
    open.conn.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_while_the_daemon_is_gone_ends_a_held_prompt_which_is_never_sent() {
    let (mut open, _) = waiting().await;
    let prompted = open.editor.prompt(&open.id, "meanwhile");

    open.editor.cancel(&open.id);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
    back(&mut open);
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_replaced_while_it_waits_fails_its_held_prompt() {
    let (open, _) = waiting().await;
    let mut prompted = open.editor.prompt(&open.id, "meanwhile");
    still_waits(&mut prompted).await;

    open.threads.get(&open.id).unwrap().replaced();

    let error = prompted.answer().await.unwrap_err();
    assert!(error.message.contains("opened again"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_that_goes_away_ends_the_wait() {
    let (open, _) = waiting().await;
    let Open {
        _daemon: daemon,
        editor,
        ..
    } = open;

    editor.hang_up().await.expect("the agent ends cleanly");

    // The attempts stop long before the wait would give up by itself, after 60 seconds: at the
    // latest when the one under way has used up its own patience.
    let stopped = async {
        let mut seen = daemon.turned_away();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = daemon.turned_away();
            if now == seen {
                break;
            }
            seen = now;
        }
    };
    tokio::time::timeout(WAIT * 3, stopped)
        .await
        .expect("the editor's going ended the wait");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_keeps_waiting_through_attempts_the_daemon_drops() {
    let (mut open, session) = waiting().await;
    eventually("several attempts", || open._daemon.turned_away() > 2).await;

    back(&mut open);

    assert_eq!(
        open.conn.opened_with.start,
        OpenStart::Resume { id: session.id() }
    );
    nothing_is_restored(&mut open);
}

// ---- the restore requests

pub(super) fn accepted() -> Reply {
    Reply::Accepted {
        seqs: 1..=1,
        outcome: None,
    }
}

/// The next call of `calls`, which must be a request, as its id and Action.
pub(super) fn next_of(calls: &mpsc::Receiver<ClientMessage>) -> (RequestId, Action) {
    let message = tokio::task::block_in_place(|| calls.recv_timeout(Duration::from_secs(5)))
        .expect("the Client sends a call");
    let ClientCall::Request(request) = message.call else {
        panic!("the Client sends a request");
    };
    (message.id, request.action)
}

pub(super) fn nothing_is_sent(calls: &mpsc::Receiver<ClientMessage>) {
    let sent = tokio::task::block_in_place(|| calls.recv_timeout(Duration::from_millis(200)));
    assert!(sent.is_err(), "{sent:?}");
}

pub(super) fn submits(action: &Action, said: &str) -> bool {
    matches!(action, Action::SubmitComposer { text, .. } if text == said)
}

/// An idle thread with a turn, in Plan Mode, and its Session.
pub(super) async fn planning() -> (Open, Session) {
    let mut open = thread(&["code", "plan"]).await;
    let planned = with_a_turn_in(open.conn.session(), "plan");
    now(&mut open, planned.clone(), "plan");
    (open, planned)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_prompt_waits_for_the_mode_to_be_restored() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned, "code");
    let calls = open.conn.calls();
    let (request, action) = next_of(&calls);
    assert_eq!(action, set_mode("plan"));

    let _prompted = open.editor.prompt(&open.id, "go on");
    nothing_is_sent(&calls);
    open.conn.reply(request, accepted());

    assert!(submits(&next_of(&calls).1, "go on"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_wait_for_a_restore_that_is_not_answered() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned, "code");
    open.conn.next_request();
    let prompted = open.editor.prompt(&open.id, "never sent");

    open.editor.cancel(&open.id);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(open.conn.next_prompt().1, "again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_drop_before_the_mode_is_restored_restores_it_again() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned.clone(), "code");
    assert_eq!(open.conn.next_request().1, set_mode("plan"));
    let _prompted = open.editor.prompt(&open.id, "go on");
    // Give the thread the prompt before the drop, so that it is held rather than new.
    tokio::time::sleep(Duration::from_millis(100)).await;

    restart(&mut open, planned, "code");

    let (request, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(request, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_drop_while_the_model_is_restored_restores_both_again() {
    let mut open = thread(&["code", "plan"]).await;
    let id = open.conn.session().id();
    let picked = on_model(open.conn.session(), other_model());
    now(&mut open, picked, "plan");
    let reloaded = on_model(&Session::empty_root(id), default_model());
    restart(&mut open, reloaded.clone(), "code");
    let (mode, _) = open.conn.next_request();
    open.conn.reply(mode, accepted());
    assert_eq!(open.conn.next_request().1, Action::SetModel(other_model()));
    let _prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(Duration::from_millis(100)).await;

    restart(&mut open, reloaded, "code");

    let (mode, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    let (model, action) = open.conn.next_request();
    assert_eq!(action, Action::SetModel(other_model()));
    open.conn.reply(mode, accepted());
    open.conn.reply(model, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

// ---- a Cancel that was not answered

/// A thread on a Session whose reply is streaming, which the user stopped; the Daemon got the
/// Cancel and has not answered it. The Session, and the Cancel: its id and the turn it named.
async fn stopping() -> (Open, Session, (RequestId, TurnId)) {
    let idle = on_model(&Session::default(), default_model());
    let working = changed(&with_a_turn_in(&idle, "code"), start_reply);
    let mut open = thread_of(working.clone(), &["code"]).await;
    open.editor.cancel(&open.id);
    let cancel = open.conn.next_cancel();
    (open, working, cancel)
}

pub(super) fn queued(session: &Session, text: &str) -> Session {
    changed(session, |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
    })
}

/// `session` with its open reply ended by the user's stop.
fn stopped(session: &Session) -> Session {
    changed(session, |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::UserStop));
    })
}

/// Under the id it had, so that a Daemon that already acted on it does not act again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_cancel_is_sent_again_ahead_of_the_held_input() {
    let (mut open, working, cancel) = stopping().await;
    open._daemon.store(vec![Stored {
        session: working,
        children: Vec::new(),
    }]);
    open._daemon.away(true);
    open.conn.hang_up();
    eventually("the thread to try again", || open._daemon.turned_away() > 0).await;
    let _prompted = open.editor.prompt(&open.id, "meanwhile");

    back(&mut open);

    assert_eq!(open.conn.next_cancel(), cancel);
    assert_eq!(open.conn.next_prompt().1, "meanwhile");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_cancel_keeps_the_turn_it_named_while_the_session_has_it() {
    let (mut open, working, cancel) = stopping().await;

    restart(&mut open, queued(&working, "from the terminal"), "code");

    assert_eq!(open.conn.next_cancel(), cancel);
}

/// A reply that was not written is gone after a restart, and the work goes on in another turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_cancel_of_a_turn_that_is_gone_names_the_latest() {
    let (mut open, _, (request, named)) = stopping().await;
    let idle = on_model(
        &Session::empty_root(open.conn.session().id()),
        default_model(),
    );
    let went_on = queued(&with_a_turn_in(&idle, "code"), "from the terminal");
    let latest = went_on.turns().last().unwrap().id();

    restart(&mut open, went_on, "code");

    assert_ne!(latest, named);
    assert_eq!(open.conn.next_cancel(), (request, latest));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_cancel_does_not_stop_a_prompt_sent_after_it() {
    let (mut open, working, cancel) = stopping().await;
    let _later = open.editor.prompt(&open.id, "later");
    assert_eq!(open.conn.next_prompt().1, "later");

    restart(&mut open, queued(&working, "later"), "code");

    // Should the Daemon refuse it, it is not sent once more for the later prompt.
    assert_eq!(open.conn.next_cancel(), cancel);
    let reason = Rejection::TurnMoved;
    open.conn.reply(cancel.0, Reply::Rejected { reason });
    let _next = open.editor.prompt(&open.id, "next");
    assert_eq!(open.conn.next_prompt().1, "next");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_whose_stop_the_session_shows_is_not_sent_again() {
    let (mut open, working, _) = stopping().await;

    restart(&mut open, stopped(&working), "code");
    followed_again(&mut open).await;

    nothing_is_restored(&mut open);
}

/// The Cancel named the last turn the thread had seen, which an earlier stop had ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_from_before_the_cancel_does_not_keep_it_from_being_sent_again() {
    let idle = on_model(&Session::default(), default_model());
    let working = changed(&with_a_turn_in(&idle, "code"), start_reply);
    let before = stopped(&working);
    let mut open = thread_of(before.clone(), &["code"]).await;
    let _prompted = open.editor.prompt(&open.id, "go");
    open.conn.next_prompt();
    open.editor.cancel(&open.id);
    let cancel = open.conn.next_cancel();

    restart(&mut open, queued(&before, "go"), "code");

    assert_eq!(open.conn.next_cancel(), cancel);
}
