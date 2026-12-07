//! `open` answers with the catalogs of the root's own context.

use super::*;
use crate::config::{EnvLock, SettingKey};
use crate::protocol::{Catalogs, Opened};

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
