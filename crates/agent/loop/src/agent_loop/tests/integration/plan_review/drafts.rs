use super::*;
use miso_core::config::ToolLimits;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::types::{Session, ToolItemStatus};
use miso_session::{SessionStore, StartupSessionMode};
use std::fs;

/// One response of `actions`, in a root that starts in `mode_id`.
async fn run_in(
    mode_id: &str,
    store: &SessionStore,
    mode: StartupSessionMode,
    dir: &tempfile::TempDir,
    home: &std::path::Path,
    actions: &[&str],
) -> Session {
    let (live, _) = start_runtime(store.clone(), mode);
    let (commands, rx) = root_channel(live.session().id());
    let mut events = plan_calls(actions);
    let done = ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    };
    events.push(done.clone());
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(events),
            StreamScript::Finite(vec![done]),
        ],
        observations.clone(),
    );
    let mut config = workspace_config(
        rx,
        provider,
        live,
        dir.path().to_owned(),
        ToolLimits::default(),
    );
    config.wiring.env = miso_core::project::ClientEnv::from_vars([("HOME", home)]);

    config.prompt_modes = mode_registry();
    config.mode_id = mode_id.into();
    let handle = tokio::spawn(run_agent_loop(config));
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Yes, I approve. Build it now.".into(),
        })
        .unwrap();

    wait_for_prompt_count(&observations, 2).await;
    wait_for_snapshot(5000, |s| !s.is_in_flight()).await;
    drop(commands);
    handle.await.unwrap().unwrap()
}

async fn run(
    store: &SessionStore,
    mode: StartupSessionMode,
    dir: &tempfile::TempDir,
    actions: &[&str],
) -> Session {
    run_in("plan", store, mode, dir, dir.path(), actions).await
}

fn store_in(dir: &tempfile::TempDir) -> SessionStore {
    let session_origin =
        miso_core::project::SessionOrigin::new(dir.path().to_owned(), dir.path().to_owned())
            .unwrap();
    let workspace = miso_core::project::Project::from_cwd(dir.path()).unwrap();
    SessionStore::new(dir.path().to_owned(), workspace, session_origin)
}

/// The statuses and model outputs of the plan calls in the last Assistant Turn that made any.
fn results(session: &Session) -> (Vec<ToolItemStatus>, Vec<String>) {
    let items = session
        .turns()
        .iter()
        .rev()
        .map(|turn| provider_tool_items(turn))
        .find(|items| !items.is_empty())
        .expect("a turn with plan calls");
    (
        items.iter().map(|t| t.status()).collect(),
        items
            .iter()
            .map(|t| t.model_output().unwrap().to_string())
            .collect(),
    )
}

/// The number of files beside the draft at `path`.
fn draft_count(path: &str) -> usize {
    fs::read_dir(std::path::Path::new(path).parent().unwrap())
        .unwrap()
        .count()
}

const READ: &str = r#"{"action":"read"}"#;
const WRITE: &str = r#"{"action":"write","topic":"topic","markdown":"first"}"#;
const EDIT: &str = r#"{"action":"edit","old_string":"first","new_string":"updated"}"#;

#[tokio::test]
async fn plan_drafts_keep_one_file_across_writes_edits_resume_and_reentry() {
    use ToolItemStatus::{Completed, Failed};
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let rewrite = r#"{"action":"write","topic":"other","markdown":"one one"}"#;
    let ambiguous = r#"{"action":"edit","old_string":"one","new_string":"two"}"#;
    let all = r#"{"action":"edit","old_string":"one","new_string":"two","replace_all":true}"#;
    let absent = r#"{"action":"edit","old_string":"absent","new_string":"two"}"#;
    let session = run(
        &store,
        StartupSessionMode::New,
        &dir,
        &[READ, EDIT, WRITE, rewrite, ambiguous, absent, all],
    )
    .await;
    let (statuses, outputs) = results(&session);
    assert_eq!(
        statuses,
        [
            Failed, Failed, Completed, Completed, Failed, Failed, Completed
        ]
    );
    assert!(outputs[0].contains("Write a draft first"), "{}", outputs[0]);
    assert!(outputs[1].contains("Write a draft first"), "{}", outputs[1]);
    assert!(outputs[4].contains("replace_all"), "{}", outputs[4]);
    assert!(outputs[5].contains("Read the draft"), "{}", outputs[5]);
    let path = outputs[2].clone();
    assert_eq!(outputs[3], path);
    assert_eq!(outputs[6], path);
    assert_eq!(fs::read_to_string(&path).unwrap(), "two two");
    assert_eq!(draft_count(&path), 1);

    let id = session.id();
    fs::write(&path, "external").unwrap();
    let resumed = run(&store, StartupSessionMode::Resume(id), &dir, &[READ]).await;
    assert_eq!(results(&resumed).1, [format!("{path}\nexternal")]);

    let reentered = run_in(
        "code",
        &store,
        StartupSessionMode::Resume(id),
        &dir,
        dir.path(),
        &[r#"{"action":"enter"}"#, READ],
    )
    .await;
    assert_eq!(results(&reentered).1[1], format!("{path}\nexternal"));
    assert_eq!(reentered.active_plan(), session.active_plan());

    // A home where the draft cannot be reached: the failure creates nothing.
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join(".miso"), "").unwrap();
    let blocked = run(&store, StartupSessionMode::Resume(id), &other, &[WRITE]).await;
    assert_eq!(results(&blocked).0, [Failed]);
    assert_eq!(blocked.active_plan(), session.active_plan());
}

#[tokio::test]
async fn plan_write_replaces_a_missing_draft_with_a_new_one() {
    use ToolItemStatus::{Completed, Failed};
    for lose_directory in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let session = run(&store, StartupSessionMode::New, &dir, &[WRITE]).await;
        let path = results(&session).1[0].clone();
        if lose_directory {
            fs::remove_dir_all(dir.path().join(".miso/plans")).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        let id = session.id();
        let missing = run(&store, StartupSessionMode::Resume(id), &dir, &[READ, EDIT]).await;
        let (statuses, outputs) = results(&missing);
        assert_eq!(statuses, [Failed, Failed]);
        for output in outputs {
            assert!(output.contains("Use write"), "{output}");
        }
        assert!(!std::path::Path::new(&path).exists());

        let written = run(&store, StartupSessionMode::Resume(id), &dir, &[WRITE]).await;
        let (statuses, outputs) = results(&written);
        assert_eq!(statuses, [Completed]);
        assert_eq!(fs::read_to_string(&outputs[0]).unwrap(), "first");
        let name = written.active_plan().unwrap().filename();
        assert!(outputs[0].ends_with(name), "{}", outputs[0]);
    }
}

#[tokio::test]
async fn plan_calls_on_a_linked_draft_fail_and_create_nothing() {
    use ToolItemStatus::Failed;
    for symbolic in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let session = run(&store, StartupSessionMode::New, &dir, &[WRITE]).await;
        let path = results(&session).1[0].clone();
        let target = dir.path().join("target.md");
        fs::write(&target, "first").unwrap();
        fs::remove_file(&path).unwrap();
        if symbolic {
            std::os::unix::fs::symlink(&target, &path).unwrap();
        } else {
            fs::hard_link(&target, &path).unwrap();
        }
        let id = session.id();
        let linked = run(
            &store,
            StartupSessionMode::Resume(id),
            &dir,
            &[WRITE, EDIT, READ],
        )
        .await;
        let (statuses, outputs) = results(&linked);
        assert_eq!(statuses, [Failed, Failed, Failed]);
        for output in outputs {
            assert!(output.contains("plan_file"), "{output}");
            assert!(output.contains("Ask the user to fix"), "{output}");
            assert!(!output.contains("write"), "{output}");
        }
        assert_eq!(linked.active_plan(), session.active_plan());
        assert_eq!(draft_count(&path), 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");
    }
}

#[tokio::test]
async fn plan_write_without_a_home_directory_names_a_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let session = run_in(
        "plan",
        &store,
        StartupSessionMode::New,
        &dir,
        &dir.path().join("no-home"),
        &[WRITE],
    )
    .await;
    let (statuses, outputs) = results(&session);
    assert_eq!(statuses, [ToolItemStatus::Failed]);
    assert!(outputs[0].contains("HOME set"), "{}", outputs[0]);
}
