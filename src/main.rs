use std::sync::OnceLock;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

static TRACING_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

#[derive(Debug, PartialEq)]
struct StartupConfig {
    config: miso::config::Config,
    prompt_modes: miso::prompt::PromptModeRegistry,
    deferred_error: Option<String>,
}

fn startup_error(kind: std::io::ErrorKind, err: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(kind, err.to_string())
}

fn startup_session_mode(
    command: &miso::cli::Command,
) -> Option<miso::agent::live_session::StartupSessionMode> {
    match command {
        miso::cli::Command::Run => Some(miso::agent::live_session::StartupSessionMode::New),
        miso::cli::Command::Continue => {
            Some(miso::agent::live_session::StartupSessionMode::Continue)
        }
        miso::cli::Command::Resume(session_id) => Some(
            miso::agent::live_session::StartupSessionMode::Resume(*session_id),
        ),
        miso::cli::Command::AuthOpenAi | miso::cli::Command::AuthOpenRouter => None,
    }
}

fn command_defers_config_errors(command: &miso::cli::Command) -> bool {
    matches!(
        command,
        miso::cli::Command::AuthOpenAi | miso::cli::Command::AuthOpenRouter
    )
}

fn resolve_startup_config(
    command: &miso::cli::Command,
    config_result: Result<miso::config::Config, miso::config::ConfigError>,
) -> Result<StartupConfig, miso::config::ConfigError> {
    match config_result {
        Ok(config) => Ok(StartupConfig {
            config,
            prompt_modes: miso::prompt::PromptModeRegistry::built_in(),
            deferred_error: None,
        }),
        Err(err) if command_defers_config_errors(command) => Ok(StartupConfig {
            config: miso::config::Config::default(),
            prompt_modes: miso::prompt::PromptModeRegistry::built_in(),
            deferred_error: Some(err.to_string()),
        }),
        Err(err) => Err(err),
    }
}

fn load_startup_config(
    command: &miso::cli::Command,
    config_path: &std::path::Path,
) -> Result<StartupConfig, miso::config::ConfigError> {
    let mut startup =
        resolve_startup_config(command, miso::config::Config::load_from(config_path))?;
    if startup.deferred_error.is_none() {
        match startup.config.load_prompt_mode_registry(config_path) {
            Ok(prompt_modes) => startup.prompt_modes = prompt_modes,
            Err(err) if command_defers_config_errors(command) => {
                startup.deferred_error = Some(err.to_string());
            }
            Err(err) => return Err(err),
        }
    }
    Ok(startup)
}

async fn resolve_startup_state(
    config: &miso::config::Config,
    auth_path: &std::path::Path,
    auth_store: &miso::auth::AuthStore,
    stored_model: Option<&miso::config::ModelId>,
) -> std::io::Result<(
    miso::provider::factory::ActiveProvider,
    miso::agent::types::CallSettings,
)> {
    let resolved_auth = miso::auth::resolve_credentials_for_startup(config, auth_store, auth_path)
        .await
        .map_err(|e| match stored_model {
            // Name the session's Model ID so the user can tell which provider's Credential failed.
            Some(model) => startup_error(std::io::ErrorKind::InvalidInput, format!("{model}: {e}")),
            None => startup_error(std::io::ErrorKind::InvalidInput, e),
        })?;
    let provider = miso::provider::factory::build_provider(config, &resolved_auth, auth_path)
        .map_err(|e| startup_error(std::io::ErrorKind::InvalidInput, e))?;
    let initial_settings = miso::agent::types::CallSettings {
        model: config.model.clone(),
        reasoning_effort: config.reasoning_effort,
    };
    Ok((provider, initial_settings))
}

fn init_tracing(config: &miso::config::Config) {
    let log_level = std::env::var("RUST_LOG").unwrap_or_else(|_| config.log_level.clone());

    let env_filter = EnvFilter::new(&log_level);

    let log_path = miso::config::log_path();
    if let Some(dir) = log_path.parent() {
        std::fs::create_dir_all(dir).expect("Failed to create log directory");
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap_or_else(|e| panic!("Failed to open {}: {e}", log_path.display()));
    let (non_blocking, guard) = tracing_appender::non_blocking(file);

    TRACING_GUARD
        .set(guard)
        .expect("Failed to set tracing guard");

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt::layer().with_writer(non_blocking).with_ansi(false))
        .init();
    tracing::info!("tracing initialized");
}

fn main() -> std::io::Result<()> {
    let command = match miso::cli::parse_from(std::env::args_os()) {
        Ok(command) => command,
        Err(err) => {
            let kind = err.kind();
            err.print().map_err(std::io::Error::other)?;
            if matches!(
                kind,
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                return Ok(());
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid CLI arguments",
            ));
        }
    };
    let config_path = miso::config::config_path();
    let startup_config = match load_startup_config(&command, &config_path) {
        Ok(startup_config) => startup_config,
        Err(err) => {
            init_tracing(&miso::config::Config::default());
            tracing::error!(config_path = %config_path.display(), error = %err, "failed to load config");
            return Err(startup_error(std::io::ErrorKind::InvalidData, err));
        }
    };
    init_tracing(&startup_config.config);
    if let Some(err) = startup_config.deferred_error.as_deref() {
        tracing::warn!(
            config_path = %config_path.display(),
            command = ?command,
            error = %err,
            "config load failed; continuing with default tracing config"
        );
    } else {
        tracing::info!(config_path = %config_path.display(), "loaded config");
    }
    match command {
        miso::cli::Command::Run => {}
        miso::cli::Command::Continue => {}
        miso::cli::Command::Resume(_) => {}
        miso::cli::Command::AuthOpenAi => {
            let auth_path = miso::auth::auth_store_path().map_err(|e| {
                tracing::error!(error = %e, "failed to resolve auth store path");
                startup_error(std::io::ErrorKind::InvalidData, e)
            })?;
            miso::cli::run_openai_auth_command(auth_path, |auth_path| {
                miso::auth::openai_oauth::authorize_and_store(auth_path)
            })
            .map_err(|e| {
                tracing::error!(error = %e, "openai auth command failed");
                std::io::Error::other(e.to_string())
            })?;
            return Ok(());
        }
        miso::cli::Command::AuthOpenRouter => {
            let auth_path = miso::auth::auth_store_path().map_err(|e| {
                tracing::error!(error = %e, "failed to resolve auth store path");
                startup_error(std::io::ErrorKind::InvalidData, e)
            })?;
            miso::cli::run_openrouter_auth_command(
                auth_path,
                miso::cli::prompt_for_openrouter_api_key,
            )
            .map_err(|e| {
                tracing::error!(error = %e, "openrouter auth command failed");
                std::io::Error::other(e.to_string())
            })?;
            return Ok(());
        }
    }

    let prompt_modes = startup_config.prompt_modes;
    let config = startup_config.config;
    let auth_path = miso::auth::auth_store_path().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve auth store path");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let auth_store = miso::auth::load_auth_store(&auth_path).map_err(|e| {
        tracing::error!(error = %e, "failed to load auth store");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let current_working_directory = std::env::current_dir().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve current working directory");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let canonical_launch_cwd = current_working_directory.canonicalize().map_err(|e| {
        tracing::error!(error = %e, "failed to canonicalize startup working directory");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let project = miso::project::Project::resolve().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve project");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let project_repo_root = project.repo_root().map(std::path::Path::to_path_buf);
    let workspace_root = project.workspace_root(&canonical_launch_cwd).to_path_buf();
    let catalog = std::sync::Arc::new(miso::agent::definitions::AgentCatalog::load(
        &config_path,
        &workspace_root,
    ));
    for diagnostic in catalog.diagnostics() {
        tracing::warn!(agent_file = %diagnostic.path.display(), warning = %diagnostic.message,
            "skipped agent definition");
    }
    let shell = miso::agent::shell::resolved_shell();
    let session_store = miso::session_store::SessionStore::from_config_root(
        config_path
            .parent()
            .expect("config path always has a parent")
            .to_path_buf(),
        project,
    );
    let instruction_set = load_startup_instruction_set(
        &config_path,
        &current_working_directory,
        project_repo_root.as_deref(),
    );
    let skills = std::sync::Arc::new(miso::skills::SkillCatalog::discover(
        std::env::home_dir().as_deref(),
        &canonical_launch_cwd,
        project_repo_root.as_deref(),
        &config.tools.limits,
    ));
    for diagnostic in skills.diagnostics() {
        tracing::warn!(path = %diagnostic.path.display(), message = %diagnostic.message, "skill discovery failed");
    }
    let startup_mode = startup_session_mode(&command).expect("auth commands already returned");
    let stored_model = miso::agent::live_session::LiveSession::validate_startup(
        &session_store,
        startup_mode,
    )
    .map_err(|e| {
        tracing::error!(error = %e, command = ?command, "failed to validate startup session");
        match e {
            miso::agent::live_session::LiveSessionError::Store(err) => match err {
                miso::session_store::SessionStoreError::Io(err) => err,
                miso::session_store::SessionStoreError::NotFound { .. } => {
                    startup_error(std::io::ErrorKind::NotFound, err)
                }
                miso::session_store::SessionStoreError::Parse(_)
                | miso::session_store::SessionStoreError::Validation(_)
                | miso::session_store::SessionStoreError::UnsupportedFormat { .. }
                | miso::session_store::SessionStoreError::OnlyUnsupportedSessions { .. } => {
                    startup_error(std::io::ErrorKind::InvalidData, err)
                }
            },
            miso::agent::live_session::LiveSessionError::NoStoredSessionForProject { .. } => {
                startup_error(std::io::ErrorKind::NotFound, e)
            }
        }
    })?;
    let config = miso::agent::live_session::overlay_session_model(config, stored_model.as_ref());

    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    let (provider, initial_settings) = runtime
        .block_on(resolve_startup_state(
            &config,
            &auth_path,
            &auth_store,
            stored_model.as_ref(),
        ))
        .map_err(|e| {
            tracing::error!(error = %e, "failed to resolve startup state");
            e
        })?;
    runtime
        .block_on(run_app(AppOpts {
            config,
            provider,
            initial_settings,
            session_store,
            startup_mode,
            prompt_modes,
            instruction_set,
            skills,
            workspace_root,
            shell,
            catalog,
            auth_path,
            config_path,
        }))
        .map_err(|e| {
            tracing::error!(error = %e, "application exited with error");
            e
        })
}

fn load_startup_instruction_set(
    config_path: &std::path::Path,
    current_working_directory: &std::path::Path,
    project_repo_root: Option<&std::path::Path>,
) -> miso::instructions::InstructionSet {
    let global = miso::instructions::discover_global_instruction_files(config_path);
    let project = miso::instructions::discover_project_instruction_files(
        current_working_directory,
        project_repo_root,
    );

    for warning in global.warnings.iter().chain(project.warnings.iter()) {
        tracing::warn!(
            instruction_file = %warning.path_label,
            warning = %warning.message,
            "skipped instruction file"
        );
    }

    let files = global
        .instructions
        .files()
        .iter()
        .chain(project.instructions.files().iter())
        .cloned()
        .collect();
    miso::instructions::InstructionSet::new(files)
}

struct AppOpts {
    config: miso::config::Config,
    provider: miso::provider::factory::ActiveProvider,
    initial_settings: miso::agent::types::CallSettings,
    session_store: miso::session_store::SessionStore,
    startup_mode: miso::agent::live_session::StartupSessionMode,
    prompt_modes: miso::prompt::PromptModeRegistry,
    instruction_set: miso::instructions::InstructionSet,
    skills: std::sync::Arc<miso::skills::SkillCatalog>,
    workspace_root: std::path::PathBuf,
    shell: std::path::PathBuf,
    catalog: std::sync::Arc<miso::agent::definitions::AgentCatalog>,
    auth_path: std::path::PathBuf,
    config_path: std::path::PathBuf,
}

async fn run_app(opts: AppOpts) -> std::io::Result<()> {
    let AppOpts {
        config,
        provider,
        initial_settings,
        session_store,
        startup_mode,
        prompt_modes,
        instruction_set,
        skills,
        workspace_root,
        shell,
        catalog,
        auth_path,
        config_path,
    } = opts;
    tracing::info!("main started");
    let theme = miso::ui::theme::resolve(&config.theme);

    tracing::info!("creating app");
    let app = miso::app::MisoApp::new(miso::app::MisoAppInputs {
        theme,
        provider,
        initial_settings,
        session_store,
        startup_mode,
        config: &config,
        prompt_modes,
        instruction_set,
        skills,
        workspace_root,
        shell,
        catalog,
        auth_path,
        config_path,
    })?;
    tracing::info!("app created, running");
    app.run().await?;
    tracing::info!("app finished");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso::agent::types::Effort;
    use miso::auth::{AuthRecord, AuthStore, SecretValue};
    use miso::config::Config;
    use std::error::Error;

    #[test]
    fn auth_command_config_failures_fall_back_to_default_tracing_config() {
        let startup = resolve_startup_config(
            &miso::cli::Command::AuthOpenAi,
            Err(miso::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap();

        assert_eq!(startup.config, Config::default());
        assert_eq!(startup.deferred_error.as_deref(), Some("bad config"));
    }

    #[test]
    fn run_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Run,
            Err(miso::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    #[test]
    fn continue_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Continue,
            Err(miso::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    #[test]
    fn resume_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Resume(uuid::Uuid::new_v4()),
            Err(miso::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    #[tokio::test]
    async fn successful_startup_passes_resolved_active_model_into_call_settings() {
        let config = Config {
            model: miso::config::ModelId::from_legacy(
                miso::config::ProviderKind::OpenRouter,
                "moonshotai/kimi-k2.6",
            ),
            reasoning_effort: Some(Effort::High),
            ..Config::default()
        };
        let mut auth_store = AuthStore::default();
        auth_store.insert(
            "openrouter",
            AuthRecord::ApiKey {
                key: SecretValue::from("sk-or-123"),
            },
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let (_provider, settings) = resolve_startup_state(&config, &path, &auth_store, None)
            .await
            .unwrap();

        assert_eq!(
            settings.model,
            "openrouter/moonshotai/kimi-k2.6".parse().unwrap()
        );
        assert_eq!(settings.reasoning_effort, Some(Effort::High));
    }

    #[tokio::test]
    async fn fail_fast_config_and_auth_errors_stop_before_tui_initialization() {
        let config = Config::default();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let err = resolve_startup_state(&config, &path, &AuthStore::default(), None)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            "OpenAI credentials not found; run 'miso auth openai' or set OPENAI_API_KEY"
        );
        assert!(err.source().is_none());
    }

    #[tokio::test]
    async fn startup_reports_clock_errors_without_panicking() {
        let config = Config::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let mut auth_store = AuthStore::default();
        auth_store.insert(
            miso::config::OPENAI_OAUTH_PROVIDER,
            AuthRecord::OAuth {
                access: SecretValue::from("access"),
                refresh: SecretValue::from("refresh"),
                expires: 1_000,
                account_id: Some("acct-1".to_string()),
            },
        );

        let err = miso::auth::resolve_credentials_for_startup_with(
            &config,
            &auth_store,
            &path,
            |_| None,
            || {
                Err(miso::auth::AuthError::OAuth(
                    "system clock error".to_string(),
                ))
            },
            |_refresh| async {
                Ok(miso::auth::openai_oauth::RefreshTokenResponse {
                    id_token: None,
                    access_token: "new-access".to_string(),
                    refresh_token: Some("new-refresh".to_string()),
                    expires_in: Some(3600),
                })
            },
        )
        .await
        .unwrap_err();

        assert_eq!(err.to_string(), "system clock error");
    }

    #[tokio::test]
    async fn credential_failure_for_a_stored_provider_names_the_session_model_id() {
        let stored: miso::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
        let config = Config {
            model: stored.clone(),
            ..Config::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let err = resolve_startup_state(&config, &path, &AuthStore::default(), Some(&stored))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(
            err.to_string()
                .starts_with("openrouter/moonshotai/kimi-k3: "),
            "{err}"
        );
    }

    #[test]
    fn run_command_maps_to_new_startup_mode() {
        assert_eq!(
            startup_session_mode(&miso::cli::Command::Run),
            Some(miso::agent::live_session::StartupSessionMode::New)
        );
    }

    #[test]
    fn continue_command_maps_to_continue_startup_mode() {
        assert_eq!(
            startup_session_mode(&miso::cli::Command::Continue),
            Some(miso::agent::live_session::StartupSessionMode::Continue)
        );
    }

    #[test]
    fn resume_command_maps_to_resume_startup_mode() {
        let session_id = uuid::Uuid::new_v4();

        assert_eq!(
            startup_session_mode(&miso::cli::Command::Resume(session_id)),
            Some(miso::agent::live_session::StartupSessionMode::Resume(
                session_id
            ))
        );
    }

    #[test]
    fn auth_commands_have_no_startup_mode() {
        assert_eq!(startup_session_mode(&miso::cli::Command::AuthOpenAi), None);
        assert_eq!(
            startup_session_mode(&miso::cli::Command::AuthOpenRouter),
            None
        );
    }

    #[test]
    fn prompt_mode_load_failures_remain_fatal_for_run_command() {
        let tempdir = tempfile::tempdir().unwrap();
        let config_path = tempdir.path().join("miso.toml");
        std::fs::write(&config_path, "mode = \"review\"\n").unwrap();

        let err = load_startup_config(&miso::cli::Command::Run, &config_path).unwrap_err();

        assert_eq!(
            err.to_string(),
            "unsupported mode 'review'; configured modes: code, plan"
        );
    }

    #[test]
    fn auth_commands_defer_prompt_load_failures() {
        let tempdir = tempfile::tempdir().unwrap();
        let config_path = tempdir.path().join("miso.toml");
        std::fs::write(&config_path, "mode = \"review\"\n").unwrap();

        let startup = load_startup_config(&miso::cli::Command::AuthOpenAi, &config_path).unwrap();

        assert_eq!(startup.config.mode, "review");
        assert!(
            startup
                .deferred_error
                .unwrap()
                .contains("unsupported mode 'review'")
        );
    }
}
