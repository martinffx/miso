//! `open` answers with the catalogs of the root's own context.

use super::*;
use miso_client::{Catalogs, Opened, ReloadParams};
use miso_core::config::{Config, EnvLock, SettingKey};
use miso_core::replica::Replica;
use miso_session::Start;

/// Writes a Skill `name` and an agent `agent` into the project at `dir`.
fn write_project(dir: &std::path::Path, skill: &str, agent: &str) {
    let package = dir.join(".agents/skills").join(skill);
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("SKILL.md"),
        format!("---\nname: {skill}\ndescription: A skill\n---\nBody"),
    )
    .unwrap();
    let agents = dir.join(".miso/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join(format!("{agent}.md")),
        "---\ndescription: An agent\n---\nDo the work.",
    )
    .unwrap();
}

async fn opened(client: &mut Client, start: OpenStart) -> Opened {
    match client.try_open(start).await {
        Ok(ServerResult::Opened(opened)) => opened,
        other => panic!("expected the Session to open, got {other:?}"),
    }
}

fn names(catalogs: &Catalogs) -> (Vec<&str>, Vec<&str>) {
    (
        catalogs
            .skills
            .skills()
            .map(|skill| skill.metadata().name.as_str())
            .collect(),
        catalogs
            .agents
            .definitions()
            .map(|agent| agent.name.as_str())
            .collect(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn catalogs_come_from_the_sessions_workspace_root_not_the_clients_directory() {
    let f = Fixture::new(instant("answer")).await;
    write_project(&f.launch(), "review", "auditor");
    let mut first = f.connect();
    first.hello().await;
    let started = opened(&mut first, OpenStart::New).await;
    // A second Client resumes the Session from a directory with a project of its own.
    let elsewhere = tempfile::TempDir::new().unwrap();
    write_project(elsewhere.path(), "other", "stranger");
    let mut second = f.connect();
    second.launch = elsewhere.path().canonicalize().unwrap();
    second.hello().await;

    let joined = opened(
        &mut second,
        OpenStart::Resume {
            id: started.session_id,
        },
    )
    .await;

    for catalogs in [&started.catalogs, &joined.catalogs] {
        let (skills, agents) = names(catalogs);
        assert_eq!(skills, ["review"]);
        assert_eq!(agents, ["auditor", "general"]);
    }
    first.hang_up().await;
    second.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn catalogs_carry_the_modes_permissions_and_model_the_daemon_runs_with() {
    let lock = EnvLock {
        var: "MISO_MODEL",
        value: "openai/locked-model".into(),
    };
    let f = Fixture::with_env_locks(
        instant("answer"),
        BTreeMap::from([(SettingKey::Model, lock)]),
    )
    .await;
    let mut client = f.connect();
    client.hello().await;

    let catalogs = opened(&mut client, OpenStart::New).await.catalogs;

    let modes: Vec<_> = catalogs.modes.iter().map(|mode| mode.id.as_str()).collect();
    assert_eq!(modes, ["code", "plan"]);
    assert_eq!(catalogs.model.to_string(), "openai/locked-model");
    assert_eq!(
        catalogs.permissions.config_path,
        f.tmp.path().join("miso.toml")
    );
    assert!(!catalogs.permissions.defaults.is_empty());
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_rereads_config_skills_and_agents_and_bad_config_changes_nothing() {
    let f = Fixture::new(instant("answer")).await;
    write_project(&f.launch(), "review", "auditor");
    let mut client = f.connect();
    client.hello().await;
    let started = opened(&mut client, OpenStart::New).await;
    assert_eq!(
        names(&started.catalogs),
        (vec!["review"], vec!["auditor", "general"])
    );

    // Watch the live root so the test sees the reloaded Mode and config reach its loop too.
    let attached = f.probe(started.session_id).await;
    let mut updates = attached.feed().attach(None).await.unwrap();
    let Start::Snapshot { seq, session } = &updates.start else {
        panic!("a fresh attach starts from a snapshot");
    };
    let mut replica = Replica::new(*seq, (**session).clone());

    let config_path = f.tmp.path().join("miso.toml");
    std::fs::write(
        &config_path,
        format!(
            "model = \"{}\"\nmode = \"plan\"\ntheme = \"dracula\"\n[permissions]\nshell = [\"ls\"]\n",
            Config::on_openai().model
        ),
    )
    .unwrap();
    write_project(&f.launch(), "extra", "helper");

    let Ok(ServerResult::Reloaded(catalogs)) = client
        .call(ClientCall::Reload(ReloadParams {
            session_id: started.session_id,
        }))
        .await
    else {
        panic!("reload should answer the fresh catalogs");
    };
    let (skills, agents) = names(&catalogs);
    assert!(skills.contains(&"extra"), "{skills:?}");
    assert!(agents.contains(&"helper"), "{agents:?}");
    assert_eq!(
        catalogs
            .permissions
            .config
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["ls"]
    );
    // The live root loop takes the reloaded Mode and the published config for future work.
    let applied = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if replica.session().live().mode() == "plan" {
                return replica.session().clone();
            }
            match updates.recv().await {
                Ok(Some(update)) => replica.apply(&update).expect("the update folds"),
                other => panic!("the feed ended before the reload applied: {other:?}"),
            }
        }
    })
    .await
    .expect("the reloaded mode reaches the live root");
    assert_eq!(applied.live().config().unwrap().saved.theme, "dracula");

    std::fs::write(&config_path, "= not toml").unwrap();
    let refused = client
        .call(ClientCall::Reload(ReloadParams {
            session_id: started.session_id,
        }))
        .await;
    assert!(refused.is_err(), "bad config is refused");
    assert_eq!(f.registry.config_state_for_test().saved.theme, "dracula");

    drop(updates);
    drop(attached);
    client.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn catalogs_report_the_sandbox_a_live_root_runs_under_not_the_saved_mode() {
    use miso_client::{AttachParams, SandboxStatus};
    use miso_core::config::{SandboxMode, Setting};
    use miso_core::protocol::{Action, Reply};
    // Without a backend an `on` root reads as unavailable, which still differs from `off`.
    for (running, saved) in [
        (SandboxMode::Off, SandboxMode::On),
        (SandboxMode::On, SandboxMode::Off),
    ] {
        let f = Fixture::with_sandbox(instant("answer"), running, "work", None).await;
        f.launch();
        let mut first = f.connect();
        first.hello().await;
        let started = opened(&mut first, OpenStart::New).await;
        let id = started.session_id;
        let status = |mode, seen: &SandboxStatus| match mode {
            SandboxMode::Off => *seen == SandboxStatus::Off,
            _ => *seen != SandboxStatus::Off,
        };
        assert!(
            status(running, &started.catalogs.sandbox),
            "{running:?}: {:?}",
            started.catalogs.sandbox
        );
        let attach = first
            .call(ClientCall::Attach(AttachParams {
                plan_reviews: false,
                session_id: id,
            }))
            .await;
        assert!(
            matches!(attach, Ok(ServerResult::Snapshot(_))),
            "{attach:?}"
        );
        let reply = first
            .request(id, Action::SetSetting(Setting::SandboxMode(saved)))
            .await;
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
        eventually("the mode is saved", || {
            f.registry.config_state_for_test().saved.sandbox_mode == saved
        })
        .await;

        let mut second = f.connect();
        second.hello().await;
        let joined = opened(&mut second, OpenStart::Resume { id }).await;
        assert_eq!(joined.catalogs.sandbox, started.catalogs.sandbox);

        let Ok(ServerResult::Reloaded(reloaded)) = second
            .call(ClientCall::Reload(ReloadParams { session_id: id }))
            .await
        else {
            panic!("reload should answer the fresh catalogs");
        };
        assert!(
            status(saved, &reloaded.sandbox),
            "{saved:?}: {:?}",
            reloaded.sandbox
        );
        first.leave().await;
        second.hang_up().await;
        f.settle().await;
    }
}
