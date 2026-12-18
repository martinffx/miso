//! A thread that cannot recover ends, says why, and lets go of its connection. Other threads go
//! on.

use agent_client_protocol::v1::schema::SessionId;

use super::harness::{Conn, Daemon, Editor, chunk_text, eventually, submitted};
use crate::acp::threads::Threads;
use crate::protocol::{ClientCall, Update};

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

    /// The calls the Daemon was asked: the open and the attach of the thread, and nothing since.
    fn asked_only_to_open(&self) -> bool {
        matches!(
            self.daemon.asked().as_slice(),
            [ClientCall::Open(_), ClientCall::Attach(_)]
        )
    }
}

/// Makes `cause` happen to the Daemon's end of a thread whose Session has no turns, and checks
/// that the thread ends saying to start a new thread, without asking the Daemon to open anything.
async fn a_session_without_turns_cannot_come_back(cause: impl FnOnce(&mut Conn)) {
    let mut open = Open::new().await;

    cause(&mut open.conn);

    let failure = open.failure_of(&open.id).await;
    assert!(failure.contains("start a new thread"), "{failure}");
    assert!(open.asked_only_to_open());
    assert!(open.daemon.none_seated());
    assert!(open.conn.until_closed().is_empty());
}

#[tokio::test]
async fn a_lost_daemon_ends_a_session_without_turns() {
    a_session_without_turns_cannot_come_back(Conn::hang_up).await;
}

#[tokio::test]
async fn a_closed_session_without_turns_ends_the_thread() {
    a_session_without_turns_cannot_come_back(|conn| conn.update(Update::Closed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reconnect_that_fails_ends_the_thread_and_fails_later_calls() {
    let mut open = Open::new().await;
    let (_, lines) = submitted(open.conn.session(), 0, "hi");
    open.conn.update(Update::Committed { lines });
    // The Daemon that comes back has not stored the Session.
    open.conn.hang_up();

    let failure = open.failure_of(&open.id).await;
    assert!(failure.contains("could not connect again"), "{failure}");
    let error = open.editor.prompt(&open.id, "again").answer().await;
    assert!(error.unwrap_err().message.contains("could not connect"));
    assert!(open.conn.until_closed().is_empty());
}

#[tokio::test]
async fn a_failed_thread_leaves_the_others_going() {
    let mut open = Open::new().await;
    let other = open
        .editor
        .new_session(tempfile::tempdir().unwrap().path())
        .await;
    let mut other_conn = open.daemon.seated();

    open.conn.update(Update::Closed);
    open.failure_of(&open.id).await;
    let (_, lines) = submitted(other_conn.session(), 0, "still here");
    other_conn.update(Update::Committed { lines });

    let updates = open.editor.updates(2).await;
    assert!(updates.iter().all(|update| update.session_id == other));
    assert_eq!(chunk_text(&updates[1].update), Some("still here"));
    assert_eq!(open.threads.get(&other).unwrap().failure(), None);
}
