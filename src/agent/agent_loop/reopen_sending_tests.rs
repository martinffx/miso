//! Reopening a root that crashed while a message to a Subagent was sending: each Delegated Message
//! still sending is settled from the Subagent's own log, in the recovery commit, and nothing is
//! resent.

use crate::agent::agent_loop::accept_message;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::protocol::{Message, Sender};
use crate::agent::types::event::Rejection;
use crate::agent::types::{
    AssignmentProvenance, DelegatedAssignment, DelegatedMessageStatus, DelegationMetadata,
    MessageContent, RunOutcome, Session, Turn, UserMessage, UserTurnStatus, apply_certain_decider,
    apply_decider, apply_response_text, apply_start_assistant_turn,
};
use crate::project::Project;
use crate::session_store::{SessionStore, StoredSession, seed_record, test_origin};
use chrono::{DateTime, Duration, Utc};
use std::path::Path;
use uuid::Uuid;

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

fn finalized_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let turn_ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let _ = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&turn_ids)
    });
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "done").unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    session
}

fn record_for(session: Session, updated_at: DateTime<Utc>) -> StoredSession {
    StoredSession::new(
        test_origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

fn delegated(session: Session, parent: Uuid) -> Session {
    Session::delegated_from(
        session,
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

/// A root that recorded each `(id, child, text)` as sending, and was never told what became of it.
fn root_sending(root: &mut Session, sent: &[(Uuid, &Session, &str)]) {
    for (id, child, text) in sent {
        let content = MessageContent::Text((*text).into());
        assert!(apply_certain_decider(root, |s| {
            s.record_delegated_message(*id, child, content)
        }));
    }
}

/// An unsettled Subagent of `root`, with its log on disk, as a loop that was working on it left it.
fn working_child(root: &Session) -> Session {
    delegated(finalized_session("assignment"), root.id())
}

/// Starts `child` and lets `then` act on its Live Session before it closes, as a loop that ended.
async fn child_log(store: &SessionStore, child: &Session, then: impl FnOnce(&mut LiveSession)) {
    let mut live = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    then(&mut live);
    live.close().await;
}

/// The Subagent takes message `id`, as its loop does: its log holds an `Accepted` reply for it.
fn takes(live: &mut LiveSession, id: Uuid, text: &str) {
    let message = Message {
        id,
        text: text.into(),
        from: Sender::Main,
    };
    accept_message(live, &message, None).unwrap();
}

/// The Subagent refuses message `id`: its log holds a `Rejected` reply for it.
fn refuses(live: &mut LiveSession, id: Uuid) {
    let (reply, _) = crate::agent::protocol::ReplySender::channel();
    assert!(live.begin_request(id, reply));
    live.record_rejection(Rejection::TurnMoved);
    live.finish_request();
}

fn reopen(store: &SessionStore, root: &Session) -> LiveSession {
    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap()
}

fn delivery(live: &LiveSession, id: Uuid) -> DelegatedMessageStatus {
    live.session()
        .delegated_message(id)
        .expect("the record stays")
        .delivery()
        .clone()
}

fn not_delivered(delivery: &DelegatedMessageStatus) -> &str {
    match delivery {
        DelegatedMessageStatus::NotDelivered { reason } => reason,
        other => panic!("expected not delivered, got {other:?}"),
    }
}

fn setup() -> (tempfile::TempDir, SessionStore, Session) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    (dir, store, finalized_session("root"))
}

#[tokio::test]
async fn a_message_the_subagent_never_took_is_not_delivered_and_its_text_stays_visible() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "not that file")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |_| {}).await;

    let live = reopen(&store, &root);

    let settled = delivery(&live, id);
    let reason = not_delivered(&settled);
    assert!(reason.contains("Miso stopped"), "{reason}");
    assert!(reason.len() < 80, "one short reason: {reason}");
    let held = live.session().delegated_message(id).unwrap();
    assert_eq!(
        held.content(),
        &MessageContent::Text("not that file".into())
    );
    assert!(held.note().contains("not that file"));
}

#[tokio::test]
async fn a_message_the_subagent_accepted_is_delivered() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "and the tests?")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |live| takes(live, id, "and the tests?")).await;

    let live = reopen(&store, &root);

    assert_eq!(delivery(&live, id), DelegatedMessageStatus::Delivered);
}

#[tokio::test]
async fn a_message_the_subagent_refused_is_not_counted_as_delivered() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "too late")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |live| refuses(live, id)).await;

    let live = reopen(&store, &root);

    assert!(not_delivered(&delivery(&live, id)).contains("Miso stopped"));
}

#[tokio::test]
async fn a_message_to_a_subagent_that_had_settled_is_not_delivered_and_the_subagent_is_left_alone()
{
    let (_dir, store, mut root) = setup();
    let mut child = working_child(&root);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "one more thing")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |_| {}).await;
    let child_bytes = std::fs::read(store.child_log_path(root.id(), child.id())).unwrap();

    let live = reopen(&store, &root);

    assert!(not_delivered(&delivery(&live, id)).contains("Miso stopped"));
    assert_eq!(
        std::fs::read(store.child_log_path(root.id(), child.id())).unwrap(),
        child_bytes,
        "nothing is written to a settled Subagent"
    );
}

#[test]
fn a_message_to_a_subagent_whose_log_is_missing_is_not_delivered() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "hello")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));

    let live = reopen(&store, &root);

    assert!(not_delivered(&delivery(&live, id)).contains("Miso stopped"));
    assert!(!store.child_log_path(root.id(), child.id()).exists());
}

#[tokio::test]
async fn a_corrupt_subagent_log_does_not_fail_the_reopen_and_its_message_is_not_delivered() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    root_sending(&mut root, &[(id, &child, "hello")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |live| takes(live, id, "hello")).await;
    let path = store.child_log_path(root.id(), child.id());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.splice(0..0, b"{not json}\n".iter().copied());
    std::fs::write(&path, bytes).unwrap();

    let live = reopen(&store, &root);

    assert!(not_delivered(&delivery(&live, id)).contains("Miso stopped"));
}

#[tokio::test]
async fn each_sending_message_is_settled_by_its_own_subagents_log() {
    let (_dir, store, mut root) = setup();
    let (first, second) = (working_child(&root), working_child(&root));
    let (to_first, also_to_first, to_second) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    root_sending(
        &mut root,
        &[
            (to_first, &first, "one"),
            (also_to_first, &first, "two"),
            (to_second, &second, "three"),
        ],
    );
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &first, |live| takes(live, to_first, "one")).await;
    // The second Subagent took what was sent to the first, not what was sent to it.
    child_log(&store, &second, |live| takes(live, to_first, "one")).await;

    let live = reopen(&store, &root);

    assert_eq!(delivery(&live, to_first), DelegatedMessageStatus::Delivered);
    assert!(not_delivered(&delivery(&live, also_to_first)).contains("Miso stopped"));
    assert!(not_delivered(&delivery(&live, to_second)).contains("Miso stopped"));
}

#[tokio::test]
async fn reopening_twice_changes_nothing_the_second_time() {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let (taken, lost) = (Uuid::new_v4(), Uuid::new_v4());
    root_sending(&mut root, &[(taken, &child, "one"), (lost, &child, "two")]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |live| takes(live, taken, "one")).await;
    drop(reopen(&store, &root));
    let logs = [
        store.log_path(root.id()),
        store.child_log_path(root.id(), child.id()),
    ];
    let first: Vec<_> = logs.iter().map(|p| std::fs::read(p).unwrap()).collect();

    let live = reopen(&store, &root);
    let again = live.session().clone();
    drop(live);

    let second: Vec<_> = logs.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(first, second);
    assert_eq!(
        again.delegated_message(taken).unwrap().delivery(),
        &DelegatedMessageStatus::Delivered
    );
}

#[tokio::test]
async fn a_message_still_loading_when_the_subagent_crashed_counts_as_delivered_and_stays_in_mains_transcript()
 {
    let (_dir, store, mut root) = setup();
    let child = working_child(&root);
    let id = Uuid::new_v4();
    let text = "look at @Cargo.toml";
    root_sending(&mut root, &[(id, &child, text)]);
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    child_log(&store, &child, |live| {
        let message = Message {
            id,
            text: text.into(),
            from: Sender::User { skill: None },
        };
        let loading = accept_message(live, &message, None).unwrap();
        assert!(loading.is_some(), "the text loads a File Reference");
    })
    .await;
    assert!(
        store
            .read_child(root.id(), child.id())
            .unwrap()
            .session
            .turns()
            .iter()
            .any(|turn| user_turn_status(turn) == Some(UserTurnStatus::Materializing))
    );

    let live = reopen(&store, &root);

    assert_eq!(delivery(&live, id), DelegatedMessageStatus::Delivered);
    assert_eq!(
        live.session().delegated_message(id).unwrap().content(),
        &MessageContent::Text(text.into())
    );
    let recovered = store.read_child(root.id(), child.id()).unwrap().session;
    assert!(
        recovered
            .turns()
            .iter()
            .all(|turn| user_turn_text(turn).is_none_or(|t| !t.contains("Cargo.toml"))),
        "the loading turn is gone from the Subagent"
    );
    assert_eq!(
        recovered
            .pending_restorations()
            .iter()
            .map(|turn| turn.items.clone())
            .collect::<Vec<_>>(),
        vec![vec![text.to_string()]],
        "its text waits among the Subagent's restorations"
    );
}
