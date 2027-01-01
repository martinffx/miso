//! Which Subagents opening a root replays: those its scan of each log picks.

use super::*;
use crate::session_store::log::{LogError, SessionLog};
use miso_core::types::RunOutcome;

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

fn settle(session: &mut Session, response: &str) {
    apply_decider(session, |s| s.settle_delegation(completed(response))).unwrap();
}

/// A stored root with no Subagent yet.
fn stored_root() -> (tempfile::TempDir, SessionStore, Session) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = finalized_session("root");
    seed(&store, &root);
    (dir, store, root)
}

/// Opens the root `id`, and returns the Subagents it replayed, which it lists, and each result it
/// holds as Assignment number and response.
fn open(store: &SessionStore, id: Uuid) -> (Vec<Uuid>, Vec<(u32, String)>) {
    let live = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(id)).unwrap();
    let session = live.session();
    let listed = session.live().children().iter().map(|(id, _)| *id);
    let results = session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => {
                let result = result.attribution();
                Some((result.assignment_number, result.outcome.response().into()))
            }
            _ => None,
        })
        .collect();
    (listed.collect(), results)
}

fn to_recover(store: &SessionStore, root: Uuid) -> Vec<Uuid> {
    let root = store.read(root).unwrap().session;
    let found = store.children_to_recover(&root).unwrap();
    found.iter().map(|record| record.session.id()).collect()
}

#[test]
fn a_settled_subagent_whose_result_the_root_holds_is_not_replayed() {
    let (_dir, store, root) = stored_root();
    let mut child = delegated(finalized_session("child"), root.id());
    settle(&mut child, "done");
    seed(&store, &child);

    // A Subagent that settled before the root imported its result.
    assert_eq!(to_recover(&store, root.id()), [child.id()]);
    let (listed, results) = open(&store, root.id());
    assert_eq!(listed, [child.id()]);
    assert_eq!(results, [(0, "done".into())]);

    assert_eq!(to_recover(&store, root.id()), Vec::<Uuid>::new());
    let (listed, results) = open(&store, root.id());
    assert_eq!(listed, Vec::<Uuid>::new(), "its Session is not held again");
    assert_eq!(results, [(0, "done".into())]);
}

#[test]
fn a_follow_up_assignment_is_recovered_by_its_number() {
    let (_dir, store, root) = stored_root();
    let mut child = delegated(finalized_session("child"), root.id());
    settle(&mut child, "first");
    seed(&store, &child);
    open(&store, root.id());
    let path = store.child_log_path(root.id(), child.id());
    let follow_up = |change: &dyn Fn(&Session) -> Vec<SessionEvent>| {
        amend_log(&store, path.clone(), child.id(), |session| {
            Ok(change(session))
        })
        .unwrap();
    };

    // A crash after a message opened the next Assignment, before the root heard of it.
    follow_up(&|s| s.open_assignment().unwrap().events().to_vec());
    follow_up(&|s| {
        s.settle_delegation(completed("second"))
            .unwrap()
            .events()
            .to_vec()
    });
    assert_eq!(
        to_recover(&store, root.id()),
        [child.id()],
        "the root holds only the result of Assignment 0"
    );
    let (_, results) = open(&store, root.id());
    assert_eq!(results, [(0, "first".into()), (1, "second".into())]);

    follow_up(&|s| s.open_assignment().unwrap().events().to_vec());
    assert_eq!(to_recover(&store, root.id()), [child.id()]);
    let (listed, results) = open(&store, root.id());
    assert_eq!(listed, [child.id()]);
    assert_eq!(results.len(), 3, "and settled as a cut-off Assignment is");
}

#[test]
fn a_subagent_stored_as_a_record_or_half_imported_is_still_found() {
    let (_dir, store, root) = stored_root();
    let children: Vec<Session> = [None, Some("{\"seq\":1,\"at\"")]
        .into_iter()
        .map(|torn| {
            let child = delegated(finalized_session("child"), root.id());
            let record = record_for(child.clone(), Utc::now());
            let json = store.child_session_path(root.id(), child.id());
            std::fs::create_dir_all(json.parent().unwrap()).unwrap();
            std::fs::write(&json, serde_json::to_string(&record).unwrap()).unwrap();
            if let Some(torn) = torn {
                std::fs::write(store.child_log_path(root.id(), child.id()), torn).unwrap();
            }
            child
        })
        .collect();

    let mut found = to_recover(&store, root.id());
    found.sort();
    let mut expected: Vec<Uuid> = children.iter().map(Session::id).collect();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn a_corrupt_subagent_log_is_skipped_and_the_root_opens() {
    let (_dir, store, root) = stored_root();
    let child = delegated(finalized_session("child"), root.id());
    seed(&store, &child);
    let path = store.child_log_path(root.id(), child.id());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{not-json}\n");
    std::fs::write(&path, &bytes).unwrap();
    assert!(matches!(
        SessionLog::open_writer(&path, child.id(), store.origin()),
        Err(LogError::Corrupt { .. })
    ));

    assert_eq!(to_recover(&store, root.id()), Vec::<Uuid>::new());
    assert_eq!(open(&store, root.id()), (vec![], vec![]));
    assert_eq!(std::fs::read(&path).unwrap(), bytes, "and left alone");
}

#[test]
fn only_a_subagent_still_on_an_open_assignment_is_handed_over_and_only_once() {
    let (_dir, store, root) = stored_root();
    let child = || delegated(finalized_session("child"), root.id());
    let mut settled = child();
    settle(&mut settled, "done");
    seed(&store, &settled);
    // Logged no Mode, so recovery ends its Assignment.
    seed(&store, &child());
    let mut open = child();
    apply_certain_decider(&mut open, |s| s.record_mode("code"));
    let turn = apply_decider(&mut open, |s| {
        s.create_pending_user_turn(UserMessage::new("more"))
    })
    .unwrap();
    apply_decider(&mut open, |s| s.mark_user_turn_ready(turn)).unwrap();
    seed(&store, &open);

    let mut live = LiveSession::start_mode(store, StartupSessionMode::Resume(root.id())).unwrap();

    let handed: Vec<Uuid> = live
        .take_open_subagents()
        .into_iter()
        .map(|s| s.id())
        .collect();
    assert_eq!(handed, [open.id()]);
    assert_eq!(live.take_open_subagents().into_iter().count(), 0);
}
