//! `sessions` lists the stored root Sessions, through the Server over a duplex pipe.

use super::*;
use crate::protocol::{SessionEntry, SessionsParams};

impl Client {
    async fn sessions(&mut self, cwd: Option<PathBuf>) -> Response {
        self.call(ClientCall::Sessions(SessionsParams { cwd }))
            .await
    }

    async fn listed(&mut self, cwd: Option<PathBuf>) -> Vec<SessionEntry> {
        match self.sessions(cwd).await {
            Ok(ServerResult::Sessions(sessions)) => sessions,
            other => panic!("expected sessions, got {other:?}"),
        }
    }
}

/// A Session with one turn, stored by a Client that has since left: its id.
async fn stored(f: &Fixture, prompt: &str) -> Uuid {
    let (mut client, id) = f.open(OpenStart::New).await;
    client.submit(id, prompt).await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "hi there")).await;
    drop(probe);
    client.hang_up().await;
    eventually("the log is flushed and every root stops", || {
        f.roots().is_empty()
    })
    .await;
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_need_hello_and_no_open_root_and_work_while_one_is_open() {
    let f = Fixture::new(instant("hi there")).await;
    let id = stored(&f, "fix the build").await;
    let mut client = f.connect();

    let before_hello = client.sessions(None).await;
    client.hello().await;
    let no_root = client.listed(None).await;
    assert_eq!(client.open(OpenStart::Resume { id }).await, id);
    let with_root = client.listed(None).await;

    assert!(matches!(before_hello, Err(RpcError::InvalidRequest(_))));
    assert_eq!(no_root, with_root);
    let [entry] = no_root.as_slice() else {
        panic!("expected the stored Session, got {no_root:?}");
    };
    assert_eq!(entry.id, id);
    assert_eq!(entry.title.as_deref(), Some("fix the build"));
    assert_eq!(entry.launch_directory, f.launch());
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_directory_matches_through_a_symlink_and_a_bad_one_is_refused_without_ending_the_stream()
{
    let f = Fixture::new(instant("hi there")).await;
    let id = stored(&f, "hello").await;
    let link = f.tmp.path().join("link");
    std::os::unix::fs::symlink(f.launch(), &link).unwrap();
    let elsewhere = f.tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let mut client = f.connect();
    client.hello().await;

    let through_link = client.listed(Some(link)).await;
    let other_directory = client.listed(Some(elsewhere)).await;
    let missing = client.sessions(Some(f.tmp.path().join("gone"))).await;

    assert_eq!(through_link.iter().map(|e| e.id).collect::<Vec<_>>(), [id]);
    assert!(other_directory.is_empty(), "{other_directory:?}");
    assert!(matches!(missing, Err(RpcError::Server(_))), "{missing:?}");
    client.hello().await;
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_is_bounded_whatever_the_prompt() {
    let f = Fixture::new(instant("hi there")).await;
    stored(&f, &"é".repeat(5000)).await;
    let mut client = f.connect();
    client.hello().await;

    let listed = client.listed(None).await;

    let title = listed[0].title.as_deref().unwrap();
    assert_eq!(title, format!("{}…", "é".repeat(256)));
    client.hang_up().await;
}

/// A runtime with one thread for blocking tasks, so a test can hold it.
fn one_blocking_thread() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// Holds the runtime's one blocking thread until the sender is used, so a scan queued after it
/// cannot start: it is waiting, with no sleep to hope it still is.
async fn hold_the_blocking_thread() -> (std::sync::mpsc::Sender<()>, JoinHandle<()>) {
    let (release, held) = std::sync::mpsc::channel();
    let (running, started) = tokio::sync::oneshot::channel();
    let holder = tokio::task::spawn_blocking(move || {
        running.send(()).unwrap();
        let _ = held.recv();
    });
    started.await.unwrap();
    (release, holder)
}

#[test]
fn other_calls_are_served_while_a_scan_is_waiting() {
    one_blocking_thread().block_on(async {
        let f = Fixture::new(instant("answer")).await;
        let mut client = f.connect();
        client.hello().await;
        let (release, holder) = hold_the_blocking_thread().await;
        let scan = Uuid::new_v4();
        client
            .send(scan, ClientCall::Sessions(SessionsParams { cwd: None }))
            .await;

        // `call_with` checks that the response is this call's, not the scan's.
        client.hello().await;
        let not_live = client
            .call(ClientCall::Git(GitParams {
                session_id: Uuid::new_v4(),
            }))
            .await;
        release.send(()).unwrap();
        holder.await.unwrap();
        let (answered, outcome) = client.recv().await;

        assert!(matches!(
            not_live,
            Err(RpcError::Server(ServerError::NotLive))
        ));
        assert_eq!(answered, Some(scan));
        assert!(
            matches!(outcome, Ok(ServerResult::Sessions(_))),
            "{outcome:?}"
        );
        client.hang_up().await;
    });
}

#[test]
fn a_client_that_leaves_during_a_scan_ends_its_connection() {
    one_blocking_thread().block_on(async {
        let f = Fixture::new(instant("answer")).await;
        let mut client = f.connect();
        client.hello().await;
        let (release, holder) = hold_the_blocking_thread().await;
        client
            .send(
                Uuid::new_v4(),
                ClientCall::Sessions(SessionsParams { cwd: None }),
            )
            .await;

        // The scan has not started; the Server must not wait for it to end the stream.
        tokio::time::timeout(Duration::from_secs(10), client.hang_up())
            .await
            .expect("the Server ends the connection without waiting for the scan");

        release.send(()).unwrap();
        holder.await.unwrap();
    });
}

#[test]
fn other_calls_are_served_while_a_file_scan_is_waiting() {
    one_blocking_thread().block_on(async {
        let f = Fixture::new(instant("answer")).await;
        let mut client = f.connect();
        client.hello().await;
        let session_id = client.open(OpenStart::New).await;
        let (release, holder) = hold_the_blocking_thread().await;
        let scan = Uuid::new_v4();
        client
            .send(scan, ClientCall::Files(FilesParams { session_id }))
            .await;

        // `call_with` checks that the response is this call's, not the scan's.
        client.hello().await;
        release.send(()).unwrap();
        holder.await.unwrap();
        let (answered, outcome) = client.recv().await;

        assert_eq!(answered, Some(scan));
        assert!(matches!(outcome, Ok(ServerResult::Files(_))), "{outcome:?}");
        client.hang_up().await;
    });
}
