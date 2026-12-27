use super::*;
use crate::tool::{Tool, ToolContext};
use crate::tools::sandbox::launch::ShellSandbox;
use crate::tools::sandbox::plan::Backend;
use std::sync::mpsc;
use std::time::Duration;

/// A read that reports each start and then waits for a release, and how to release it.
fn held<T: 'static>() -> (
    Read<T>,
    tokio::sync::mpsc::UnboundedReceiver<()>,
    mpsc::Sender<()>,
) {
    let (started, starts) = tokio::sync::mpsc::unbounded_channel();
    let (release, released) = mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    let read = move || {
        started.send(()).unwrap();
        let _ = released.lock().unwrap().recv();
        Err(HooksUnreadable::BadConfig)
    };
    (Arc::new(read), starts, release)
}

#[tokio::test]
async fn a_failure_is_not_kept_and_a_success_is() {
    let calls = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&calls);
    let reread = Reread::new(
        Err(HooksUnreadable::NoAnswer),
        Arc::new(move || match counted.fetch_add(1, Ordering::SeqCst) {
            0 => Err(HooksUnreadable::BadConfig),
            _ => Ok("paths"),
        }),
    );

    assert_eq!(reread.get().await, Err(HooksUnreadable::BadConfig));
    assert_eq!(reread.get().await, Ok(&"paths"));
    assert_eq!(reread.get().await, Ok(&"paths"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn calls_that_wait_for_an_attempt_share_its_failure() {
    let calls = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&calls);
    let (release, released) = mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    let reread = Reread::<()>::new(
        Err(HooksUnreadable::NoAnswer),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            released.lock().unwrap().recv().unwrap();
            Err(HooksUnreadable::BadConfig)
        }),
    );

    // `join!` polls each in turn, so all three are waiting before the release.
    let (a, b, c, ()) = tokio::join!(reread.get(), reread.get(), reread.get(), async {
        release.send(()).unwrap();
    });

    assert_eq!([a, b, c], [Err(HooksUnreadable::BadConfig); 3]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancelled_caller_leaves_its_attempt_to_the_next_one() {
    let (read, mut starts, release) = held::<()>();
    let reread = Arc::new(Reread::new(Err(HooksUnreadable::NoAnswer), read));
    let first = Arc::clone(&reread);
    let first = tokio::spawn(async move { first.get().await.copied() });
    starts.recv().await.unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    let (outcome, ()) = tokio::join!(reread.get(), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(starts.try_recv().is_err(), "a second git runs beside it");
        release.send(()).unwrap();
    });

    assert_eq!(outcome, Err(HooksUnreadable::BadConfig));
}

#[tokio::test]
async fn a_shell_call_cancelled_while_git_is_asked_never_starts() {
    let (read, mut starts, release) = held();
    let policy = SessionPolicy {
        built: SandboxPolicy::for_test("/", &[], &[], &[], None),
        full: Some(Reread::new(Err(HooksUnreadable::NoAnswer), read)),
    };
    let tool = crate::tools::shell::ShellTool::with_sandbox(
        "/".into(),
        "/bin/sh".into(),
        ClientEnv::default(),
        &Default::default(),
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
        Arc::new(ShellSandbox::Active {
            backend: Backend::Seatbelt,
            policy: Arc::new(policy),
        }),
    );
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let arguments = serde_json::json!({"command": "echo ran"});
    let call = tokio::spawn(async move { tool.execute(arguments, context).await });
    let gate = runtime.requests.recv().await.unwrap();
    gate.decision.send(Ok(())).unwrap();
    starts.recv().await.unwrap();

    runtime.cancellation.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("a cancel does not wait for git")
        .unwrap();

    assert!(
        matches!(outcome, Err(ToolError::Cancelled { .. })),
        "{outcome:?}"
    );
    drop(release);
}
