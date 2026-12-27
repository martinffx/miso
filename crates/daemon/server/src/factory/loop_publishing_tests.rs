//! The root runtime's start, over the real Provider pool.

use miso_agent::Follower;
use miso_agent::{LoopConfig, agent_task_with_subagents};
use miso_core::definitions::AgentCatalog;
use miso_core::project::Project;
use miso_session::SessionStore;
use miso_session::{LiveSession, StartupSessionMode};
use miso_tools::ToolRegistry;
use std::sync::Arc;
use tokio::sync::mpsc;

#[tokio::test]
async fn the_loop_start_publishes_the_initial_root_once_with_its_settings() {
    use crate::factory::{ProviderPool, build_provider};
    use miso_core::shell_permissions::{ShellPermissions, ShellRules};
    use miso_core::workspace_scope::WorkspaceScope;
    use miso_provider_http::{ResolvedAuth, SecretValue};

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
            &miso_core::config::Config {
                model: miso_core::config::ModelId::from_legacy(
                    miso_core::config::ProviderId::new("openai").unwrap(),
                    "openai/gpt-6.1-sol",
                ),
                ..miso_core::config::Config::default()
            },
            &ResolvedAuth::OpenAiApiKey {
                key: SecretValue::from("root"),
            },
            std::path::Path::new("unused"),
        )
        .unwrap(),
    );
    let providers = ProviderPool::new(
        miso_core::config::ProviderId::new(miso_core::config::OPENAI_API_KEY_PROVIDER).unwrap(),
        root.clone(),
        std::path::PathBuf::from("unused"),
        &miso_core::config::Config::default(),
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
