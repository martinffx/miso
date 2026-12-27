use super::*;
use miso_session::{SessionStore, StartupSessionMode};
use std::fs;

#[tokio::test]
async fn plan_drafts_resume_with_latest_text_and_keep_old_files() {
    let dir = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&dir);
    let files = store.plan_file(dir.path()).unwrap();
    let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    live.change(|draft| miso_session::add_turn(draft, "plan this"));
    let start = |text: &str| PlanAction::Start {
        topic: "topic".into(),
        markdown: text.into(),
    };
    let update = || PlanAction::Update {
        markdown: "updated".into(),
    };
    let read = || PlanAction::Read {};
    assert!(draft_action(&mut live, &files, read()).is_err());
    assert!(draft_action(&mut live, &files, update()).is_err());
    let old = draft_action(&mut live, &files, start("first")).unwrap();
    let current = draft_action(&mut live, &files, start("second")).unwrap();
    assert_ne!(old, current);
    assert_eq!(fs::read_to_string(&old).unwrap(), "first");
    let id = live.session().id();
    live.flush().await.unwrap();
    drop(live);
    let mut live = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    fs::write(&current, "external").unwrap();
    assert_eq!(
        draft_action(&mut live, &files, read()).unwrap(),
        format!("{current}\nexternal")
    );
    assert_eq!(draft_action(&mut live, &files, update()).unwrap(), current);
    assert_eq!(fs::read_to_string(&current).unwrap(), "updated");
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join(".miso"), "").unwrap();
    let blocked = live.store().plan_file(other.path()).unwrap();
    assert!(draft_action(&mut live, &blocked, start("third")).is_err());
    assert_eq!(
        draft_action(&mut live, &files, read()).unwrap(),
        format!("{current}\nupdated")
    );
    fs::remove_file(&current).unwrap();
    assert!(draft_action(&mut live, &files, read()).is_err());
    assert!(draft_action(&mut live, &files, update()).is_err());
    assert!(!std::path::Path::new(&current).exists());
}

#[test]
fn plan_transport_counts_escaped_text_and_reserves_framing() {
    assert_eq!(PlanFile::MAX_BYTES, miso_client::MAX_LINE_BYTES);
    assert!(fits_transport("hello", 1024 + 8));
    assert!(!fits_transport("\0\0", 1024 + 8));
}
