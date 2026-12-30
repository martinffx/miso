use super::*;
use crate::session_store::log::{LogError, SessionLog};
use miso_core::types::event::SessionEvent;

fn jsonl_files(store: &SessionStore) -> Vec<PathBuf> {
    let dir = store
        .session_path(Uuid::nil())
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_turns_settled_changes_appear_as_lines_in_order_and_a_reopen_replays_them() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();

    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.change(|draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        let delta = draft.session().response_text_delta("answer").unwrap();
        draft.stream(&delta).unwrap();
        draft
            .apply_decider(|s| s.finalize_assistant_turn())
            .unwrap();
    });
    let published = live.session().durable_value().unwrap();
    drop(live);

    let lines = log_lines(&store, id);
    assert!(
        matches!(lines[0].event, SessionEvent::Created { .. }),
        "the log starts with Created: {:?}",
        lines[0].event
    );
    let seqs: Vec<_> = lines.iter().map(|line| line.seq).collect();
    assert_eq!(seqs, (1..=lines.len() as u64).collect::<Vec<_>>());
    assert_eq!(
        lines.iter().filter(|line| line.end).count(),
        2,
        "each commit ends on its last line"
    );
    let live = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    assert_eq!(live.session().durable_value().unwrap(), published);
}

#[tokio::test]
async fn one_request_with_chained_steps_publishes_once() {
    let (_dir, mut live) = new_live();
    let mut follower = Follower::attach(&live).await;

    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "one");
    add_finished_user_turn(&mut draft, "two");
    draft.set_model("openai/a/b".parse().unwrap());
    live.commit(draft).unwrap();

    let sent = follower.catch_up();
    assert!(
        matches!(sent.as_slice(), [SessionUpdate::Committed(_)]),
        "{sent:?}"
    );
    assert!(follower.catch_up().is_empty());
    assert_eq!(follower.session().turns(), live.session().turns());
    assert_eq!(live.session().turns().len(), 2);
    live.flush().await.unwrap();
    let lines = log_lines(live.store(), live.session().id());
    assert_eq!(
        lines.iter().filter(|line| line.end).count(),
        1,
        "one batch is one commit"
    );
    assert!(lines.last().unwrap().end);
}

#[tokio::test]
async fn a_commit_with_nothing_to_change_publishes_and_writes_nothing() {
    let (_dir, mut live) = new_live();
    // A root with no turns has no log and no Feed: give it one.
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.flush().await.unwrap();
    let mut follower = Follower::attach(&live).await;
    let before = live.session().clone();
    let lines_before = log_lines(live.store(), before.id()).len();

    live.commit(live.draft()).unwrap();
    live.flush().await.unwrap();

    assert!(follower.catch_up().is_empty());
    assert!(before.same(live.session()));
    assert_eq!(log_lines(live.store(), before.id()).len(), lines_before);
}

#[test]
fn a_second_live_session_on_the_same_session_fails_locked() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = finalized_session("first");
    seed(&store, &root);
    let _first =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();

    let second = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id()));

    let Err(error) = second else {
        panic!("the second start must fail");
    };
    assert!(
        matches!(error, LiveSessionError::Locked { session_id } if session_id == root.id()),
        "{error:?}"
    );
    let startup = crate::startup::map_live_session_error(error);
    assert!(
        startup.to_string().contains(&format!(
            "Session {} is open in another Miso process",
            root.id()
        )),
        "{startup}"
    );
}

#[test]
fn a_session_that_never_commits_leaves_no_jsonl() {
    let (_dir, mut live) = new_live();
    live.change(|draft| draft.set_model("openai/a/b".parse().unwrap()));
    let store = live.store().clone();
    live.change(|draft| draft.live_mut().set_mode("plan"));
    drop(live);
    assert!(jsonl_files(&store).is_empty());
}

#[tokio::test]
async fn a_rejected_first_submission_once_acknowledged_leaves_no_jsonl() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    let turn = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    assert_eq!(jsonl_files(&store).len(), 1);

    live.change(|draft| draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap());
    live.flush().await.unwrap();
    assert_eq!(
        jsonl_files(&store).len(),
        1,
        "the restoration keeps the log until it is acknowledged"
    );
    live.acknowledge_restorations(id, &[turn]).await.unwrap();

    assert!(jsonl_files(&store).is_empty());
    assert!(store.latest().unwrap().is_none());
    // A later turn starts a log again for the same Session.
    live.change(|draft| add_finished_user_turn(draft, "again"));
    live.flush().await.unwrap();
    assert_eq!(store.latest().unwrap().unwrap().id(), id);
}

#[test]
fn a_rejected_only_commit_on_a_root_with_no_log_is_not_written() {
    let (_dir, mut live) = new_live();
    let mut draft = live.draft();
    draft
        .apply([SessionEvent::Rejected {
            reason: miso_core::types::event::Rejection::Blank,
        }])
        .unwrap();

    live.commit(draft).unwrap();

    assert!(jsonl_files(live.store()).is_empty());
}

#[test]
fn a_child_log_exists_before_start_child_returns() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);

    let live = LiveSession::start_child(store.clone(), child.clone()).unwrap();

    // Read while the writer is still live: the first line is already on disk.
    assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
    drop(live);
}

#[tokio::test]
async fn a_childs_outcome_is_on_disk_after_flush_and_before_the_parent_imports_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let mut live = LiveSession::start_child(store.clone(), child.clone()).unwrap();

    live.change(|draft| {
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap()
    });
    live.flush().await.unwrap();

    let on_disk = store.read_child(parent, child.id()).unwrap().session;
    assert!(on_disk.delegation().unwrap().is_settled());
}

#[tokio::test]
async fn close_syncs_the_last_commit_and_releases_the_logs_lock() {
    let (_dir, mut live) = new_live();
    let old = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "last words"));

    live.close().await.unwrap();

    // The log is synced and its lock released, so another writer can take it.
    let (reopened, session) =
        SessionLog::open_writer(&store.log_path(old), old, store.origin()).unwrap();
    assert_eq!(session.unwrap().turns().len(), 1);
    drop(reopened);
}

/// The close's result is the last changes' fate: a failed write leaves them unsaved, and the
/// caller is told rather than only a log line.
#[tokio::test]
async fn close_reports_the_failure_when_the_last_changes_did_not_reach_the_disk() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "kept in memory"));
    live.flush().await.unwrap();
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "never written"));
    // The batch was sent and failed; no commit observed it, so the writer's poison stands.
    live.flush().await.unwrap_err();

    let closed = live.close().await;

    assert!(matches!(closed, Err(LogError::Poisoned)), "{closed:?}");
    // The log holds the turn that reached it, not the one the failure kept in memory.
    let written = std::fs::read_to_string(store.log_path(id)).unwrap();
    assert!(written.contains("kept in memory"), "{written}");
    assert!(!written.contains("never written"), "{written}");
}

/// A root with no turns has nothing to save, and no log to flush: closing it saved everything.
#[tokio::test]
async fn close_of_a_turnless_root_with_no_log_saved_everything() {
    let (_dir, live) = new_live();

    assert!(live.close().await.is_ok());
}

/// A delete that leaves the root turnless with no log is the same empty root: nothing is lost.
#[tokio::test]
async fn close_after_the_log_of_a_turnless_root_was_deleted_saved_everything() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    // A rejected turn leaves restorations pending, which keeps its log; acknowledging them
    // removes the log with the last turn.
    let rejected = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("@missing.txt")))
            .unwrap()
    });
    live.flush().await.unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.reject_user_turn(rejected))
            .unwrap()
    });
    live.flush().await.unwrap();
    live.acknowledge_restorations(id, &[rejected])
        .await
        .unwrap();
    live.flush().await.unwrap();
    assert!(live.store().read(id).is_err(), "the log was deleted");

    assert!(live.close().await.is_ok());
}

/// The log never opened, so the changes are in memory only: the close says so rather than
/// reporting a save that never happened. A later commit that opens the log makes it saved.
#[tokio::test]
async fn close_reports_the_failure_when_the_log_never_opened_and_a_later_open_saves_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("state"), project());
    let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = live.session().id();
    // A directory where the log file belongs: its open fails, and the commit is kept in memory.
    let path = store.log_path(id);
    std::fs::create_dir_all(&path).unwrap();
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "kept in memory");
    assert!(live.commit(draft).is_err());

    // Once the obstruction is gone the next commit opens the log and writes everything.
    std::fs::remove_dir(&path).unwrap();
    live.change(|draft| add_finished_user_turn(draft, "written after all"));
    live.flush().await.unwrap();

    assert!(live.close().await.is_ok());
    let written = std::fs::read_to_string(store.log_path(id)).unwrap();
    assert!(written.contains("written after all"), "{written}");
}

/// The log's open was refused for good and nothing reopened it: the close reports it.
#[tokio::test]
async fn close_reports_the_failure_when_the_log_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().join("state"), project());
    let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = live.session().id();
    let path = store.log_path(id);
    std::fs::create_dir_all(&path).unwrap();
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "kept in memory");
    assert!(live.commit(draft).is_err());

    let closed = live.close().await;

    assert!(matches!(closed, Err(LogError::Unsaved)), "{closed:?}");
}

/// A stored Session opens its log at start, so a reopened Session's close found it open and
/// saved without needing a new commit.
#[tokio::test]
async fn close_of_a_reopened_session_found_its_log_open_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let mut first = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = first.session().id();
    first.change(|draft| add_finished_user_turn(draft, "saved before"));
    first.close().await.unwrap();

    let reopened = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(id)).unwrap();

    assert!(reopened.close().await.is_ok());
}

/// A root whose log path already holds a file that is not its own: the log is refused for good,
/// so the close reports the unsaved changes instead of an empty successful flush.
#[tokio::test]
async fn close_reports_the_failure_when_the_log_is_broken() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    // A log holding another Session is at this Session's path, so opening it is refused.
    let other = Session::default();
    crate::session_store::log::seed_log(&store, &other);
    let path = store.log_path(id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(store.log_path(other.id()), &path).unwrap();
    let mut draft = live.draft();
    add_finished_user_turn(&mut draft, "refused");
    assert!(matches!(live.commit(draft), Err(LogError::Exists(_))));

    let closed = live.close().await;

    assert!(matches!(closed, Err(LogError::Unsaved)), "{closed:?}");
}

#[tokio::test]
async fn a_crash_after_the_settled_lines_reopens_with_them_and_the_turn_continuing() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    // A turn whose tool call is open: the shape a kill -9 mid-turn leaves in the log.
    live.change(|draft| {
        add_finished_user_turn(draft, "first");
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        let call = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc_1", "call_1", "approval", "Need approval?")
            })
            .unwrap();
        draft
            .apply_decider(|s| {
                s.prepare_provider_tool(
                    call,
                    miso_core::tool::GateRequest::new(serde_json::json!({})),
                )
            })
            .unwrap();
        draft.apply_certain_decider(|s| s.await_tool_response());
    });
    live.flush().await.unwrap();
    // The disk image at the kill: the flushed log, copied to a store no dead process locked.
    let crashed = tempfile::tempdir().unwrap();
    let crashed_store = SessionStore::for_test(crashed.path().into(), project());
    let target = crashed_store.log_path(id);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::copy(live.store().log_path(id), &target).unwrap();
    drop(live);

    let live = LiveSession::start_mode(crashed_store, StartupSessionMode::Resume(id)).unwrap();

    let recovered = live.session().clone();
    assert_eq!(
        recovered.turns().len(),
        2,
        "the settled user turn and the assistant turn"
    );
    let assistant = recovered.turns()[1].as_assistant().unwrap();
    assert_eq!(assistant.status(), TurnStatus::AwaitingToolResponse);
}

#[test]
fn drop_syncs_the_last_commit_without_a_runtime() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.change(|draft| add_finished_user_turn(draft, "unsaved"));
    drop(live);
    let stored = store.read(id).unwrap().session;
    let Turn::User(user) = &*stored.turns()[0] else {
        panic!("expected a user turn")
    };
    assert_eq!(user.items().len(), 1);
}

#[tokio::test]
async fn streamed_text_is_published_but_never_written() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.change(|draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
    });
    live.flush().await.unwrap();
    let before = log_lines(live.store(), id).len();

    for _ in 0..10 {
        let delta = live.session().response_text_delta("delta ").unwrap();
        live.stream(delta).unwrap();
    }
    live.flush().await.unwrap();

    assert_eq!(log_lines(live.store(), id).len(), before);
    assert!(
        live.session().turns()[1]
            .as_assistant()
            .unwrap()
            .response_text()
            .starts_with("delta delta")
    );
}

#[tokio::test]
async fn a_flush_handle_flushes_after_the_live_session_moved_to_another_task() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    let handle = live.flush_handle();
    tokio::spawn(async move {
        live.change(|draft| add_finished_user_turn(draft, "moved"));
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    handle.flush().await.unwrap();
    assert_eq!(store.read(id).unwrap().session.turns().len(), 1);
}

#[tokio::test]
async fn the_first_failed_write_is_published_once_and_the_change_is_kept() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.flush().await.unwrap();
    let mut follower = Follower::attach(&live).await;
    live.log_for_test().fail_write_after_for_test(0);
    live.change(|draft| add_finished_user_turn(draft, "two"));
    assert!(live.flush().await.is_err(), "the writer failed");
    assert!(live.session().live().error().is_none());

    live.change(|draft| add_finished_user_turn(draft, "three"));

    let observed = live.session().clone();
    assert_eq!(observed.turns().len(), 3, "the change is kept");
    let error = observed.live().error().expect("the failure is recorded");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
    // After a failed write the Feed sends no further lines (miso-qk46.8.28); only the error reaches followers.
    let published = follower
        .session()
        .live()
        .error()
        .expect("the failure is published");
    assert_eq!(published.to_string(), error.to_string());

    live.change(|draft| draft.emit(miso_core::types::LiveChange::Error(None)));
    live.change(|draft| add_finished_user_turn(draft, "four"));
    assert_eq!(live.session().turns().len(), 4);
    assert!(
        live.session().live().error().is_none(),
        "later failures are not published again"
    );
    drop(live);
}

#[test]
fn a_child_whose_first_line_fails_to_write_has_its_log_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    crate::session_store::log::fail_next_write_on_open_for_test();

    let started = LiveSession::start_child(store.clone(), child.clone());

    assert!(started.is_err());
    assert!(!store.child_log_path(parent, child.id()).exists());
    assert!(store.children(parent).unwrap().is_empty());
}

#[test]
fn a_child_whose_log_already_exists_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let parent = Uuid::new_v4();
    let child = delegated(Session::default(), parent);
    let first = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    drop(first);

    let second = LiveSession::start_child(store.clone(), child.clone());

    assert!(
        matches!(
            second,
            Err(LiveSessionError::Store(SessionStoreError::Validation(_)))
        ),
        "{second:?}"
    );
    let lines =
        crate::session_store::log::read_log(&store.child_log_path(parent, child.id())).unwrap();
    assert_eq!(lines.len(), 1, "no second Created was appended");
}

#[test]
fn committing_a_stale_draft_is_an_error_that_writes_nothing() {
    let (_dir, mut live) = new_live();
    let mut stale = live.draft();
    add_finished_user_turn(&mut stale, "stale");
    live.change(|draft| draft.live_mut().set_mode("plan"));

    let result = live.commit(stale);

    assert!(matches!(result, Err(LogError::StaleDraft)), "{result:?}");
    assert!(live.session().turns().is_empty());
    assert!(jsonl_files(live.store()).is_empty());
}

#[cfg(debug_assertions)]
#[tokio::test]
#[should_panic(expected = "the session log does not replay to the published Session")]
async fn closing_a_live_session_whose_published_session_diverged_from_its_log_panics() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.edit_for_test(|session| {
        apply_decider(session, |s| {
            s.create_pending_user_turn(UserMessage::new("unlogged"))
        })
        .unwrap();
    });
    live.close().await.unwrap();
}

#[tokio::test]
async fn a_request_holds_its_commits_and_writes_them_as_one_batch_with_its_id() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    let request_id = Uuid::new_v4();
    let (reply, replied) = miso_core::protocol::ReplySender::channel();

    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "one"));
    live.change(|draft| add_finished_user_turn(draft, "two"));
    // Held in memory as it goes, written (and told to followers) once the request finishes.
    assert_eq!(live.session().turns().len(), 2);
    live.finish_request();
    let reply = replied.await.unwrap();
    live.close().await.unwrap();

    let lines = log_lines(&store, id);
    let own: Vec<_> = lines
        .iter()
        .filter(|line| line.request_id == Some(request_id))
        .collect();
    assert_eq!(own.iter().filter(|line| line.end).count(), 1);
    assert!(own.last().unwrap().end);
    // The Created line that opened the log is in the batch but not in the reply.
    assert!(matches!(own[0].event, SessionEvent::Created { .. }));
    assert_eq!(
        reply,
        miso_core::protocol::Reply::Accepted {
            seqs: own[1].seq..=own.last().unwrap().seq,
            outcome: None,
        }
    );
}

#[tokio::test]
async fn a_request_whose_write_failed_replies_failed_and_is_not_applied_twice() {
    let (_dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.flush().await.unwrap();
    let request_id = Uuid::new_v4();
    let (reply, replied) = miso_core::protocol::ReplySender::channel();

    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "again"));
    live.log_for_test().fail_next_serialize_for_test();
    live.finish_request();

    let reply = replied.await.unwrap();
    assert!(
        matches!(reply, miso_core::protocol::Reply::Failed { .. }),
        "{reply:?}"
    );
    assert_eq!(live.settled_reply(request_id), Some(reply));
    let (retry, _unused) = miso_core::protocol::ReplySender::channel();
    assert!(
        !live.begin_request(request_id, retry),
        "a retry is answered, not run"
    );
}

#[tokio::test]
async fn dropping_a_live_session_answers_the_request_it_holds() {
    let (_dir, mut live) = new_live();
    let request_id = Uuid::new_v4();
    let (reply, receiver) = miso_core::protocol::ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "held"));

    drop(live);

    let answered = receiver.await.unwrap();
    assert!(
        matches!(answered, miso_core::protocol::Reply::Accepted { ref seqs, .. } if !seqs.is_empty()),
        "{answered:?}"
    );
}

#[tokio::test]
async fn a_log_first_opened_during_a_streaming_turn_keeps_the_items_before_its_last_tool() {
    let (_dir, mut live) = new_live();
    let id = live.session().id();
    // The log cannot open while a file stands where its directory belongs.
    let dir = live.store().log_path(id).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    std::fs::write(&dir, b"in the way").unwrap();

    live.change(|draft| add_finished_user_turn(draft, "hello"));
    live.change(|draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
    });
    let delta = live
        .session()
        .reasoning_summary_delta(Some("rs_1".into()), "think")
        .unwrap();
    live.stream(delta).unwrap();
    let delta = live
        .session()
        .complete_reasoning_delta(Some("rs_1".into()), vec![], vec![], None)
        .unwrap();
    live.stream(delta).unwrap();
    let delta = live.session().response_text_delta("before").unwrap();
    live.stream(delta).unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.append_provider_tool_call("fc_1", "call_1", "read", "{}"))
            .unwrap();
    });
    let delta = live.session().response_text_delta("after").unwrap();
    live.stream(delta).unwrap();
    assert!(!live.store().log_path(id).exists(), "the log never opened");

    std::fs::remove_file(&dir).unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.finalize_assistant_turn())
            .unwrap();
    });
    live.flush().await.unwrap();

    let replayed = crate::session_store::log::replay_log(&live.store().log_path(id))
        .unwrap()
        .unwrap();
    assert_eq!(
        replayed.durable_value().unwrap(),
        live.session().durable_value().unwrap()
    );
    assert_eq!(replayed.turns()[1].as_assistant().unwrap().items().len(), 4);
}
