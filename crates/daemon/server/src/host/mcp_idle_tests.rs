//! What a root keeps when it drops its history.

use super::mcp_tests::{ECHO, FAKE_ALLOWED, fixture, open, request, settled, submit, tool_results};
use crate::test_support::{Script, answered, eventually, unload, until_session};
use miso_core::protocol::{Action, Reply};
use miso_session::{LiveSession, LiveSessionError, StartupSessionMode};
use uuid::Uuid;

#[tokio::test]
async fn an_unloaded_root_keeps_its_mcp_connection_and_its_log_lock() {
    let (f, _pids) = fixture(Script::McpCall(ECHO), FAKE_ALLOWED).await;
    let root = open(&f).await;
    let id = root.session_id();
    settled(&root).await;
    // A turn that asks the model nothing, so the call that uses the server comes after the unload.
    let shell = Action::SubmitShell {
        submission_id: Uuid::new_v4(),
        command: "true".into(),
    };
    assert!(matches!(
        request(&root, id, shell).await,
        Reply::Accepted { .. }
    ));
    until_session(&root, |session| {
        !session.is_executing() && !session.turns().is_empty()
    })
    .await;

    unload(&root).await;

    let store = root.store();
    let second = || LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(id));
    let refused = second().err();
    assert!(
        matches!(refused, Some(LiveSessionError::Locked { .. })),
        "{refused:?}"
    );

    submit(&root, "call it").await;
    let session = until_session(&root, |session| answered(session, "done")).await;
    assert_eq!(tool_results(&session)[0].1, "echoed by fake");
    let starts = std::fs::read_to_string(f.tmp.path().join("fake.log")).unwrap();
    assert_eq!(starts, "started\n", "the server was started again");

    drop(root);
    eventually("the root closes", || f.roots().is_empty()).await;
    assert!(second().is_ok(), "the closed root let the lock go");
}
