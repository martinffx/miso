//! One reply per request id: a retry, a `/new` or a later failing batch never changes what the
//! writer's ack says about a request.

use super::*;
use crate::agent::protocol::{Reply, ReplySender};
use crate::session_store::log::LogError;
use std::os::unix::fs::PermissionsExt;

fn add_turn_request(live: &mut LiveSession, text: &str) -> tokio::sync::oneshot::Receiver<Reply> {
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(Uuid::new_v4(), reply));
    live.change(|draft| add_finished_user_turn(draft, text));
    live.finish_request();
    replied
}

#[tokio::test]
async fn a_retry_before_the_ack_gets_the_same_reply_as_the_original() {
    let (_dir, mut live, _view) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let pause = live.log_for_test().pause_writer_for_test();
    let request_id = Uuid::new_v4();
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "two"));
    live.finish_request();

    let (retry, retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry), "a retry is not run");
    assert_eq!(live.reply_for(request_id), None, "no provisional reply");
    drop(pause);

    let original = replied.await.unwrap();
    assert!(matches!(original, Reply::Accepted { .. }), "{original:?}");
    assert_eq!(retried.await.unwrap(), original);
    assert_eq!(live.reply_for(request_id), Some(original));
}

#[tokio::test]
async fn a_retry_before_a_failing_ack_is_failed_like_the_original() {
    let (_dir, mut live, _view) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let pause = live.log_for_test().pause_writer_for_test();
    live.log_for_test().fail_write_after_for_test(0);
    let request_id = Uuid::new_v4();
    let (reply, replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "two"));
    live.finish_request();
    let (retry, retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry));
    drop(pause);

    let original = replied.await.unwrap();
    assert!(matches!(original, Reply::Failed { .. }), "{original:?}");
    assert_eq!(retried.await.unwrap(), original);
    assert_eq!(live.reply_for(request_id), Some(original));
}

#[tokio::test]
async fn a_request_settled_right_before_new_is_accepted() {
    let (_dir, mut live, _view) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let pause = live.log_for_test().pause_writer_for_test();
    let replied = add_turn_request(&mut live, "two");
    // The writer is released only while the old log is being closed.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(pause);
    });

    live.begin_new_session(CallSettings::default()).await;

    let reply = replied.await.unwrap();
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
}

#[tokio::test]
async fn an_earlier_synced_request_is_not_failed_by_a_later_failing_batch() {
    let (_dir, mut live, _view) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    // Both requests reach the writer in one drain cycle; its second write fails.
    let pause = live.log_for_test().pause_writer_for_test();
    live.log_for_test().fail_write_after_for_test(1);
    let earlier = add_turn_request(&mut live, "two");
    let later = add_turn_request(&mut live, "three");
    drop(pause);

    let earlier = earlier.await.unwrap();
    assert!(matches!(earlier, Reply::Accepted { .. }), "{earlier:?}");
    let later = later.await.unwrap();
    assert!(matches!(later, Reply::Failed { .. }), "{later:?}");
}

#[tokio::test]
async fn a_batch_that_fails_to_serialise_is_final_for_the_log() {
    let (_dir, mut live, view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let lines = log_lines(&store, id).len();
    live.log_for_test().fail_next_serialize_for_test();

    live.change(|draft| add_finished_user_turn(draft, "two"));
    let error = view.observe().live().error().cloned().expect("reported");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
    live.change(|draft| draft.emit(crate::agent::types::LiveChange::Error(None)));
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "three");
    assert!(matches!(live.commit(draft), Err(LogError::Poisoned)));
    assert!(live.flush().await.is_err(), "the writer failed");

    assert_eq!(log_lines(&store, id).len(), lines, "nothing was appended");
}

#[tokio::test]
async fn a_log_that_cannot_be_removed_is_not_reopened_by_a_later_commit() {
    let (_dir, mut live, _view) = new_live();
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
    let (_dir, mut live, _view) = new_live();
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

#[tokio::test]
async fn a_write_failure_in_the_new_session_after_new_is_reported_again() {
    let (_dir, mut live, view) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "two"));
    assert!(live.flush().await.is_err(), "the writer failed");
    live.change(|draft| add_finished_user_turn(draft, "three"));
    assert!(view.observe().live().error().is_some());

    live.begin_new_session(CallSettings::default()).await;
    assert!(view.observe().live().error().is_none());
    crate::session_store::log::fail_next_write_on_open_for_test();
    live.change(|draft| add_finished_user_turn(draft, "fresh"));
    assert!(live.flush().await.is_err(), "the writer failed");
    live.change(|draft| add_finished_user_turn(draft, "again"));

    assert!(
        view.observe().live().error().is_some(),
        "the new Session's failure is shown"
    );
}
