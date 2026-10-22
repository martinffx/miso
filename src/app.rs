use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::agent::definitions::AgentCatalog;
use crate::agent::loop_task::agent_task_with_subagents;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::{SessionRuntime, SessionRuntimeError};
use crate::agent::shell_permissions::{SessionRuleWriter, ShellPermissions, ShellRules};
use crate::agent::types::{CallSettings, Session};
use crate::agent::workspace_scope::{ReadRoot, WorkspaceScope};
use crate::config::{Config, ToolLimits};
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::session_store::SessionStoreError;
use crate::ui::realm::{
    AgentCommandSink, AgentEventReceiver, ModeCatalogEntry, Model, PermissionsOverview,
    StartupSelectionMetadata,
};
use crate::ui::theme::UiTheme;

pub struct MisoApp {
    ui: MisoUi,
    agent: MisoAgent,
}

impl MisoApp {
    pub fn new(inputs: MisoAppInputs<'_>) -> io::Result<Self> {
        let MisoAppInputs {
            theme,
            provider,
            initial_settings,
            session_runtime,
            session,
            config,
            prompt_modes,
            instruction_set,
            skills,
            workspace_root,
            shell,
            catalog,
            auth_path,
            config_path,
        } = inputs;
        let read_roots = ReadRoot::resolve_all(&config.permissions.read_roots);
        let config_shell_rules =
            crate::agent::shell_permissions::ShellRules::lenient(config.permissions.shell.clone());
        let current_theme = if config.theme.trim().is_empty() {
            "default".to_string()
        } else {
            config.theme.clone()
        };

        let mode_entries = prompt_modes
            .modes()
            .iter()
            .map(|mode| ModeCatalogEntry::new(mode.id(), mode.label()))
            .collect();
        Ok(Self {
            ui: MisoUi {
                theme,
                catalog: catalog.clone(),
                selection_metadata: StartupSelectionMetadata {
                    skills: skills.clone(),
                    provider_profile: config.model.provider().to_string(),
                    current_model: StartupSelectionMetadata::picker_model_name(&config.model),
                    current_theme,
                    current_working_directory: workspace_root.display().to_string(),
                    modes: mode_entries,
                    current_mode: config.mode.clone(),
                    file_reference_git_timeout_ms: config.file_reference_git_timeout_ms,
                    permissions: PermissionsOverview {
                        defaults: crate::agent::shell_permissions::default_rules(),
                        config: config_shell_rules.iter().cloned().collect(),
                        config_path,
                        read_roots: read_roots
                            .iter()
                            .map(|root| root.path().to_path_buf())
                            .collect(),
                    },
                },
            },
            agent: MisoAgent::new(
                provider,
                initial_settings,
                session_runtime,
                session,
                prompt_modes,
                config.mode.clone(),
                instruction_set,
                workspace_root,
                shell,
                config.tools.limits.clone(),
                config_shell_rules,
                read_roots.clone(),
                catalog,
                config.model.provider().to_string(),
                auth_path,
                config.agents.max_concurrent,
            )?
            .with_skills(skills),
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let (agent_cmd_tx, agent_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent_event_tx, agent_event_rx) = tokio::sync::mpsc::channel(64);
        let shutdown_tx = agent_cmd_tx.clone();

        let agent_handle = self.agent.spawn(agent_cmd_rx, agent_event_tx);
        let ui_result = self.ui.run(agent_cmd_tx, agent_event_rx).await;

        let _ = shutdown_tx.send(Command::Shutdown);
        match agent_handle.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(err) if !err.is_cancelled() => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(_) => {}
        }

        ui_result
    }
}

pub struct MisoAppInputs<'a> {
    pub theme: UiTheme,
    pub provider: ActiveProvider,
    pub initial_settings: CallSettings,
    pub session_runtime: SessionRuntime,
    pub session: Session,
    pub config: &'a Config,
    pub prompt_modes: PromptModeRegistry,
    pub instruction_set: InstructionSet,
    pub skills: std::sync::Arc<crate::skills::SkillCatalog>,
    pub workspace_root: PathBuf,
    pub shell: PathBuf,
    pub catalog: Arc<AgentCatalog>,
    pub auth_path: PathBuf,
    /// The `miso.toml` the config was read from, shown beside the Config permission rules.
    pub config_path: PathBuf,
}

pub struct MisoUi {
    theme: UiTheme,
    catalog: Arc<AgentCatalog>,
    selection_metadata: StartupSelectionMetadata,
}

impl MisoUi {
    pub async fn run(
        self,
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
    ) -> io::Result<()> {
        let theme = self.theme;
        let selection_metadata = self.selection_metadata;
        let catalog = self.catalog;
        tokio::task::spawn_blocking(move || {
            let mut model =
                Model::new_with_io(command_sink, agent_events, theme, selection_metadata)?;
            model.set_agent_catalog(catalog);
            model.run()
        })
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
    }
}

pub struct MisoAgent {
    provider: ActiveProvider,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    skills: std::sync::Arc<crate::skills::SkillCatalog>,
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: ToolLimits,
    /// Read handle on Default, Config and Session shell rules; cloned into the shell tool.
    shell_permissions: ShellPermissions,
    /// Read-only workspaces from config; the `read` tool may open files there.
    read_roots: Vec<ReadRoot>,
    /// The only write access to the Session rules; held by the root loop.
    rule_writer: SessionRuleWriter,
    catalog: Arc<AgentCatalog>,
    provider_identity: String,
    auth_path: PathBuf,
    max_children: usize,
}

impl MisoAgent {
    #[expect(
        clippy::too_many_arguments,
        reason = "Agent startup dependencies are explicit and constructing a second inputs struct adds no domain value."
    )]
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        session_runtime: SessionRuntime,
        initial_session: Session,
        prompt_modes: PromptModeRegistry,
        initial_mode_id: String,
        instruction_set: InstructionSet,
        workspace_root: PathBuf,
        shell: PathBuf,
        tool_limits: ToolLimits,
        config_shell_rules: ShellRules,
        read_roots: Vec<ReadRoot>,
        catalog: Arc<AgentCatalog>,
        provider_identity: String,
        auth_path: PathBuf,
        max_children: usize,
    ) -> io::Result<Self> {
        let (shell_permissions, rule_writer) = ShellPermissions::new(
            config_shell_rules,
            initial_session.shell_rules().clone(),
            WorkspaceScope::new(workspace_root.clone()).with_read_roots(&read_roots),
        );
        Ok(Self {
            provider,
            initial_settings,
            initial_session,
            session_runtime,
            prompt_modes,
            initial_mode_id,
            instruction_set,
            skills: Default::default(),
            workspace_root,
            shell,
            tool_limits,
            shell_permissions,
            read_roots,
            rule_writer,
            catalog,
            provider_identity,
            auth_path,
            max_children,
        })
    }

    fn with_skills(mut self, skills: std::sync::Arc<crate::skills::SkillCatalog>) -> Self {
        self.skills = skills;
        self
    }

    fn spawn(
        self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
        event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> JoinHandle<Result<(), AgentError>> {
        tokio::spawn(async move {
            let registry = crate::agent::loop_task::runtime_tools(
                self.workspace_root,
                self.shell,
                &self.tool_limits,
                self.skills.clone(),
                &self.read_roots,
                self.shell_permissions.clone(),
            )?;
            let provider = Arc::new(self.provider);
            let providers = ProviderPool::new(
                &self.provider_identity,
                provider.clone(),
                self.auth_path.clone(),
            );
            agent_task_with_subagents(
                command_rx,
                event_tx,
                provider,
                providers,
                self.auth_path,
                self.initial_settings,
                self.initial_session,
                self.session_runtime,
                self.prompt_modes,
                self.initial_mode_id,
                self.instruction_set,
                Arc::new(registry),
                self.tool_limits,
                self.catalog,
                self.max_children,
                self.shell_permissions,
                self.rule_writer,
                self.skills,
            )
            .await
        })
    }
}

/// Maps a startup session error to the `io::Error` `main` reports.
pub fn map_session_runtime_error(err: SessionRuntimeError) -> io::Error {
    match err {
        SessionRuntimeError::Store(store_err) => map_session_store_error(store_err),
        SessionRuntimeError::NoStoredSessionForProject { .. } => {
            io::Error::new(io::ErrorKind::NotFound, err.to_string())
        }
    }
}

fn map_session_store_error(err: SessionStoreError) -> io::Error {
    match err {
        SessionStoreError::Io(err) => err,
        SessionStoreError::NotFound { .. } => io::Error::new(io::ErrorKind::NotFound, err),
        SessionStoreError::Parse(_)
        | SessionStoreError::Validation(_)
        | SessionStoreError::UnsupportedFormat { .. }
        | SessionStoreError::OnlyUnsupportedSessions { .. } => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::session_runtime::StartupSessionMode;
    use crate::auth::SecretValue;
    use crate::project::Project;
    use crate::provider::openai::OpenAiProvider;
    use crate::session_store::SessionStore;
    use std::num::NonZeroUsize;
    use std::path::Path;

    fn session_store() -> SessionStore {
        SessionStore::new(
            std::env::temp_dir(),
            Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap(),
        )
    }

    fn started_session() -> (SessionRuntime, Session) {
        SessionRuntime::start(session_store(), StartupSessionMode::New).unwrap()
    }

    #[tokio::test]
    async fn app_runtime_handles_root_question_and_delivers_two_children() {
        use crate::agent::types::{ResultDeliveryState, Turn};
        use serde_json::{Value, json};
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                requests_tx.send(body.clone()).unwrap();
                let root = body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "spawn_agent");
                let continued = body["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["type"] == "function_call_output");
                let mut events = Vec::new();
                if root && !continued {
                    events.push(json!({"type":"response.output_item.added", "item":{
                        "type":"function_call", "id":"question", "call_id":"question",
                        "name":"question"
                    }}));
                    events.push(json!({"type":"response.output_item.done", "item":{
                        "type":"function_call", "id":"question",
                        "arguments": json!({"questions":[{"id":"scope", "question":"Continue?", "options":[{"label":"Yes"}]}]}).to_string()
                    }}));
                    for number in 1..=2 {
                        let id = format!("child_{number}");
                        events.push(json!({"type":"response.output_item.added", "item":{
                            "type":"function_call", "id":id, "call_id":id,
                            "name":"spawn_agent"
                        }}));
                        events.push(json!({"type":"response.output_item.done", "item":{
                            "type":"function_call", "id":id,
                            "arguments": json!({"description":format!("Child {number}"),
                                "prompt":format!("Complete assignment {number}")}).to_string()
                        }}));
                    }
                } else {
                    events.push(json!({"type":"response.output_text.delta",
                        "delta":if root { "root continues" } else { "child completed" }}));
                }
                events.push(json!({"type":"response.completed"}));
                let stream = events
                    .into_iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect::<String>();
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(stream)
            })
            .mount(&server)
            .await;
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenAi,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let (session_runtime, session) = SessionRuntime::start(
            SessionStore::new(
                state.path().into(),
                Project::from_cwd(workspace.path()).unwrap(),
            ),
            StartupSessionMode::New,
        )
        .unwrap();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider: ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key_at(SecretValue::from("test"), server.uri()).unwrap(),
            ),
            initial_settings: CallSettings::default(),
            session_runtime,
            session,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            workspace_root: workspace.path().into(),
            shell: PathBuf::from("/bin/sh"),
            catalog: Arc::new(AgentCatalog::default()),
            auth_path: PathBuf::from("/unused/auth.json"),
            skills: Default::default(),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();
        let root_id = app.agent.initial_session.id();
        let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
        let task = app.agent.spawn(command_rx, event_tx);
        command_tx
            .send(Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "Delegate two assignments and continue".into(),
            })
            .unwrap();
        let first_request =
            tokio::time::timeout(std::time::Duration::from_secs(5), requests_rx.recv())
                .await
                .unwrap()
                .unwrap();
        for name in ["spawn_agent", "stop_agent", "skill", "todo", "question"] {
            assert!(
                first_request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name),
                "app must advertise {name}"
            );
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut completed_children = std::collections::HashSet::new();
            let mut delivered = false;
            let mut question_completed = false;
            while let Some(event) = event_rx.recv().await {
                if let AgentEvent::SessionEvent { session_id, event, .. } = event
                    && let AgentEvent::SessionSnapshot(session) = *event {
                    if session_id != root_id && session.delegation().is_some_and(|d| d.is_settled()) {
                        completed_children.insert(session_id);
                    }
                    if session_id == root_id {
                        // The root's question waits in its snapshot until it is answered:
                        // decline it as soon as it is listed, then wait for it to settle.
                        if let Some((tool_item_id, _)) = session.asked_questions().into_iter().next() {
                            command_tx.send(Command::QuestionResponse(crate::agent::protocol::QuestionResponse {
                                id: crate::agent::protocol::QuestionId { session_id: root_id, tool_item_id },
                                reply: crate::agent::question::QuestionReply::Declined {},
                            })).unwrap();
                        }
                        question_completed |= session.turns().iter().any(|turn| matches!(turn,
                            Turn::Assistant(turn) if turn.items().iter().any(|item| matches!(item,
                                crate::agent::types::Item::Tool(tool)
                                    if tool.name() == "question" && tool.status() == crate::agent::types::ToolItemStatus::Completed))));
                        let results = session.turns().iter().filter(|turn| matches!(turn,
                            Turn::DelegatedResult(turn) if turn.attribution().delivery == ResultDeliveryState::Accepted)).count();
                        let continued = session.turns().iter().any(|turn| matches!(turn,
                            Turn::Assistant(turn) if turn.response_text().contains("root continues")));
                        delivered |= results == 2 && continued;
                    }
                }
                if completed_children.len() == 2 && delivered && question_completed { break; }
            }
            assert_eq!(completed_children.len(), 2);
            assert!(delivered);
            assert!(question_completed);
        }).await.expect("app must finish both delegated assignments");
        let mut child_requests = 0;
        while let Ok(request) = requests_rx.try_recv() {
            let names = request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect::<Vec<_>>();
            if !names.contains(&"spawn_agent") {
                child_requests += 1;
                assert!(
                    !names.contains(&"question"),
                    "children cannot ask questions"
                );
                assert!(names.contains(&"todo") && names.contains(&"skill"));
            }
        }
        assert_eq!(child_requests, 2);
        command_tx.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while event_rx.recv().await.is_some() {}
            task.await.unwrap().unwrap();
        })
        .await
        .expect("app shutdown must join the runtime");
    }

    #[test]
    fn nested_git_startup_scopes_tools_and_picker_to_the_whole_worktree() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let launch = root.join("nested");
        std::fs::create_dir(&launch).unwrap();
        std::fs::write(root.join("sibling.txt"), "sibling").unwrap();
        let repo_root = crate::project::resolve_git_repo_root(&launch)
            .unwrap()
            .unwrap();
        let project = Project::from_git_paths(&repo_root, &root.join(".git"), None).unwrap();
        let workspace_root = project.workspace_root(&launch).to_path_buf();
        let state = tempfile::tempdir().unwrap();
        let config = Config::default();
        let (session_runtime, session) = SessionRuntime::start(
            SessionStore::new(state.path().to_path_buf(), project),
            StartupSessionMode::New,
        )
        .unwrap();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider: ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            initial_settings: CallSettings::default(),
            session_runtime,
            session,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root,
            shell: PathBuf::from("/bin/sh"),
            catalog: Arc::new(AgentCatalog::default()),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(app.agent.workspace_root, root);
        assert_eq!(
            app.ui.selection_metadata.current_working_directory,
            root.display().to_string()
        );
        let resolver = crate::tool::WorkspaceResolver::new(&app.agent.workspace_root).unwrap();
        assert_eq!(
            resolver.resolve("sibling.txt").unwrap().execution_path(),
            root.join("sibling.txt")
        );
        assert_eq!(
            resolver.resolve("new.txt").unwrap().execution_path(),
            root.join("new.txt")
        );
        let outside = state.path().canonicalize().unwrap().join("outside.txt");
        assert!(matches!(
            resolver.resolve(outside),
            Err(crate::tool::ToolFailure::OutsideWorkspace)
        ));
    }

    #[test]
    fn app_construction_passes_selection_metadata_into_ui_state() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenRouter,
                "moonshotai/kimi-k2.6",
            ),
            tools: crate::config::ToolsConfig {
                limits: ToolLimits {
                    concurrent_tools: NonZeroUsize::new(2).unwrap(),
                    ..ToolLimits::default()
                },
            },
            ..Config::default()
        };

        let (session_runtime, session) = started_session();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model(
                "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
            ),
            session_runtime,
            session,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root: PathBuf::from("/tmp/projects/miso"),
            shell: PathBuf::from("/bin/sh"),
            catalog: Arc::new(AgentCatalog::default()),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(
            app.ui.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            app.ui.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
        assert_eq!(app.ui.selection_metadata.current_mode, "code");
        assert_eq!(
            app.ui.selection_metadata.current_working_directory,
            "/tmp/projects/miso"
        );
        assert_eq!(app.agent.shell, PathBuf::from("/bin/sh"));
        assert_eq!(app.agent.tool_limits.concurrent_tools.get(), 2);
        assert_eq!(
            app.ui
                .selection_metadata
                .modes
                .iter()
                .map(|mode| (mode.id.as_str(), mode.label.as_str()))
                .collect::<Vec<_>>(),
            [("code", "Code"), ("plan", "Plan")]
        );
    }

    #[test]
    fn app_construction_passes_startup_metadata_into_ui_state() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenRouter,
                "moonshotai/kimi-k2.6",
            ),
            theme: "catppuccin".to_string(),
            ..Config::default()
        };

        let (session_runtime, session) = started_session();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model(
                "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
            ),
            session_runtime,
            session,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root: PathBuf::from("/tmp/projects/miso"),
            shell: PathBuf::from("/bin/sh"),
            catalog: Arc::new(AgentCatalog::default()),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(
            app.ui.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            app.ui.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
        assert_eq!(app.ui.selection_metadata.current_theme, "catppuccin");
        assert!(
            !app.ui
                .selection_metadata
                .current_working_directory
                .is_empty()
        );
    }

    #[test]
    fn miso_agent_uses_configured_call_settings() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let settings = CallSettings {
            model: "openai/o3-mini".parse().unwrap(),
            reasoning_effort: Some(crate::agent::types::Effort::High),
        };

        let (session_runtime, _) = started_session();
        let session = Session::with_settings(settings.clone());
        let agent = MisoAgent::new(
            provider,
            settings,
            session_runtime,
            session,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            Arc::new(AgentCatalog::default()),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert_eq!(
            agent.initial_settings.model,
            "openai/o3-mini".parse().unwrap()
        );
        assert_eq!(
            agent.initial_session.settings().model,
            "openai/o3-mini".parse().unwrap()
        );
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }

    #[test]
    fn miso_agent_stores_configured_prompt_modes() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let modes = PromptModeRegistry::with_configured(vec![
            crate::prompt::PromptMode::new("review", "Review", "review system").unwrap(),
        ]);

        let (session_runtime, session) = started_session();
        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_runtime,
            session,
            modes,
            "review".to_string(),
            InstructionSet::default(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            Arc::new(AgentCatalog::default()),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert!(agent.prompt_modes.get("review").is_some());
        assert_eq!(agent.initial_mode_id, "review");
    }

    #[test]
    fn miso_agent_stores_loaded_instruction_context() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let instructions = InstructionSet::new(vec![crate::instructions::InstructionFile::new(
            crate::instructions::InstructionScope::Global,
            "AGENTS.md",
            "global",
        )]);

        let (session_runtime, session) = started_session();
        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_runtime,
            session,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            instructions.clone(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            Arc::new(AgentCatalog::default()),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert_eq!(agent.instruction_set, instructions);
    }

    #[test]
    fn miso_agent_stores_the_explicit_startup_workspace_root() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let workspace_root = std::path::PathBuf::from("/tmp/projects/miso");

        let (session_runtime, session) = started_session();
        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_runtime,
            session,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            workspace_root.clone(),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            Arc::new(AgentCatalog::default()),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert_eq!(agent.workspace_root, workspace_root);
    }
}
