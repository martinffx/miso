//! What a thread holds while a restore or a held pick is unanswered: a prompt whose Mode or Model
//! cannot be restored is not sent, and nothing overtakes a pick of a Model.

use agent_client_protocol::v1::schema::StopReason;

use super::harness::{Prompted, Stored};
use super::open::Open;
use super::reopen::*;
use miso_core::protocol::{Action, Rejection, Reply};
use miso_core::types::Session;

const MODE_LOST: &str = "Mode 'plan' could not be restored, so this prompt was not sent; \
                         check the thread's Mode and send it again";
const MODEL_LOST: &str = "Model 'openai/gpt-other' could not be restored, so this prompt was not \
                          sent; check the thread's Model and send it again";

async fn fails_with(prompted: Prompted, why: &str) {
    let error = prompted.answer().await.expect_err("it was not sent");
    assert!(error.to_string().contains(why), "{error:?}");
}

/// The Daemon of `open`, which offers `modes`, goes away and turns the thread away.
async fn gone(open: &mut Open, stored: Session) {
    open._daemon.store(vec![Stored {
        session: stored,
        children: Vec::new(),
    }]);
    open._daemon.show(in_mode("code"));
    open._daemon.away(true);
    open.conn.hang_up();
    eventually_away(open).await;
}

async fn eventually_away(open: &Open) {
    super::harness::eventually("the thread to try again", || open._daemon.turned_away() > 0).await;
}

fn refused(mode: &str) -> Reply {
    let reason = Rejection::UnknownMode(mode.into());
    Reply::Rejected { reason }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_mode_fails_the_held_prompt_and_sends_the_next() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned, "code");
    let (request, _) = open.conn.next_request();
    let prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    open.conn.reply(request, refused("plan"));

    fails_with(prompted, MODE_LOST).await;
    nothing_is_restored(&mut open);
}

/// Whether or not another Mode stands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_mode_fails_the_held_prompt_and_sends_the_next() {
    for stands in ["code", "review"] {
        let mut open = thread(&["code", "review"]).await;
        let session = open.conn.session().clone();
        now(&mut open, session.clone(), "plan");
        gone(&mut open, session).await;
        open._daemon.show(in_mode(stands));
        let prompted = open.editor.prompt(&open.id, "go on");

        back(&mut open);

        fails_with(prompted, MODE_LOST).await;
        nothing_is_restored(&mut open);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_model_fails_the_held_prompt_and_sends_the_next() {
    let (mut open, id) = picked().await;
    let reloaded = on_model(&Session::empty_root(id), default_model());
    restart(&mut open, reloaded, "code");
    let (request, action) = open.conn.next_request();
    assert_eq!(action, Action::SetModel(other_model()));
    let prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let reason = Rejection::SwitchFailed("signed out".into());
    open.conn.reply(request, Reply::Rejected { reason });

    fails_with(prompted, MODEL_LOST).await;
    nothing_is_restored(&mut open);
}

/// A thread with no turns whose Model is not the configured one, and its id.
async fn picked() -> (Open, uuid::Uuid) {
    let mut open = thread(&["code"]).await;
    let id = open.conn.session().id();
    let session = on_model(open.conn.session(), other_model());
    now(&mut open, session, "code");
    (open, id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_behind_a_held_pick_of_the_lost_mode_is_kept() {
    let (mut open, planned) = planning().await;
    gone(&mut open, planned).await;
    let first = open.editor.prompt(&open.id, "before the pick");
    let _changed = open.editor.set_option(&open.id, "mode", "code");
    let _kept = open.editor.prompt(&open.id, "after the pick");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    back(&mut open);
    let (request, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(request, refused("plan"));

    fails_with(first, MODE_LOST).await;
    assert_eq!(open.conn.next_request().1, set_mode("code"));
    assert_eq!(open.conn.next_prompt().1, "after the pick");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_behind_a_held_pick_of_a_missing_mode_is_not_kept() {
    let mut open = thread(&["code"]).await;
    let session = open.conn.session().clone();
    now(&mut open, session.clone(), "plan");
    gone(&mut open, session).await;
    let _changed = open.editor.set_option(&open.id, "mode", "plan");
    let prompted = open.editor.prompt(&open.id, "after the pick");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    back(&mut open);

    fails_with(prompted, MODE_LOST).await;
}

/// A prompt that overtook a switch of provider would be refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_held_behind_a_pick_of_a_model_waits_for_its_reply() {
    let (mut open, _) = waiting().await;
    let _changed = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    let _prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    back(&mut open);
    let calls = open.conn.calls();
    let (request, action) = next_of(&calls);
    assert_eq!(action, Action::SetModel(other_model()));
    nothing_is_sent(&calls);
    open.conn.reply(request, accepted());

    assert!(submits(&next_of(&calls).1, "go on"));
}

/// The Daemon abandons a switch on a Cancel; without one the next prompt could be refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_held_pick_of_a_model_cancels_the_switch() {
    let (mut open, _) = waiting().await;
    let _changed = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    let prompted = open.editor.prompt(&open.id, "never sent");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    assert_eq!(open.conn.next_request().1, Action::SetModel(other_model()));

    open.editor.cancel(&open.id);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
    open.conn.next_cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_the_model_is_restored_cancels_the_switch() {
    let (mut open, id) = picked().await;
    let reloaded = on_model(&Session::empty_root(id), default_model());
    restart(&mut open, reloaded, "code");
    open.conn.next_request();

    open.editor.cancel(&open.id);

    assert!(open.conn.next_cancel().1.is_nil());
    nothing_is_restored(&mut open);
}
