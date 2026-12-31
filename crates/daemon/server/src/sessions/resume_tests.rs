use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use semver::Version;
use serde_json::json;

use super::stored_model_fallback_tests::{capture_warnings, output};
use super::*;
use crate::process::{DaemonInputs, InstanceLock, Stop, registry, run};
use crate::test_support::{
    Fixture, McpSetup, Script, answered, eventually, instant, until_session,
};
use miso_core::config::{Config, ConfigState, ModelNames};
use miso_core::model_catalog::ModelCatalog;
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::{Action, Reply, ReplySender};
use miso_core::types::event::{SessionDraft, SessionEvent, SessionField};
use miso_core::types::{
    AssignmentProvenance, Continuation, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session, ToolItemStatus, UserMessage, UserTurnStatus,
};
use miso_session::{LiveSession, add_turn};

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

// --- the resume pass ---

const FAKE_SHELL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/login_env/fake_shell");

/// A login shell that lets the pass through at once.
const PROMPT_SHELL: &str = r#"run "$@""#;

/// A login shell that says it started and waits until the test lets it go, alone or with the rest.
const HELD_SHELL: &str = r#"echo $$ >> "$HOME/started"
until [ -e "$HOME/go" ] || [ -e "$HOME/go.$$" ]; do sleep 0.02; done
run "$@""#;

fn home(f: &Fixture) -> PathBuf {
    f.tmp.path().join("home")
}

/// The Daemon's environment, with a login shell of the test's own that reads no user's files.
fn daemon_env(f: &Fixture, behaviour: &str) -> ClientEnv {
    std::fs::create_dir_all(home(f)).unwrap();
    std::fs::write(home(f).join("behaviour"), behaviour).unwrap();
    ClientEnv::from_vars([
        ("HOME", home(f).into_os_string()),
        ("SHELL", FAKE_SHELL.into()),
    ])
}

async fn pass(f: &Fixture, own: ClientEnv) {
    tokio::time::timeout(
        Duration::from_secs(20),
        resume_cut_off(f.registry.clone(), own),
    )
    .await
    .expect("the pass ends");
}

fn origin(f: &Fixture) -> SessionOrigin {
    SessionOrigin::from_launch(&f.launch()).unwrap()
}

fn store(f: &Fixture) -> SessionStore {
    store_for(f.tmp.path().join("state"), &f.launch()).unwrap()
}

async fn mark(f: &Fixture, id: Uuid) {
    Markers::beside(&f.tmp.path().join("state"))
        .write(id, origin(f))
        .await;
}

/// A marked root as a stopped Daemon would have left it.
async fn seed(f: &Fixture, turns: impl FnOnce(&mut SessionDraft)) -> Uuid {
    let mut live = LiveSession::start_mode(store(f), StartupSessionMode::New).unwrap();
    live.change(|draft| {
        turns(draft);
        draft.apply_certain_decider(|s| s.record_mode("code"));
    });
    let id = live.session().id();
    live.close().await.unwrap();
    mark(f, id).await;
    id
}

/// A prompt the model has not answered.
fn cut_off(draft: &mut SessionDraft) {
    add_turn(draft, "hello");
}

fn answered_turn(draft: &mut SessionDraft) {
    add_turn(draft, "hello");
    draft.start_assistant_turn().unwrap();
    draft
        .apply_decider(|s| s.finalize_assistant_turn())
        .unwrap();
}

fn stored(f: &Fixture, id: Uuid) -> Session {
    store(f).read(id).unwrap().session
}

async fn requests(f: &Fixture) -> usize {
    f.model.received_requests().await.unwrap().len()
}

/// The login shells the test holds that are running now.
fn held_shells(f: &Fixture) -> Vec<libc::pid_t> {
    std::fs::read_to_string(home(f).join("started"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.parse().ok())
        // SAFETY: signal 0 only checks that the process exists.
        .filter(|&pid| unsafe { libc::kill(pid, 0) == 0 })
        .collect()
}

fn let_go(f: &Fixture, pid: Option<libc::pid_t>) {
    let name = pid.map_or("go".to_owned(), |pid| format!("go.{pid}"));
    std::fs::write(home(f).join(name), "").unwrap();
}

/// Waits for the roots to finish, then expects each of `ids` answered and its marker gone.
async fn all_answered(f: &Fixture, ids: &[Uuid]) {
    eventually("every woken root closes", || f.roots().is_empty()).await;
    for &id in ids {
        let session = stored(f, id);
        assert!(answered(&session, "answer"), "{:?}", session.turns());
        assert!(!marker(f, id).exists());
    }
}

#[tokio::test]
async fn cut_off_sessions_all_continue_at_most_four_at_once() {
    let f = Fixture::new(instant("answer")).await;
    let mut ids = Vec::new();
    for _ in 0..6 {
        ids.push(seed(&f, cut_off).await);
    }
    let own = daemon_env(&f, HELD_SHELL);
    let running = tokio::spawn(resume_cut_off(f.registry.clone(), own));

    eventually("four login shells start", || held_shells(&f).len() == 4).await;
    // Nothing says a fifth will not start, so give it the time to.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let first = held_shells(&f);
    assert_eq!(first.len(), 4, "{first:?}");

    let_go(&f, Some(first[0]));
    eventually("a fifth starts once one ends", || {
        held_shells(&f).iter().any(|pid| !first.contains(pid))
    })
    .await;
    let_go(&f, None);
    running.await.unwrap();

    all_answered(&f, &ids).await;
    assert_eq!(requests(&f).await, 6);
}

#[tokio::test]
async fn a_queued_follow_up_is_sent_with_no_client() {
    let f = Fixture::new(instant("answer")).await;
    let id = seed(&f, |draft| {
        answered_turn(draft);
        let queued = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("and then")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(queued))
            .unwrap();
    })
    .await;

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    all_answered(&f, &[id]).await;
    assert_eq!(requests(&f).await, 1);
}

/// A marked idle root with one Subagent, as `ended` leaves it.
async fn seed_with_subagent(f: &Fixture, ended: Option<RunOutcome>) -> (Uuid, Uuid) {
    let id = seed(f, answered_turn).await;
    let assignment = DelegatedAssignment {
        provenance: AssignmentProvenance::DelegatingAssistant,
        text: "look around".into(),
    };
    let mut child = SessionDraft::new(Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            id,
            "spawn".into(),
            "general".into(),
            None,
            assignment,
            "look".into(),
        ),
    ));
    child.apply_certain_decider(|s| s.record_mode("code"));
    if let Some(outcome) = ended {
        child.apply_certain_decider(|s| s.end_assignment(outcome));
    }
    let child = LiveSession::start_child(store(f), child.into_parts().0).unwrap();
    let child_id = child.session().id();
    child.close().await.unwrap();
    (id, child_id)
}

#[tokio::test]
async fn an_idle_main_with_a_running_subagent_wakes_for_it() {
    let f = Fixture::new(instant("answer")).await;
    let (id, child_id) = seed_with_subagent(&f, None).await;

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    eventually("the root closes", || f.roots().is_empty()).await;
    let child = store(&f).read_child(id, child_id).unwrap().session;
    assert!(child.delegation().unwrap().is_settled());
    // The Subagent's call, then main's answer to its result.
    assert_eq!(requests(&f).await, 2);
    assert!(!marker(&f, id).exists());
}

/// Nothing runs when this root opens but the call that takes the result.
#[tokio::test]
async fn an_idle_main_wakes_for_a_result_it_never_took() {
    let f = Fixture::new(instant("answer")).await;
    let found = RunOutcome::Completed {
        response: "found".into(),
    };
    let (id, _) = seed_with_subagent(&f, Some(found)).await;

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    eventually("the root closes", || f.roots().is_empty()).await;
    assert_eq!(requests(&f).await, 1);
    assert!(!marker(&f, id).exists());
}

#[tokio::test]
async fn a_client_is_not_kept_waiting_by_the_login_shell_and_the_pass_joins_its_root() {
    let f = Fixture::new(instant("answer")).await;
    let id = seed(&f, cut_off).await;
    let running = tokio::spawn(resume_cut_off(
        f.registry.clone(),
        daemon_env(&f, HELD_SHELL),
    ));
    eventually("the login shell starts", || held_shells(&f).len() == 1).await;

    let attached = tokio::time::timeout(Duration::from_secs(2), open(&f, OpenStart::Resume { id }))
        .await
        .expect("the open does not wait for the shell");
    assert!(!running.is_finished());
    until_session(&attached, |session| answered(session, "answer")).await;
    let_go(&f, None);
    running.await.unwrap();

    assert_eq!(f.roots(), [id]);
    assert_eq!(requests(&f).await, 1);
    assert!(marker(&f, id).exists());
    drop(attached);
    f.settle().await;
}

#[tokio::test]
async fn the_marker_of_a_session_a_client_holds_is_left_alone() {
    let f = Fixture::new(instant("answer")).await;
    let attached = open(&f, OpenStart::New).await;
    let id = attached.session_id();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    assert!(marker(&f, id).exists());
    drop(attached);
    f.settle().await;
}

#[tokio::test]
async fn idle_cancelled_given_up_and_parked_sessions_are_not_woken() {
    let f = Fixture::new(Script::ShellCall).await;
    let attached = open(&f, OpenStart::New).await;
    let parked = attached.session_id();
    submit(&attached).await;
    until_session(&attached, |session| {
        session.turns().iter().any(|turn| {
            turn.as_assistant().is_some_and(|assistant| {
                assistant.items().iter().any(|item| {
                    matches!(&**item, miso_core::types::Item::Tool(tool)
                        if tool.status() == ToolItemStatus::AwaitingApproval)
                })
            })
        })
    })
    .await;
    drop(attached);
    eventually("the parked root closes", || f.roots().is_empty()).await;
    mark(&f, parked).await;
    let idle = seed(&f, answered_turn).await;
    let cancelled = seed(&f, |draft| {
        cut_off(draft);
        draft.apply_certain_decider(Session::record_stop);
    })
    .await;
    let given_up = seed(&f, |draft| {
        cut_off(draft);
        draft
            .apply([SessionEvent::SessionSet(SessionField::Continuation(
                Continuation::GivenUp,
            ))])
            .unwrap();
    })
    .await;

    // A login shell that would fail keeps a marker, so one that goes was not to be woken.
    pass(&f, daemon_env(&f, "exit 1")).await;

    for id in [parked, idle, cancelled, given_up] {
        assert!(!marker(&f, id).exists(), "{id}");
    }
    assert!(f.roots().is_empty());
    assert_eq!(requests(&f).await, 1, "only the parked root's own call");
}

#[tokio::test]
async fn a_marker_with_nothing_behind_it_is_deleted_with_a_warning() {
    let f = Fixture::new(instant("unused")).await;
    let unreadable = Uuid::new_v4();
    mark(&f, unreadable).await;
    std::fs::write(marker(&f, unreadable), "not json").unwrap();
    let gone_folder = Uuid::new_v4();
    let gone = f.tmp.path().join("gone");
    Markers::beside(&f.tmp.path().join("state"))
        .write(gone_folder, SessionOrigin::new(gone.clone(), gone).unwrap())
        .await;
    // A log with nothing in it holds no Session.
    let gone_session = seed(&f, cut_off).await;
    std::fs::write(store(&f).log_path(gone_session), "").unwrap();
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    let logs = output(&logs);
    for id in [unreadable, gone_folder, gone_session] {
        assert!(!marker(&f, id).exists(), "{id}: {logs}");
        assert!(logs.contains(&id.to_string()), "{id}: {logs}");
    }
}

#[tokio::test]
async fn a_session_that_never_logged_loses_its_marker_and_other_files_are_left() {
    let f = Fixture::new(instant("unused")).await;
    let id = Uuid::new_v4();
    mark(&f, id).await;
    let others = [
        format!(".{id}.json.tmp"),
        format!("{}.json", id.simple()),
        "notes.txt".to_owned(),
    ];
    for name in &others {
        std::fs::write(folder(&f).join(name), "other").unwrap();
    }
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    assert!(!marker(&f, id).exists());
    for name in &others {
        assert!(folder(&f).join(name).exists(), "{name}");
    }
    assert_eq!(output(&logs), "");
}

#[tokio::test]
async fn a_missing_marker_folder_is_nothing_to_do() {
    let f = Fixture::new(instant("unused")).await;
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    assert_eq!(output(&logs), "");
}

#[tokio::test]
async fn a_log_that_cannot_be_replayed_keeps_its_marker() {
    let f = Fixture::new(instant("unused")).await;
    let id = seed(&f, cut_off).await;
    let mut log = std::fs::read(store(&f).log_path(id)).unwrap();
    // As a newer build might write.
    log.extend_from_slice(b"{\"from\":\"the future\"}\n");
    std::fs::write(store(&f).log_path(id), log).unwrap();
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    let logs = output(&logs);
    assert!(marker(&f, id).exists(), "{logs}");
    assert!(logs.contains(&id.to_string()), "{logs}");
    assert!(f.roots().is_empty());
}

#[tokio::test]
async fn a_login_shell_that_fails_keeps_the_marker_and_logs_no_values() {
    let f = Fixture::new(instant("unused")).await;
    let id = seed(&f, cut_off).await;
    let own = daemon_env(
        &f,
        "echo printed-secret; export TOKEN=exported-secret; exit 3",
    );
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, own).await;

    let logs = output(&logs);
    assert!(marker(&f, id).exists(), "{logs}");
    assert!(logs.contains(&id.to_string()), "{logs}");
    assert!(logs.contains("login shell"), "{logs}");
    assert!(!logs.contains("secret"), "{logs}");
    assert!(f.roots().is_empty());
}

#[tokio::test]
async fn a_session_another_process_holds_keeps_its_marker() {
    let f = Fixture::new(instant("unused")).await;
    let id = seed(&f, cut_off).await;
    let held = LiveSession::start_mode(store(&f), StartupSessionMode::Resume(id)).unwrap();
    let (logs, _guard, _second) = capture_warnings();

    pass(&f, daemon_env(&f, PROMPT_SHELL)).await;

    let logs = output(&logs);
    assert!(marker(&f, id).exists(), "{logs}");
    assert!(logs.contains(&id.to_string()), "{logs}");
    assert!(f.roots().is_empty());
    held.close().await.unwrap();
}

#[tokio::test]
async fn the_daemon_does_not_idle_out_while_the_pass_runs() {
    const GRACE: Duration = Duration::from_millis(100);
    let f = Fixture::new(instant("answer")).await;
    let id = seed(&f, cut_off).await;
    let own = daemon_env(&f, HELD_SHELL);
    let (dir, served) = (f.tmp.path().join("run"), f.registry.clone());
    let daemon = tokio::spawn(async move {
        let lock = InstanceLock::take(&dir)?;
        let version = miso_client::test_build_id();
        run(&lock, &dir, GRACE, served, version, own).await
    });
    eventually("the login shell starts", || held_shells(&f).len() == 1).await;

    tokio::time::sleep(GRACE * 5).await;
    assert!(!daemon.is_finished());
    let_go(&f, None);

    let stop = tokio::time::timeout(Duration::from_secs(10), daemon)
        .await
        .expect("the daemon idles out after the pass")
        .unwrap()
        .unwrap();
    assert_eq!(stop, Stop::Idle);
    all_answered(&f, &[id]).await;
}
