use super::*;
use miso_core::config::ToolLimits;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::types::{Session, ToolItemStatus};
use miso_session::{SessionStore, StartupSessionMode};
use std::fs;

async fn run(
    store: &SessionStore,
    mode: StartupSessionMode,
    dir: &tempfile::TempDir,
    actions: &[&str],
) -> Session {
    let (live, _) = start_runtime(store.clone(), mode);
    let (commands, rx) = root_channel(live.session().id());
    let mut events = Vec::new();
    for args in actions {
        let item_id = Uuid::new_v4().to_string();
        events.push(ProviderEvent::ToolCallStarted {
            item_id: item_id.clone(),
            call_id: Uuid::new_v4().to_string(),
            name: "plan".into(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id,
            arguments: args.to_string(),
        });
    }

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
    config.wiring.env = miso_core::project::ClientEnv::from_vars([("HOME", dir.path())]);

    config.prompt_modes = mode_registry();
    config.mode_id = "plan".into();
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

#[tokio::test]
async fn plan_drafts_resume_with_latest_text_and_keep_old_files() {
    use ToolItemStatus::{Completed, Failed};
    let dir = tempfile::tempdir().unwrap();
    let session_origin =
        miso_core::project::SessionOrigin::new(dir.path().to_owned(), dir.path().to_owned())
            .unwrap();
    let workspace = miso_core::project::Project::from_cwd(dir.path()).unwrap();
    let store = miso_session::SessionStore::new(dir.path().to_owned(), workspace, session_origin);

    let read = r#"{"action":"read"}"#;
    let update = r#"{"action":"update","markdown":"updated"}"#;
    let start = r#"{"action":"start","topic":"topic","markdown":"first"}"#;
    let second = r#"{"action":"start","topic":"topic","markdown":"second"}"#;
    let session = run(
        &store,
        StartupSessionMode::New,
        &dir,
        &[read, update, start, second],
    )
    .await;
    let items = provider_tool_items(&session.turns()[1]);
    assert_eq!(
        items.iter().map(|t| t.status()).collect::<Vec<_>>(),
        [Failed, Failed, Completed, Completed]
    );
    let old = items[2].model_output().unwrap();
    let current = items[3].model_output().unwrap();
    assert_ne!(old, current);
    assert_eq!(fs::read_to_string(&old).unwrap(), "first");
    let id = session.id();
    let resume = || StartupSessionMode::Resume(id);
    fs::write(&current, "external").unwrap();
    let updated = run(&store, resume(), &dir, &[read, update]).await;
    let items = provider_tool_items(&updated.turns()[session.turns().len() + 1]);
    assert_eq!(
        items[0].model_output().unwrap(),
        format!("{current}\nexternal")
    );
    assert_eq!(items[1].model_output().unwrap(), current);
    assert_eq!(fs::read_to_string(&current).unwrap(), "updated");
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join(".miso"), "").unwrap();
    let blocked = run(&store, resume(), &other, &[start]).await;
    assert_eq!(
        provider_tool_items(&blocked.turns()[updated.turns().len() + 1])[0].status(),
        Failed
    );
    assert_eq!(blocked.active_plan(), session.active_plan());
    let after = run(&store, resume(), &dir, &[read]).await;
    assert_eq!(
        provider_tool_items(&after.turns()[blocked.turns().len() + 1])[0]
            .model_output()
            .unwrap(),
        format!("{current}\nupdated")
    );
    fs::remove_file(&current).unwrap();
    let missing = run(&store, resume(), &dir, &[read, update]).await;
    let items = provider_tool_items(&missing.turns()[after.turns().len() + 1]);
    assert_eq!(
        items.iter().map(|t| t.status()).collect::<Vec<_>>(),
        [Failed, Failed]
    );
    assert!(!std::path::Path::new(&current).exists());
}
