//! One reply per request id: a retry or a later failing batch never changes what the
//! writer's ack says about a request.

use super::*;
use crate::session_store::log::LogError;
use miso_core::protocol::{Outcome, Reply, ReplySender};
use miso_core::types::event::Rejection;
use std::os::unix::fs::PermissionsExt;

/// How long a reply or a watcher wake is given before the wait is called a hang.
const WAIT: tokio::time::Duration = tokio::time::Duration::from_secs(5);

/// The reply a request's channel carries; panics rather than hangs if none arrives.
async fn await_reply(replied: tokio::sync::oneshot::Receiver<Reply>) -> Reply {
    tokio::time::timeout(WAIT, replied)
        .await
        .expect("the reply arrives")
        .expect("the reply channel is open")
}

/// Waits for the writer's background failure report; panics rather than hangs if it never comes.
async fn await_changed(watcher: &mut tokio::sync::watch::Receiver<Option<(u64, Uuid, String)>>) {
    tokio::time::timeout(WAIT, watcher.changed())
        .await
        .expect("the writer reported its failure")
        .expect("the failure channel is open");
}

fn add_turn_request(live: &mut LiveSession, text: &str) -> tokio::sync::oneshot::Receiver<Reply> {
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(Uuid::new_v4(), reply));
    live.change(|draft| add_finished_user_turn(draft, text));
    live.finish_request();
    replied
}

#[tokio::test]
async fn the_reply_is_sent_once_the_batch_is_appended_and_a_retry_gets_it_without_acting() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let pause = live.log_for_test().pause_writer_for_test();
    let request_id = Uuid::new_v4();
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "two"));
    live.finish_request();

    // The writer is still paused: the reply does not wait for it.
    let original = await_reply(replied).await;
    assert!(matches!(original, Reply::Accepted { .. }), "{original:?}");
    let (retry, retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry), "a retry is not run");
    assert_eq!(await_reply(retried).await, original);
    assert_eq!(live.settled_reply(request_id), Some(original));
    drop(pause);
}

#[tokio::test]
async fn a_write_that_fails_after_the_append_leaves_the_reply_accepted_and_the_next_request_failed()
{
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    live.log_for_test().fail_write_after_for_test(0);
    let first = add_turn_request(&mut live, "two");
    assert!(live.flush().await.is_err(), "the writer failed");
    let first = await_reply(first).await;
    assert!(matches!(first, Reply::Accepted { .. }), "{first:?}");

    let next = add_turn_request(&mut live, "three");
    let next = await_reply(next).await;
    assert!(matches!(next, Reply::Failed { .. }), "{next:?}");
    let error = live.session().live().error().cloned().expect("reported");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
}

#[tokio::test]
async fn a_background_write_failure_is_reported_without_a_further_append() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let lines = log_lines(&store, id).len();
    live.log_for_test().fail_write_after_for_test(0);
    // Taken before the failure: a clone starts having seen the current value.
    let mut watcher = live.failure_watcher();

    // The reply is sent when the batch is enqueued; nothing has observed the write yet.
    let replied = add_turn_request(&mut live, "two");
    let reply = await_reply(replied).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    assert!(live.session().live().error().is_none());

    // The background write fails.
    assert!(live.flush().await.is_err(), "the writer failed");
    await_changed(&mut watcher).await;
    let (generation, failed_session, message) = watcher
        .borrow_and_update()
        .clone()
        .expect("the writer reported its failure");
    assert_eq!(failed_session, id);
    live.report_background_write_failure(generation, &message);

    let error = live.session().live().error().cloned().expect("reported");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
    assert_eq!(
        log_lines(&store, id).len(),
        lines,
        "the failure is reported without a further append"
    );
}

/// A failure already in the watch when the loop subscribes must not be missed: the receiver is
/// marked changed, so `drive_loop`'s first select reports it.
#[tokio::test]
async fn a_failure_published_before_a_watcher_subscribes_is_reported() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "two"));
    assert!(live.flush().await.is_err(), "the writer failed");

    // Taken after the failure landed, as `drive_loop` subscribes after the startup commits.
    let mut watcher = live.failure_watcher();
    await_changed(&mut watcher).await;
    let (_generation, failed_session, _) = watcher
        .borrow_and_update()
        .clone()
        .expect("the writer reported its failure");
    assert_eq!(failed_session, id);
}

#[tokio::test]
async fn a_refusal_on_a_log_that_can_no_longer_be_written_is_still_rejected() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "two"));
    assert!(live.flush().await.is_err(), "the writer failed");

    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(Uuid::new_v4(), reply));
    live.record_rejection(Rejection::NotIdle);
    live.finish_request();
    assert_eq!(
        await_reply(replied).await,
        Reply::Rejected {
            reason: Rejection::NotIdle
        }
    );
}

#[tokio::test]
async fn a_batch_that_fails_to_serialise_is_final_for_the_log() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let lines = log_lines(&store, id).len();
    live.log_for_test().fail_next_serialize_for_test();

    live.change(|draft| add_finished_user_turn(draft, "two"));
    let error = live.session().live().error().cloned().expect("reported");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
    live.change(|draft| draft.emit(miso_core::types::LiveChange::Error(None)));
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "three");
    assert!(matches!(live.commit(draft), Err(LogError::Poisoned)));
    assert!(live.flush().await.is_err(), "the writer failed");

    assert_eq!(log_lines(&store, id).len(), lines, "nothing was appended");
}

#[tokio::test]
async fn a_log_that_cannot_be_removed_is_not_reopened_by_a_later_commit() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let lines = log_lines(&store, id).len();
    let kept = live.session().clone();
    // A root with no turns has no log: the next commit removes it, and the removal fails.
    live.edit_for_test(|session| *session = Session::default());
    let dir = store.log_path(id).parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mut draft = live.draft();
    draft.set_model("openai/a/b".parse().unwrap());
    let removed = live.commit(draft);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(removed, Err(LogError::Io(_))), "{removed:?}");

    live.edit_for_test(|session| *session = kept.clone());
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "two");
    assert!(matches!(live.commit(draft), Err(LogError::Poisoned)));
    assert_eq!(log_lines(&store, id).len(), lines, "nothing was appended");
}

#[test]
fn a_new_log_refuses_a_file_that_already_holds_lines() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    seed(&store, live.session());
    let before = log_lines(&store, id).len();
    let bytes = std::fs::read(store.log_path(id)).unwrap();

    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "one");
    assert!(matches!(live.commit(draft), Err(LogError::Exists(_))));
    assert_eq!(log_lines(&store, id).len(), before);

    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "two");
    assert!(live.commit(draft).is_err());
    assert_eq!(log_lines(&store, id).len(), before);
    assert_eq!(std::fs::read(store.log_path(id)).unwrap(), bytes);
}

/// Rejects a root's only turn and acknowledges its restoration, which deletes the log. Returns
/// the id and reply of the request that made the turn, answered while the log still existed.
async fn answer_a_request_then_delete_its_log(live: &mut LiveSession) -> (Uuid, Reply) {
    let request_id = Uuid::new_v4();
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    let turn = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    live.record_outcome(Outcome::UserTurn);
    live.finish_request();
    live.change(|draft| draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap());
    let id = live.session().id();
    live.acknowledge_restorations(id, &[turn]).await.unwrap();
    assert!(!live.store().log_path(id).exists(), "the log is deleted");
    (request_id, await_reply(replied).await)
}

#[tokio::test]
async fn a_retry_of_a_request_whose_log_was_deleted_names_no_line_of_the_next_log() {
    let (_dir, mut live) = new_live();
    let (request_id, original) = answer_a_request_then_delete_its_log(&mut live).await;
    let Reply::Accepted { seqs, outcome } = original else {
        panic!("{original:?}");
    };
    assert!(!seqs.is_empty());
    live.change(|draft| add_finished_user_turn(draft, "again"));
    let turns = live.session().turns().len();

    let (retry, retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry), "a retry is not run");

    let retried = await_reply(retried).await;
    let Reply::Accepted {
        seqs: retried_seqs,
        outcome: retried_outcome,
    } = retried
    else {
        panic!("{retried:?}");
    };
    assert!(retried_seqs.is_empty(), "{retried_seqs:?}");
    assert_eq!(outcome, Some(Outcome::UserTurn));
    assert_eq!(retried_outcome, outcome);
    assert_eq!(live.session().turns().len(), turns);
}

#[tokio::test]
async fn a_retry_still_names_its_lines_when_the_log_could_not_be_removed() {
    let (_dir, mut live) = new_live();
    let request_id = Uuid::new_v4();
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.finish_request();
    let original = await_reply(replied).await;
    live.flush().await.unwrap();
    live.edit_for_test(|session| *session = Session::default());
    let path = live.store().log_path(live.session().id());
    let dir = path.parent().unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mut draft = live.draft();
    draft.set_model("openai/a/b".parse().unwrap());
    let removed = live.commit(draft);
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(removed, Err(LogError::Io(_))), "{removed:?}");

    let (retry, retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry), "a retry is not run");

    assert_eq!(await_reply(retried).await, original);
}

#[tokio::test]
async fn only_the_open_logs_background_failure_marks_the_session_unsaved() {
    let (_dir, mut live) = new_live();
    answer_a_request_then_delete_its_log(&mut live).await;
    let deleted = 1;

    live.report_background_write_failure(deleted, "late");
    assert!(live.session().live().error().is_none(), "no log is open");

    live.change(|draft| add_finished_user_turn(draft, "again"));
    live.report_background_write_failure(deleted, "late");
    assert!(
        live.session().live().error().is_none(),
        "a newer log is open"
    );

    let mut watcher = live.failure_watcher();
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "lost"));
    assert!(live.flush().await.is_err(), "the writer failed");
    await_changed(&mut watcher).await;
    let (generation, _, message) = watcher.borrow_and_update().clone().unwrap();
    live.report_background_write_failure(generation, &message);
    assert!(live.session().live().error().is_some());
}

/// The error is told once per log, not once per Session.
#[tokio::test]
async fn a_failure_is_told_again_for_the_log_that_follows_a_deleted_one() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let turn = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    live.change(|draft| draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap());
    live.report_background_write_failure(1, "first");
    assert!(live.session().live().error().is_some());
    live.acknowledge_restorations(id, &[turn]).await.unwrap();
    live.change(|draft| draft.emit(miso_core::types::LiveChange::Error(None)));

    live.change(|draft| add_finished_user_turn(draft, "again"));
    live.report_background_write_failure(2, "second");

    assert!(live.session().live().error().is_some());
}
