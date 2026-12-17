//! `session/new`: a thread on a connection of its own.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::NewSessionRequest;
use serde_json::json;

use std::sync::Arc;
use std::time::Duration;

use super::harness::{Daemon, Editor, Seen, Silent, chunk_text, submitted};
use crate::acp::threads::Threads;
use crate::client::Launcher;
use crate::client::hello::Target;
use crate::protocol::{OpenStart, Update};

fn cwd() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[tokio::test]
async fn session_new_returns_the_roots_id() {
    let daemon = Daemon::start();
    let editor = Editor::connect(&Threads::new(daemon.target())).await;
    let cwd = cwd();

    let id = editor.new_session(cwd.path()).await;

    let conn = daemon.seated();
    assert_eq!(id.to_string(), conn.session().id().to_string());
    assert_eq!(conn.opened_with.start, OpenStart::New);
    assert_eq!(conn.opened_with.cwd, cwd.path().canonicalize().unwrap());
    assert!(
        conn.opened_with.env.contains_key("PATH"),
        "the Daemon gets this process's environment"
    );
}

#[tokio::test]
async fn two_threads_stay_separate() {
    let daemon = Daemon::start();
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    let cwd = cwd();
    let first = editor.new_session(cwd.path()).await;
    let mut first_conn = daemon.seated();
    let second = editor.new_session(cwd.path()).await;
    let mut second_conn = daemon.seated();
    assert_ne!(first, second);

    let (_, lines) = submitted(first_conn.session(), 0, "for the first");
    first_conn.update(Update::Committed { lines });
    let (_, lines) = submitted(second_conn.session(), 0, "for the second");
    second_conn.update(Update::Committed { lines });

    let updates = editor.updates(4).await;
    let texts = |id| {
        updates
            .iter()
            .filter(|notification| notification.session_id == id)
            .filter_map(|notification| chunk_text(&notification.update))
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(first), ["for the first"]);
    assert_eq!(texts(second), ["for the second"]);
}

#[tokio::test]
async fn the_first_updates_come_after_the_id() {
    let daemon = Daemon::start();
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    // A Session that already has content, so there is something to send at once.
    let (session, _) = submitted(&Default::default(), 0, "already here");
    daemon.seat_next(session.clone());

    let id = editor.new_session(cwd().path()).await;

    assert!(matches!(editor.next().await, Seen::Opened(created) if created == id));
    let Seen::Update(first) = editor.next().await else {
        panic!("the content follows the id");
    };
    assert_eq!(first.session_id, id);
}

#[tokio::test]
async fn a_relative_cwd_is_invalid_params_and_opens_nothing() {
    let daemon = Daemon::start();
    let editor = Editor::connect(&Threads::new(daemon.target())).await;

    let error = editor
        .try_new_session(NewSessionRequest::new("relative/dir"))
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    assert!(error.message.contains("absolute"), "{}", error.message);
    assert!(daemon.none_seated(), "no Daemon connection was made");
}

#[tokio::test]
async fn a_missing_cwd_is_invalid_params() {
    let daemon = Daemon::start();
    let editor = Editor::connect(&Threads::new(daemon.target())).await;

    let error = editor.new_session_with(json!({})).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    assert!(daemon.none_seated());
}

#[tokio::test]
async fn a_cwd_that_does_not_exist_is_invalid_params() {
    let daemon = Daemon::start();
    let editor = Editor::connect(&Threads::new(daemon.target())).await;
    let missing = cwd().path().join("gone");

    let error = editor
        .try_new_session(NewSessionRequest::new(missing))
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    assert!(daemon.none_seated());
}

#[tokio::test]
async fn the_editors_mcp_servers_are_ignored() {
    let daemon = Daemon::start();
    let editor = Editor::connect(&Threads::new(daemon.target())).await;
    let cwd = cwd();

    let result = editor
        .new_session_with(json!({
            "cwd": cwd.path(),
            "mcpServers": [{"name": "files", "command": "mcp-files", "args": [], "env": []}],
        }))
        .await;

    assert!(result.is_ok(), "{result:?}");
    daemon.seated();
}

/// The error says what to try and where to look when the Daemon does not come up.
fn names_auth_and_the_log(message: &str) {
    assert!(message.contains("miso auth"), "{message}");
    let log = crate::config::log_path();
    assert!(message.contains(&log.display().to_string()), "{message}");
}

#[tokio::test]
async fn a_daemon_that_does_not_start_is_an_error_naming_miso_auth_and_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let target = Target {
        socket: dir.path().join("daemon.sock"),
        launcher: Arc::new(Silent),
        patience: Duration::from_millis(100),
    };
    let editor = Editor::connect(&Threads::new(target)).await;

    let error = editor
        .try_new_session(NewSessionRequest::new(dir.path()))
        .await
        .unwrap_err();

    names_auth_and_the_log(&error.message);
}

#[tokio::test]
async fn a_daemon_that_cannot_be_launched_is_an_error_naming_miso_auth_and_the_log() {
    struct Broken;
    impl Launcher for Broken {
        fn launch(&self) -> std::io::Result<()> {
            Err(std::io::Error::other("no executable"))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let target = Target {
        socket: dir.path().join("daemon.sock"),
        launcher: Arc::new(Broken),
        patience: Duration::from_millis(100),
    };
    let editor = Editor::connect(&Threads::new(target)).await;

    let error = editor
        .try_new_session(NewSessionRequest::new(dir.path()))
        .await
        .unwrap_err();

    names_auth_and_the_log(&error.message);
}
