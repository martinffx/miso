use std::io;
use std::path::PathBuf;

use tokio::task::JoinHandle;

use crate::agent::loop_task::agent_task_with_skills;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::{SessionRuntime, SessionRuntimeError, StartupSessionMode};
use crate::agent::types::{CallSettings, Session};
use crate::config::{Config, ToolLimits};
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ActiveProvider;
use crate::session_store::{SessionStore, SessionStoreError};
use crate::ui::realm::{
    AgentCommandSink, AgentEventReceiver, ModeCatalogEntry, Model, StartupSelectionMetadata,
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
            session_store,
            startup_mode,
            config,
            prompt_modes,
            instruction_set,
            skills,
            workspace_root,
            shell,
        } = inputs;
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
                selection_metadata: StartupSelectionMetadata {
                    skills: skills.clone(),
                    provider_profile: config.provider.clone(),
                    current_model: config.model.clone(),
                    current_theme,
                    current_working_directory: workspace_root.display().to_string(),
                    modes: mode_entries,
                    current_mode: config.mode.clone(),
                    file_reference_git_timeout_ms: config.file_reference_git_timeout_ms,
                },
            },
            agent: MisoAgent::new(
                provider,
                initial_settings,
                session_store,
                startup_mode,
                prompt_modes,
                config.mode.clone(),
                instruction_set,
                workspace_root,
                shell,
                config.tools.limits.clone(),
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
    pub session_store: SessionStore,
    pub startup_mode: StartupSessionMode,
    pub config: &'a Config,
    pub prompt_modes: PromptModeRegistry,
    pub instruction_set: InstructionSet,
    pub skills: std::sync::Arc<crate::skills::SkillCatalog>,
    pub workspace_root: PathBuf,
    pub shell: PathBuf,
}

pub struct MisoUi {
    theme: UiTheme,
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
        tokio::task::spawn_blocking(move || {
            let mut model =
                Model::new_with_io(command_sink, agent_events, theme, selection_metadata)?;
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
}

impl MisoAgent {
    #[expect(
        clippy::too_many_arguments,
        reason = "Agent startup dependencies are explicit and constructing a second inputs struct adds no domain value."
    )]
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        session_store: SessionStore,
        startup_mode: StartupSessionMode,
        prompt_modes: PromptModeRegistry,
        initial_mode_id: String,
        instruction_set: InstructionSet,
        workspace_root: PathBuf,
        shell: PathBuf,
        tool_limits: ToolLimits,
    ) -> io::Result<Self> {
        let (session_runtime, mut initial_session) =
            SessionRuntime::start(session_store, startup_mode)
                .map_err(map_session_runtime_error)?;
        initial_session.replace_settings(initial_settings.clone());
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
        tokio::spawn(agent_task_with_skills(
            command_rx,
            event_tx,
            self.provider,
            self.initial_settings,
            self.initial_session,
            self.session_runtime,
            self.prompt_modes,
            self.initial_mode_id,
            self.instruction_set,
            self.workspace_root,
            self.shell,
            self.tool_limits,
            self.skills,
        ))
    }
}

fn map_session_runtime_error(err: SessionRuntimeError) -> io::Error {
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
        SessionStoreError::Parse(_) | SessionStoreError::Validation(_) => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;
    use crate::project::Project;
    use crate::provider::openai::OpenAiProvider;
    use std::path::Path;

    fn session_store() -> SessionStore {
        SessionStore::new(
            std::env::temp_dir(),
            Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap(),
        )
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
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider: ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            initial_settings: CallSettings::default(),
            session_store: SessionStore::new(state.path().to_path_buf(), project),
            startup_mode: StartupSessionMode::New,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root,
            shell: PathBuf::from("/bin/sh"),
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
            provider: crate::config::OPENROUTER_PROVIDER.to_string(),
            model: "moonshotai/kimi-k2.6".to_string(),
            tools: crate::config::ToolsConfig {
                limits: ToolLimits {
                    concurrent_tools: 2,
                    ..ToolLimits::default()
                },
            },
            ..Config::default()
        };

        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model("moonshotai/kimi-k2.6"),
            session_store: session_store(),
            startup_mode: StartupSessionMode::New,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root: PathBuf::from("/tmp/projects/miso"),
            shell: PathBuf::from("/bin/sh"),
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
        assert_eq!(app.agent.tool_limits.concurrent_tools, 2);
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
            provider: crate::config::OPENROUTER_PROVIDER.to_string(),
            model: "moonshotai/kimi-k2.6".to_string(),
            theme: "catppuccin".to_string(),
            ..Config::default()
        };

        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model("moonshotai/kimi-k2.6"),
            session_store: session_store(),
            startup_mode: StartupSessionMode::New,
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            instruction_set: InstructionSet::default(),
            skills: Default::default(),
            workspace_root: PathBuf::from("/tmp/projects/miso"),
            shell: PathBuf::from("/bin/sh"),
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
            model: "o3-mini".to_string(),
            reasoning_effort: Some(crate::agent::types::Effort::High),
        };

        let agent = MisoAgent::new(
            provider,
            settings,
            session_store(),
            StartupSessionMode::New,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
        )
        .unwrap();

        assert_eq!(agent.initial_settings.model, "o3-mini");
        assert_eq!(agent.initial_session.settings().model, "o3-mini");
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

        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_store(),
            StartupSessionMode::New,
            modes,
            "review".to_string(),
            InstructionSet::default(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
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

        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_store(),
            StartupSessionMode::New,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            instructions.clone(),
            PathBuf::from("/tmp/projects/miso"),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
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

        let agent = MisoAgent::new(
            provider,
            CallSettings::default(),
            session_store(),
            StartupSessionMode::New,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            workspace_root.clone(),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
        )
        .unwrap();

        assert_eq!(agent.workspace_root, workspace_root);
    }
}
