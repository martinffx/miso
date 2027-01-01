//! A thread whose Daemon restarts waits for it, holding what the editor asks meanwhile, and then
//! puts back what a reloaded Session loses: its Mode, and for one with no turns its Model. A
//! Session with no turns comes back as an empty one under its id.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::v1::schema::{ClientCapabilities, StopReason};

use super::harness::{Daemon, Prompted, Script, Stored, eventually, take_up};
use super::open::{Open, start_reply};
use miso_client::{Catalogs, OpenStart, Snapshot, Update};
use miso_core::config::{ConfigState, ModelId};
use miso_core::prompt::ModeCatalogEntry;
use miso_core::protocol::{Action, Outcome, Reply};
use miso_core::types::event::SessionDraft;
use miso_core::types::{LiveChange, Session};

fn catalogs(modes: &[&str]) -> Catalogs {
    Catalogs {
        modes: modes
            .iter()
            .map(|id| ModeCatalogEntry::new(*id, *id))
            .collect(),
        ..Catalogs::default()
    }
}

/// The config of the Daemon: new Sessions open in `code`.
fn config() -> ConfigState {
    ConfigState::for_test(BTreeMap::new(), Path::new("/miso.toml"))
}

/// The live state of a root that is in `mode`.
fn in_mode(mode: &str) -> Vec<LiveChange> {
    let config = config();
    vec![
        LiveChange::Config(Arc::new(config)),
        LiveChange::Mode(mode.into()),
    ]
}

fn default_model() -> ModelId {
    config().effective_model()
}

fn other_model() -> ModelId {
    "openai/gpt-other".parse().unwrap()
}

fn changed(session: &Session, steps: impl FnOnce(&mut SessionDraft)) -> Session {
    let mut draft = SessionDraft::new(session.clone());
    steps(&mut draft);
    draft.into_parts().0
}

fn on_model(session: &Session, model: ModelId) -> Session {
    changed(session, |draft| draft.set_model(model))
}

/// `session` with a turn, which ran in `mode`.
fn with_a_turn_in(session: &Session, mode: &str) -> Session {
    changed(session, |draft| {
        take_up(draft, "hi");
        draft.apply_certain_decider(|s| s.record_mode(mode));
    })
}

/// A thread on a Daemon whose new Sessions open in `code` on the default model.
async fn thread(modes: &[&str]) -> Open {
    let daemon =
        Daemon::serving(miso_session::test_origin(), catalogs(modes)).showing(in_mode("code"));
    let session = on_model(&Session::default(), default_model());
    daemon.seat_next(session);
    Open::on(daemon, ClientCapabilities::new()).await
}

/// The thread follows its root as `session` in `mode`.
fn now(open: &mut Open, session: Session, mode: &str) {
    open.conn.update(Update::Lagged);
    open.conn.serve_attach(Snapshot {
        live: in_mode(mode),
        ..super::recover::snapshot(&Script::new(&session))
    });
}

/// The Daemon restarts, and loads the Session as `stored`, in `mode`.
fn restart(open: &mut Open, stored: Session, mode: &str) {
    open._daemon.store(vec![Stored {
        session: stored,
        children: Vec::new(),
    }]);
    open._daemon.show(in_mode(mode));
    open.conn.hang_up();
    open.conn = open._daemon.seated();
}

fn set_mode(mode: &str) -> Action {
    Action::SetMode(mode.into())
}

/// The first call after the restart is the next prompt: nothing was restored.
fn nothing_is_restored(open: &mut Open) {
    let _next = open.editor.prompt(&open.id, "again");
    assert_eq!(open.conn.next_prompt().1, "again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_with_no_turns_keeps_its_id_mode_and_model() {
    let mut open = thread(&["code", "plan"]).await;
    let id = open.conn.session().id();
    let picked = on_model(open.conn.session(), other_model());
    now(&mut open, picked, "plan");

    let reloaded = on_model(&Session::empty_root(id), default_model());
    restart(&mut open, reloaded, "code");

    assert_eq!(open.conn.opened_with.start, OpenStart::Empty { id });
    assert_eq!(open.conn.next_request().1, set_mode("plan"));
    let (request, action) = open.conn.next_request();
    assert_eq!(action, Action::SetModel(other_model()));
    // A switch of provider refuses a prompt that arrives during it, so the prompt waits.
    let _prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(Duration::from_millis(100)).await;
    open.conn.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: None,
        },
    );
    assert_eq!(open.conn.next_prompt().1, "go on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_plan_mode_thread_stays_in_plan_mode_and_keeps_the_logged_model() {
    let mut open = thread(&["code", "plan"]).await;
    let planned = with_a_turn_in(open.conn.session(), "plan");
    now(&mut open, on_model(&planned, other_model()), "plan");

    restart(&mut open, on_model(&planned, default_model()), "code");

    let id = open.conn.session().id();
    assert_eq!(open.conn.opened_with.start, OpenStart::Resume { id });
    assert_eq!(open.conn.next_request().1, set_mode("plan"));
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

    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_that_is_not_the_one_a_reload_gives_is_left() {
    let mut open = thread(&["code", "plan", "review"]).await;
    let session = open.conn.session().clone();
    now(&mut open, session.clone(), "plan");

    // A root with no turns logs no Mode, so only what it is in says another Client set one.
    restart(&mut open, session, "review");

    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continued_work_keeps_the_mode_it_was_given() {
    let mut open = thread(&["code", "plan"]).await;
    let working = changed(&with_a_turn_in(open.conn.session(), "code"), start_reply);
    now(&mut open, working.clone(), "plan");

    restart(&mut open, working, "code");

    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_that_no_longer_exists_is_not_asked_for() {
    let mut open = thread(&["code"]).await;
    let session = open.conn.session().clone();
    now(&mut open, session.clone(), "plan");

    restart(&mut open, session, "code");

    nothing_is_restored(&mut open);
}

/// A thread of a Session with a turn whose Daemon has gone and turns it away.
async fn waiting() -> (Open, Session) {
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

fn back(open: &mut Open) {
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

    drop(editor);

    // The attempts stop: none follows within several pauses of the last.
    let mut seen = daemon.turned_away();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let now = daemon.turned_away();
        if now == seen {
            break;
        }
        seen = now;
    }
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
