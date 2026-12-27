//! The root runtime's start, over the real Provider pool.

use crate::agent::agent_loop::harness::follower::Follower;
use crate::agent::agent_loop::{LoopConfig, agent_task_with_subagents};
use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::project::Project;
use crate::session_store::SessionStore;
use crate::tool::ToolRegistry;
use std::sync::Arc;
use tokio::sync::mpsc;

#[tokio::test]
async fn the_loop_start_publishes_the_initial_root_once_with_its_settings() {
    use crate::agent::shell_permissions::{ShellPermissions, ShellRules};
    use crate::agent::workspace_scope::WorkspaceScope;
    use crate::auth::{ResolvedAuth, SecretValue};
    use crate::provider::factory::{ProviderPool, build_provider};

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut view = Follower::attach(runtime.feed_handle());
    let session = runtime.session().clone();
    let initial = session.clone();
    let id = session.id();
    let root = Arc::new(
        build_provider(
            &crate::config::Config {
                model: crate::config::ModelId::from_legacy(
                    crate::config::ProviderId::new("openai").unwrap(),
                    "openai/gpt-6.1-sol",
                ),
                ..crate::config::Config::default()
            },
            &ResolvedAuth::OpenAiApiKey {
                key: SecretValue::from("root"),
            },
            std::path::Path::new("unused"),
        )
        .unwrap(),
    );
    let providers = ProviderPool::new(
        crate::config::ProviderId::new(crate::config::OPENAI_API_KEY_PROVIDER).unwrap(),
        root.clone(),
        std::path::PathBuf::from("unused"),
        &crate::config::Config::default(),
    );
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::new(workspace.path().to_path_buf()),
    );
    let (_commands, command_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(agent_task_with_subagents(
        LoopConfig::new(command_rx, root, runtime, Arc::new(ToolRegistry::default())),
        Arc::new(providers),
        Arc::new(AgentCatalog::default()),
        1,
        shell_permissions,
        rule_writer,
    ));

    // No command is sent and the session has no turns, so only the loop start (its settings and
    // mode, one commit) can change it.
    let published = view
        .session_until_within(std::time::Duration::from_secs(2), |session| {
            *session != initial
        })
        .await;
    assert_eq!(published.id(), id);
    task.abort();
}
