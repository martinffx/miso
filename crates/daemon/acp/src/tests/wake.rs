//! The editor's prompt wakes a thread whose Daemon the user stopped (`miso stop`): what a reconnect
//! after a drop restores and holds, a wake does too.

use agent_client_protocol::v1::schema::StopReason;

use super::harness::{Prompted, Stored, eventually};
use super::open::{Open, start_reply};
use super::reopen::*;
use miso_client::{OpenStart, ServerMessage};
use miso_core::protocol::{Action, Rejection, Reply};
use miso_core::types::Session;

async fn ends_as_stopped(prompted: Prompted) {
    let error = prompted.answer().await.expect_err("the stop ends it");
    assert!(error.message.contains("daemon stopped"), "{error:?}");
}

/// The user stops the Daemon of `open`. The next one loads the Session as `stored`, in `code`.
/// The prompt the stop ends says that the thread has taken the notice.
async fn stop(open: &mut Open, stored: Session) {
    let dead = open.editor.prompt(&open.id, "dead");
    assert_eq!(open.conn.next_prompt().1, "dead");
    stop_during(open, stored, dead).await;
}

/// As `stop`, for a thread that `prompted` is waiting on.
async fn stop_during(open: &mut Open, stored: Session, prompted: Prompted) {
    open._daemon.store(vec![Stored {
        session: stored,
        children: Vec::new(),
    }]);
    open._daemon.show(in_mode("code"));
    open.conn.send(&ServerMessage::DaemonStopped);
    ends_as_stopped(prompted).await;
    open.conn.hang_up();
}

/// Sends `text`, which wakes the thread onto a new connection.
fn wake(open: &mut Open, text: &str) -> Prompted {
    let prompted = open.editor.prompt(&open.id, text);
    open.conn = open._daemon.seated();
    prompted
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_restores_the_mode_before_it_sends_the_prompt() {
    let (mut open, planned) = planning().await;
    stop(&mut open, planned).await;

    let _prompted = wake(&mut open, "go on");

    let calls = open.conn.calls();
    let (request, action) = next_of(&calls);
    assert_eq!(action, set_mode("plan"));
    nothing_is_sent(&calls);
    open.conn.reply(request, accepted());
    assert!(submits(&next_of(&calls).1, "go on"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_gives_a_thread_with_no_turns_its_id_and_model_back() {
    let mut open = thread(&["code"]).await;
    let id = open.conn.session().id();
    let picked = on_model(open.conn.session(), other_model());
    now(&mut open, picked, "code");
    let reloaded = on_model(&Session::empty_root(id), default_model());
    stop(&mut open, reloaded).await;

    let _prompted = wake(&mut open, "go on");

    assert_eq!(open.conn.opened_with.start, OpenStart::Empty { id });
    let (request, action) = open.conn.next_request();
    assert_eq!(action, Action::SetModel(other_model()));
    open.conn.reply(request, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_refused_on_a_wake_ends_the_prompt_unsent_and_the_next_is_sent() {
    let (mut open, planned) = planning().await;
    stop(&mut open, planned).await;
    let prompted = wake(&mut open, "go on");
    let (request, _) = open.conn.next_request();

    let reason = Rejection::UnknownMode("plan".into());
    open.conn.reply(request, Reply::Rejected { reason });

    let error = prompted.answer().await.expect_err("it was not sent");
    assert!(error.to_string().contains("was not sent"), "{error:?}");
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_a_wake_ends_the_prompt_which_is_never_sent() {
    let mut open = thread(&["code"]).await;
    let session = with_a_turn_in(open.conn.session(), "code");
    now(&mut open, session.clone(), "code");
    stop(&mut open, session).await;
    open._daemon.away(true);
    let prompted = open.editor.prompt(&open.id, "never sent");
    eventually("the thread to try", || open._daemon.turned_away() > 0).await;

    open.editor.cancel(&open.id);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
    back(&mut open);
    nothing_is_restored(&mut open);
}

/// The next Daemon puts the prompt the stop cut off back and sends it, which the Cancel is for: the
/// thread has no prompt of its own open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_a_wake_stops_the_work_the_next_daemon_continues() {
    let idle = with_a_turn_in(&on_model(&Session::default(), default_model()), "code");
    let cut_off = queued(&idle, "cut off");
    let turn = cut_off.turns().last().unwrap().id();
    let cut_off = changed(&cut_off, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    let mut open = thread_of(idle, &["code"]).await;
    stop(&mut open, cut_off).await;
    open._daemon.away(true);
    let prompted = open.editor.prompt(&open.id, "never sent");
    eventually("the thread to try", || open._daemon.turned_away() > 0).await;
    open.editor.cancel(&open.id);
    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);

    back(&mut open);

    let (_, stopped) = open.conn.next_cancel();
    assert_eq!(stopped, turn);
}

/// The stop cut the work off before the Cancel took effect, and the next Daemon continues it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_the_stop_left_unanswered_is_sent_ahead_of_the_prompt_that_wakes() {
    let idle = on_model(&Session::default(), default_model());
    let working = changed(&with_a_turn_in(&idle, "code"), start_reply);
    let mut open = thread_of(working.clone(), &["code"]).await;
    let running = open.editor.prompt(&open.id, "queued");
    assert_eq!(open.conn.next_prompt().1, "queued");
    open.editor.cancel(&open.id);
    let cancel = open.conn.next_cancel();
    stop_during(&mut open, working, running).await;

    let _prompted = wake(&mut open, "go on");

    assert_eq!(open.conn.next_cancel(), cancel);
    assert_eq!(open.conn.next_prompt().1, "go on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_a_prompt_held_over_a_restore_and_the_next_wake_restores_again() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned.clone(), "code");
    assert_eq!(open.conn.next_request().1, set_mode("plan"));
    let held = open.editor.prompt(&open.id, "held");
    // Give the thread the prompt before the stop, so that it is held rather than new.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    stop_during(&mut open, planned, held).await;

    let _prompted = wake(&mut open, "go on");

    let (request, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(request, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_before_a_wake_has_restored_the_mode_keeps_the_prompt() {
    let (mut open, planned) = planning().await;
    stop(&mut open, planned.clone()).await;
    let _prompted = wake(&mut open, "go on");
    assert_eq!(open.conn.next_request().1, set_mode("plan"));

    restart(&mut open, planned, "code");

    let (request, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(request, accepted());
    assert_eq!(open.conn.next_prompt().1, "go on");
}

/// A Daemon the user stops while the thread connects to it says so, and the thread starts no
/// other, whether a drop or a prompt made it connect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_heard_while_connecting_ends_the_prompt_and_the_next_wakes() {
    let mut open = thread(&["code"]).await;
    let session = with_a_turn_in(open.conn.session(), "code");
    now(&mut open, session.clone(), "code");
    open._daemon.store(vec![Stored {
        session,
        children: Vec::new(),
    }]);
    let running = open.editor.prompt(&open.id, "cut off");
    assert_eq!(open.conn.next_prompt().1, "cut off");

    open._daemon.stops_at_the_next_client();
    open.conn.hang_up();
    ends_as_stopped(running).await;

    open._daemon.stops_at_the_next_client();
    ends_as_stopped(open.editor.prompt(&open.id, "too early")).await;

    assert!(open._daemon.none_seated(), "no Daemon was started again");
    let _prompted = wake(&mut open, "go on");
    assert_eq!(open.conn.next_prompt().1, "go on");
}
