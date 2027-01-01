//! What a thread holds while a restore or a held pick is unanswered: a prompt is sent only once
//! every restore or pick of a Mode or Model ahead of it is accepted, and only into the Mode and
//! Model the editor showed or picked.

use std::sync::Arc;

use agent_client_protocol::v1::schema::StopReason;

use super::harness::{Prompted, Stored};
use super::open::{Open, start_reply};
use super::reopen::*;
use miso_core::config::ModelId;
use miso_core::protocol::{Action, Rejection, Reply};
use miso_core::types::{LiveChange, Session};

const MODE_LOST: &str = "Mode 'plan' could not be restored, so this prompt was not sent; \
                         check the thread's Mode and send it again";
const MODEL_LOST: &str = "Model 'openai/gpt-other' could not be restored, so this prompt was not \
                          sent; check the thread's Model and send it again";
const MODE_UNCHANGED: &str = "Mode could not be changed, so this prompt was not sent; check \
                              the thread's Mode and send it again";
const MODEL_UNCHANGED: &str = "Model could not be changed, so this prompt was not sent; check \
                               the thread's Model and send it again";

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
    let (pick, action) = open.conn.next_request();
    assert_eq!(action, set_mode("code"));
    open.conn.reply(pick, accepted());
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
    let (pick, action) = open.conn.next_request();
    assert_eq!(action, set_mode("plan"));
    open.conn.reply(pick, refused("plan"));

    fails_with(prompted, MODE_UNCHANGED).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_pick_of_a_mode_fails_the_prompt_behind_it() {
    let (mut open, _) = waiting().await;
    let _changed = open.editor.set_option(&open.id, "mode", "plan");
    let prompted = open.editor.prompt(&open.id, "only in plan");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    let calls = open.conn.calls();
    let (pick, action) = next_of(&calls);
    assert_eq!(action, set_mode("plan"));
    nothing_is_sent(&calls);

    open.conn.reply(pick, refused("plan"));

    fails_with(prompted, MODE_UNCHANGED).await;
    nothing_is_sent(&calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_pick_of_a_model_fails_the_prompt_behind_it() {
    let (mut open, _) = waiting().await;
    let _changed = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    let prompted = open.editor.prompt(&open.id, "only on the other");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    let calls = open.conn.calls();
    let (pick, _) = next_of(&calls);

    open.conn.reply(pick, switch_failed());

    fails_with(prompted, MODEL_UNCHANGED).await;
    nothing_is_sent(&calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_behind_a_second_pick_waits_for_it_when_the_first_is_refused() {
    let (mut open, _) = waiting().await;
    let _first_pick = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    let first = open.editor.prompt(&open.id, "on the other");
    let _second_pick = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-third");
    let _second = open.editor.prompt(&open.id, "on the third");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    let calls = open.conn.calls();
    let (pick, _) = next_of(&calls);

    open.conn.reply(pick, switch_failed());

    fails_with(first, MODEL_UNCHANGED).await;
    let (pick, action) = next_of(&calls);
    assert_eq!(action, Action::SetModel(third_model()));
    nothing_is_sent(&calls);
    open.conn.reply(pick, accepted());
    assert!(submits(&next_of(&calls).1, "on the third"));
}

/// The reply to the pick is lost with the connection, so it may not have been applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_drop_during_a_held_pick_fails_the_prompt_behind_it() {
    let (mut open, _) = waiting().await;
    let changed = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    let prompted = open.editor.prompt(&open.id, "only on the other");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    assert_eq!(open.conn.next_request().1, Action::SetModel(other_model()));

    open.conn.hang_up();
    open.conn = open._daemon.seated();

    changed.answer().await.expect_err("its reply was lost");
    fails_with(prompted, MODEL_UNCHANGED).await;
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_another_client_set_meanwhile_fails_the_held_prompt() {
    let mut open = thread(&["code", "plan", "review"]).await;
    let planned = with_a_turn_in(open.conn.session(), "plan");
    now(&mut open, planned.clone(), "plan");
    let since = changed(&planned, |draft| {
        draft.apply_certain_decider(|s| s.record_mode("review"));
    });
    gone(&mut open, since).await;
    open._daemon.show(in_mode("review"));
    let prompted = open.editor.prompt(&open.id, "only in plan");

    back(&mut open);

    fails_with(prompted, MODE_LOST).await;
    nothing_is_restored(&mut open);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_another_client_set_meanwhile_fails_the_held_prompt() {
    // A Session with a turn, then one with none.
    let mut open = thread(&["code"]).await;
    let session = with_a_turn_in(open.conn.session(), "code");
    now(&mut open, session.clone(), "code");
    let why = MODEL_LOST.replace("openai/gpt-other", &default_model().to_string());
    model_moved(open, on_model(&session, third_model()), &why).await;

    let (open, id) = picked().await;
    let since = on_model(&Session::empty_root(id), third_model());
    model_moved(open, since, MODEL_LOST).await;
}

/// `open` loses its Daemon, which comes back with `since`, and a prompt held meanwhile fails.
async fn model_moved(mut open: Open, since: Session, why: &str) {
    gone(&mut open, since).await;
    let prompted = open.editor.prompt(&open.id, "only on that Model");

    back(&mut open);

    fails_with(prompted, why).await;
    nothing_is_restored(&mut open);
}

/// The ordinary restart mid-answer: the loop has not yet said that it goes on in its Mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_held_over_continued_work_with_no_mode_yet_is_sent() {
    let mut open = thread(&["code", "plan"]).await;
    let working = changed(&with_a_turn_in(open.conn.session(), "plan"), start_reply);
    now(&mut open, working.clone(), "plan");
    gone(&mut open, working).await;
    open._daemon
        .show(vec![LiveChange::Config(Arc::new(config()))]);
    let _prompted = open.editor.prompt(&open.id, "go on");

    back(&mut open);

    assert_eq!(open.conn.next_prompt().1, "go on");
}

fn third_model() -> ModelId {
    "openai/gpt-third".parse().unwrap()
}

fn switch_failed() -> Reply {
    let reason = Rejection::SwitchFailed("signed out".into());
    Reply::Rejected { reason }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_change_of_an_option_is_answered_as_the_daemon_answers_it() {
    for accept in [true, false] {
        let (mut open, _) = waiting().await;
        let changed = open.editor.set_option(&open.id, "mode", "plan");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        back(&mut open);
        let (pick, action) = open.conn.next_request();
        assert_eq!(action, set_mode("plan"));

        open.conn
            .reply(pick, if accept { accepted() } else { refused("plan") });

        assert_eq!(changed.answer().await.is_ok(), accept);
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_held_pick_of_a_mode_ends_the_wait_for_it() {
    let (mut open, _) = waiting().await;
    let _changed = open.editor.set_option(&open.id, "mode", "plan");
    let prompted = open.editor.prompt(&open.id, "never sent");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);
    assert_eq!(open.conn.next_request().1, set_mode("plan"));

    open.editor.cancel(&open.id);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
    nothing_is_restored(&mut open);
}

/// The Stop gave the restore up, so its refusal says nothing about a prompt sent after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_refused_after_a_stop_ends_no_later_prompt() {
    let (mut open, planned) = planning().await;
    restart(&mut open, planned, "code");
    let calls = open.conn.calls();
    let (restore, action) = next_of(&calls);
    assert_eq!(action, set_mode("plan"));
    let _changed = open
        .editor
        .set_option(&open.id, "model", "openai/gpt-other");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    open.editor.cancel(&open.id);
    let (pick, action) = next_of(&calls);
    assert_eq!(action, Action::SetModel(other_model()));
    let _prompted = open.editor.prompt(&open.id, "go on");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    open.conn.reply(restore, refused("plan"));
    open.conn.reply(pick, accepted());

    assert!(submits(&next_of(&calls).1, "go on"));
}
