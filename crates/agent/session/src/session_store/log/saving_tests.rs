//! `stop_saving` is process-wide and final, so its test runs in a process of its own.
use super::super::{SessionLog, read_log};
use crate::session_store::{SessionStore, test_origin};
use miso_core::types::Session;
use miso_core::types::event::{SessionEvent, SessionField};
use std::time::Duration;

fn created() -> (Session, SessionEvent) {
    let session = Session::default();
    let event = SessionEvent::Created {
        id: session.id(),
        kind: session.kind().clone(),
        origin: test_origin(),
        branch: None,
        created_at: chrono::Utc::now(),
        session: Box::new(session.clone()),
    };
    (session, event)
}

const CHILD: &str = "MISO_TEST_STOPPING_CHILD";

#[test]
#[ignore = "started by the test below, in a process of its own"]
fn the_stopping_child() {
    // Before anything closes the gate, so that running the ignored tests together is safe.
    std::env::var_os(CHILD).expect("run by the parent");
    let dir = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&dir);
    let (session, event) = created();
    let path = store.log_path(session.id());
    let (mut log, _) = SessionLog::open_writer(&path, session.id(), store.origin()).unwrap();
    // The first write also syncs the new log's directory: keep that out of the time limit.
    log.append(None, vec![event]).unwrap();
    log.flush().unwrap();
    let paused = log.pause_writer_for_test();
    let queued = SessionEvent::SessionSet(SessionField::Mode("plan".into()));
    log.append(None, vec![queued]).unwrap();
    assert_eq!(read_log(&path).unwrap().len(), 1, "still queued");
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(paused);
    });

    assert!(super::stop_saving(), "what was queued is written");
    release.join().unwrap();
    assert_eq!(read_log(&path).unwrap().len(), 2);

    let (tried, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tried.send(()).unwrap();
        let _ = log.append(
            None,
            vec![SessionEvent::SessionSet(SessionField::Mode("code".into()))],
        );
        tried.send(()).unwrap();
    });
    done.recv().unwrap();
    assert!(
        done.recv_timeout(Duration::from_millis(500)).is_err(),
        "a later commit went on"
    );
    assert_eq!(read_log(&path).unwrap().len(), 2);
}

#[test]
fn stopping_writes_what_is_queued_and_holds_every_later_commit() {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "session_store::log::saving::tests::the_stopping_child",
            "--ignored",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
}
