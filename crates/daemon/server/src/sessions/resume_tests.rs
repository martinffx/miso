use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use semver::Version;
use serde_json::json;

use super::stored_model_fallback_tests::{capture_warnings, output};
use super::*;
use crate::process::{DaemonInputs, registry};
use crate::test_support::{
    Fixture, McpSetup, Script, answered, eventually, instant, until_session,
};
use miso_core::config::{Config, ConfigState, ModelNames};
use miso_core::model_catalog::ModelCatalog;
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::{Action, Reply, ReplySender};
use miso_core::types::UserTurnStatus;

async fn open(f: &Fixture, start: OpenStart) -> Attached {
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
    f.registry.open(start, f.launch(), env).await.unwrap()
}

async fn submit(attached: &Attached) {
    let (reply, answered) = ReplySender::channel();
    let sent = attached.send(Command::Request {
        request_id: Uuid::new_v4(),
        session_id: attached.session_id(),
        reply,
        action: Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        },
    });
    assert!(sent.is_ok(), "the root's loop takes the request");
    assert!(matches!(answered.await.unwrap(), Reply::Accepted { .. }));
}

fn folder(f: &Fixture) -> PathBuf {
    f.tmp.path().join("state").join("sessions-live")
}

fn marker(f: &Fixture, id: Uuid) -> PathBuf {
    folder(f).join(format!("{id}.json"))
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[tokio::test]
async fn a_live_root_has_a_private_marker_holding_only_its_origin() {
    let f = Fixture::new(instant("answer")).await;
    let attached = open(&f, OpenStart::New).await;
    let path = marker(&f, attached.session_id());

    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();

    let launch = f.launch();
    assert_eq!(
        written,
        json!({"workspace_root": launch, "launch_directory": launch})
    );
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&folder(&f)), 0o700);
    drop(attached);
    f.settle().await;
}

/// A hard stop runs no destructor, so what is on the disk while a call runs is what it leaves.
#[tokio::test]
async fn the_marker_is_there_while_a_call_runs_and_is_gone_once_the_root_closes() {
    let f = Fixture::new(Script::Text {
        text: "answer",
        delay: Duration::from_millis(500),
    })
    .await;
    let attached = open(&f, OpenStart::New).await;
    let path = marker(&f, attached.session_id());
    submit(&attached).await;
    until_session(&attached, |session| {
        session.turns().iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Submitting)
        })
    })
    .await;
    assert!(path.exists(), "the running call has a marker");

    drop(attached);
    assert!(path.exists(), "the root still works with no Client");

    eventually("the root closes", || f.roots().is_empty()).await;
    assert!(!path.exists());
}

#[tokio::test]
async fn a_root_opened_again_as_it_closes_keeps_its_new_marker() {
    let f = Fixture::new(instant("answer")).await;
    let mut attached = open(&f, OpenStart::New).await;
    let id = attached.session_id();
    submit(&attached).await;
    until_session(&attached, |session| answered(session, "answer")).await;

    for _ in 0..5 {
        drop(attached);
        // Past Live, so the open meets the close rather than joining the root.
        while matches!(f.registry.0.roots.lock().get(&id), Some(Slot::Live(_))) {
            tokio::task::yield_now().await;
        }
        attached = open(&f, OpenStart::Resume { id }).await;
        assert!(marker(&f, id).exists());
    }

    drop(attached);
    f.settle().await;
}

/// An open waits for the slot, so a marker removed after its release could be the new root's.
#[test]
fn a_root_keeps_its_slot_until_its_marker_is_gone() {
    // One blocking thread, held by the test, so the removal cannot run until it is let go.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let f = Fixture::new(instant("unused")).await;
            let attached = open(&f, OpenStart::New).await;
            let (live, id) = (attached.seat.0.clone(), attached.session_id());
            // Slots of the test's own, and a loop that has already ended.
            let roots = Arc::<Roots>::default();
            let Claim::Vacant(pending) = roots.claim(id) else {
                panic!("new slots are vacant");
            };
            drop(pending.live(live.clone()));
            let ended = tokio::spawn(async { Ok(()) });
            while !ended.is_finished() {
                tokio::task::yield_now().await;
            }
            let (let_go, held) = std::sync::mpsc::channel::<()>();
            let holder = tokio::task::spawn_blocking(move || held.recv());
            let markers = Some(Markers::beside(&f.tmp.path().join("state")));

            let watched = tokio::spawn(watch_root(roots.clone(), markers, live, ended));
            tokio::task::yield_now().await;

            assert!(marker(&f, id).exists());
            assert!(roots.lock().contains_key(&id), "the slot is still held");
            let_go.send(()).unwrap();
            holder.await.unwrap().unwrap();
            watched.await.unwrap();
            assert!(roots.lock().is_empty());
            assert!(!marker(&f, id).exists());
            drop(attached);
            f.settle().await;
        });
}

#[tokio::test]
async fn a_root_whose_marker_cannot_be_written_warns_and_runs() {
    let f = Fixture::new(instant("answer")).await;
    std::fs::create_dir_all(f.tmp.path().join("state")).unwrap();
    std::fs::write(folder(&f), "in the way").unwrap();
    let (logs, _guard, _second) = capture_warnings();

    let attached = open(&f, OpenStart::New).await;
    let id = attached.session_id();
    submit(&attached).await;
    until_session(&attached, |session| answered(session, "answer")).await;

    let logs = output(&logs);
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains(&id.to_string()), "{logs}");
    drop(attached);
    f.settle().await;
}

#[tokio::test]
async fn a_root_whose_loop_failed_keeps_its_marker() {
    // A saved Mode that does not exist fails the loop as it starts.
    let f = Fixture::with_mcp_saved(
        instant("unused"),
        McpSetup {
            toml: "",
            rules: &[],
        },
        |_, saved| saved.mode = "no-such-mode".into(),
    )
    .await;
    let (logs, _guard, _second) = capture_warnings();

    let attached = open(&f, OpenStart::New).await;
    let path = marker(&f, attached.session_id());
    eventually("the failed root goes", || f.roots().is_empty()).await;

    let logs = output(&logs);
    assert!(logs.contains("a root's agent loop failed"), "{logs}");
    assert!(path.exists());
}

#[tokio::test]
async fn only_a_daemons_registry_writes_markers() {
    for (serving, writes) in [(Serving::Daemon, true), (Serving::OneRun, false)] {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::on_openai();
        let config_path = tmp.path().join("miso.toml");
        let inputs = DaemonInputs {
            config_state: ConfigState::for_test_on(
                config.model.clone(),
                Default::default(),
                &config_path,
            ),
            config,
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: tmp.path().join("auth.json"),
            config_path,
            model_names: ModelNames::default(),
            models: ModelCatalog::empty(),
            version: Version::new(0, 1, 0),
            reload_log_filter: |_| {},
        };
        let registry = registry(inputs, serving).unwrap();
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
        let launch = tmp.path().canonicalize().unwrap();

        let attached = registry.open(OpenStart::New, launch, env).await.unwrap();

        assert_eq!(
            tmp.path().join("sessions-live").exists(),
            writes,
            "{serving:?}"
        );
        drop(attached);
        eventually("the root closes", || registry.live_roots().is_empty()).await;
    }
}

/// Not through a root: some filesystems refuse to create a directory named this way.
#[tokio::test]
async fn an_origin_of_unusual_paths_reads_back_equal() {
    let tmp = tempfile::tempdir().unwrap();
    let markers = Markers::beside(tmp.path());
    let root = PathBuf::from(OsString::from_vec(b"/w/\"quoted\"\\\n\xff".to_vec()));
    let origin = SessionOrigin::new(root.clone(), root.join("unix-bytes:00")).unwrap();
    let id = Uuid::new_v4();

    markers.write(id, origin.clone()).await;

    let path = tmp.path().join("sessions-live").join(format!("{id}.json"));
    let read: SessionOrigin = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(read, origin);
}

#[tokio::test]
async fn removing_a_marker_that_is_already_gone_warns_of_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (logs, _guard, _second) = capture_warnings();

    Markers::beside(tmp.path()).remove(Uuid::new_v4()).await;

    assert_eq!(output(&logs), "");
}
