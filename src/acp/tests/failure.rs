//! A thread that cannot follow its Daemon ends, says why, and lets go of its connection. Other
//! threads go on.

use agent_client_protocol::v1::schema::SessionId;
use uuid::Uuid;

use super::harness::{Conn, Daemon, Editor, chunk_text, eventually, submitted};
use crate::acp::threads::Threads;
use crate::agent::types::event::LiveDelta;
use crate::protocol::Update;

/// An editor with one thread open on a scripted Daemon.
struct Open {
    daemon: Daemon,
    threads: Threads,
    editor: Editor,
    id: SessionId,
    conn: Conn,
}

impl Open {
    async fn new() -> Self {
        let daemon = Daemon::start();
        let threads = Threads::new(daemon.target());
        let editor = Editor::connect(&threads).await;
        let id = editor
            .new_session(tempfile::tempdir().unwrap().path())
            .await;
        let conn = daemon.seated();
        Self {
            daemon,
            threads,
            editor,
            id,
            conn,
        }
    }

    /// Waits until the thread `id` has ended, and returns why.
    async fn failure_of(&self, id: &SessionId) -> String {
        let thread = self.threads.get(id).expect("the thread is open");
        assert_eq!(thread.failure(), None, "the thread was fine until now");
        eventually("the thread to end", || thread.failure().is_some()).await;
        thread.failure().unwrap().to_owned()
    }
}

/// Makes `cause` happen to the Daemon's end of the thread, and checks that the thread ends with a
/// reason containing `reason`, lets go of its connection and asks the Daemon for nothing.
async fn the_thread_ends(cause: impl FnOnce(&mut Conn), reason: &str) {
    let mut open = Open::new().await;

    cause(&mut open.conn);

    let failure = open.failure_of(&open.id).await;
    assert!(failure.contains(reason), "{failure}");
    assert!(open.conn.until_closed().is_empty());
}

#[tokio::test]
async fn a_lag_fails_the_thread_with_an_error() {
    the_thread_ends(|conn| conn.update(Update::Lagged), "fell behind").await;
}

#[tokio::test]
async fn a_closed_feed_fails_the_thread_with_an_error() {
    the_thread_ends(|conn| conn.update(Update::Closed), "closed this session").await;
}

#[tokio::test]
async fn a_lost_daemon_fails_the_thread_with_an_error() {
    the_thread_ends(Conn::hang_up, "lost the connection").await;
}

#[tokio::test]
async fn an_update_that_does_not_fold_fails_the_thread_with_an_error() {
    // Text for an item of a turn that was never started.
    let stray = |conn: &mut Conn| {
        conn.update(Update::Delta {
            after_seq: 0,
            delta: LiveDelta::TextChunk {
                item_id: Uuid::new_v4(),
                text: "stray".into(),
            },
        });
    };
    the_thread_ends(stray, "did not fold").await;
}

#[tokio::test]
async fn a_failed_thread_leaves_the_others_going() {
    let mut open = Open::new().await;
    let other = open
        .editor
        .new_session(tempfile::tempdir().unwrap().path())
        .await;
    let mut other_conn = open.daemon.seated();

    open.conn.update(Update::Lagged);
    open.failure_of(&open.id).await;
    let (_, lines) = submitted(other_conn.session(), 0, "still here");
    other_conn.update(Update::Committed { lines });

    let updates = open.editor.updates(2).await;
    assert!(updates.iter().all(|update| update.session_id == other));
    assert_eq!(chunk_text(&updates[1].update), Some("still here"));
    assert_eq!(open.threads.get(&other).unwrap().failure(), None);
}
