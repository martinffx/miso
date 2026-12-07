use std::sync::Mutex;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

static TRACING_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);

/// Writes out the log lines still buffered. Statics are never dropped, so `main` calls this before
/// it returns, and a path that calls `process::exit` (which runs no destructors) calls it first.
fn flush_tracing() {
    drop(TRACING_GUARD.lock().ok().and_then(|mut guard| guard.take()));
}

#[derive(Debug, PartialEq)]
struct StartupConfig {
    prompt_modes: miso::prompt::PromptModeRegistry,
    load: ConfigLoad,
}

/// How the config load went: fully loaded, or failed in a way only auth commands survive.
#[derive(Debug, PartialEq)]
enum ConfigLoad {
    Loaded(Box<miso::config::LoadedConfig>),
    Deferred {
        config: Box<miso::config::Config>,
        error: String,
    },
}

impl StartupConfig {
    fn config(&self) -> &miso::config::Config {
        match &self.load {
            ConfigLoad::Loaded(loaded) => &loaded.config,
            ConfigLoad::Deferred { config, .. } => config,
        }
    }

    fn deferred_error(&self) -> Option<&str> {
        match &self.load {
            ConfigLoad::Loaded(_) => None,
            ConfigLoad::Deferred { error, .. } => Some(error),
        }
    }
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
        miso::cli::Command::AuthOpenAi
        | miso::cli::Command::AuthOpenRouter
        | miso::cli::Command::AuthLogout(_) => None,
        #[cfg(feature = "daemon")]
        miso::cli::Command::Daemon => None,
    }
}

fn startup_session_error(
    command: &miso::cli::Command,
    e: miso::agent::live_session::LiveSessionError,
) -> std::io::Error {
    tracing::error!(error = %e, command = ?command, "failed to validate startup session");
    miso::startup::map_live_session_error(e)
}

fn startup_resolve_error(
    command: &miso::cli::Command,
    e: miso::startup::StartupError,
) -> std::io::Error {
    match e {
        miso::startup::StartupError::Session(e) => startup_session_error(command, e),
        miso::startup::StartupError::Project(e) => {
            tracing::error!(error = %e, command = ?command, "failed to resolve project context");
            let kind = match e {
                miso::project::ProjectError::MissingWorkspaceRoot(_) => {
                    std::io::ErrorKind::NotFound
                }
                miso::project::ProjectError::Io(_)
                | miso::project::ProjectError::Git { .. }
                | miso::project::ProjectError::InvalidOrigin(_) => std::io::ErrorKind::InvalidData,
            };
            startup_error(kind, e)
        }
    }
}

fn command_defers_config_errors(command: &miso::cli::Command) -> bool {
    matches!(
        command,
        miso::cli::Command::AuthOpenAi
            | miso::cli::Command::AuthOpenRouter
            | miso::cli::Command::AuthLogout(_)
    )
}

fn resolve_startup_config(
    command: &miso::cli::Command,
    config_result: Result<miso::config::LoadedConfig, miso::config::ConfigError>,
) -> Result<StartupConfig, miso::config::ConfigError> {
    let prompt_modes = miso::prompt::PromptModeRegistry::built_in();
    match config_result {
        Ok(loaded) => Ok(StartupConfig {
            prompt_modes,
            load: ConfigLoad::Loaded(Box::new(loaded)),
        }),
        Err(err) if command_defers_config_errors(command) => Ok(StartupConfig {
            prompt_modes,
            load: ConfigLoad::Deferred {
                config: Box::new(miso::config::Config::default()),
                error: err.to_string(),
            },
        }),
        Err(err) => Err(err),
    }
}

fn load_startup_config(
    command: &miso::cli::Command,
    config_path: &std::path::Path,
) -> Result<StartupConfig, miso::config::ConfigError> {
    let mut startup = resolve_startup_config(
        command,
        miso::config::Config::load_with_state_from(config_path),
    )?;
    startup.load = match startup.load {
        ConfigLoad::Loaded(loaded) => match loaded.config.load_prompt_mode_registry(config_path) {
            Ok(prompt_modes) => {
                startup.prompt_modes = prompt_modes;
                ConfigLoad::Loaded(loaded)
            }
            Err(err) if command_defers_config_errors(command) => ConfigLoad::Deferred {
                config: Box::new(loaded.config),
                error: err.to_string(),
            },
            Err(err) => return Err(err),
        },
        deferred => deferred,
    };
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

fn init_tracing(config: &miso::config::Config, command: &miso::cli::Command) {
    let (log_level, _) =
        miso::config::effective_log_filter(&config.log_level, |key| std::env::var(key).ok());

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

    *TRACING_GUARD.lock().expect("tracing guard lock") = Some(guard);

    let layer = fmt::layer().with_writer(non_blocking).with_ansi(false);
    #[cfg(feature = "daemon")]
    let layer = layer.event_format(miso::daemon::log_tag::Tagged::new(
        if matches!(command, miso::cli::Command::Daemon) {
            "daemon"
        } else {
            "tui"
        },
    ));
    #[cfg(not(feature = "daemon"))]
    let _ = command;
    tracing_subscriber::registry()
        .with(env_filter)
        .with(layer)
        .init();
    tracing::info!("tracing initialized");
}

fn main() -> std::process::ExitCode {
    let result = run();
    flush_tracing();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> std::io::Result<()> {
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
            init_tracing(&miso::config::Config::default(), &command);
            tracing::error!(config_path = %config_path.display(), error = %err, "failed to load config");
            return Err(startup_error(std::io::ErrorKind::InvalidData, err));
        }
    };
    init_tracing(startup_config.config(), &command);
    if let Some(err) = startup_config.deferred_error() {
        tracing::warn!(
            config_path = %config_path.display(),
            command = ?command,
            error = %err,
            "config load failed; continuing with default tracing config"
        );
    } else {
        tracing::info!(config_path = %config_path.display(), "loaded config");
    }
    // The daemon keeps the credentials it resolved until it exits, so a change made now would not
    // reach it.
    #[cfg(feature = "daemon")]
    if matches!(
        command,
        miso::cli::Command::AuthOpenAi
            | miso::cli::Command::AuthOpenRouter
            | miso::cli::Command::AuthLogout(_)
    ) && miso::daemon::is_running()?
    {
        return Err(std::io::Error::other(
            "a Miso daemon is running and keeps its credentials until it exits, 5 minutes after the last miso quits; run this again then",
        ));
    }
    match command {
        miso::cli::Command::Run => {}
        miso::cli::Command::Continue => {}
        miso::cli::Command::Resume(_) => {}
        #[cfg(feature = "daemon")]
        miso::cli::Command::Daemon => {}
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
        miso::cli::Command::AuthLogout(kind) => {
            let auth_path = miso::auth::auth_store_path().map_err(|e| {
                tracing::error!(error = %e, "failed to resolve auth store path");
                startup_error(std::io::ErrorKind::InvalidData, e)
            })?;
            miso::auth::remove_auth_records(auth_path, kind).map_err(|e| {
                tracing::error!(error = %e, "auth logout command failed");
                std::io::Error::other(e.to_string())
            })?;
            println!("Logged out of {kind}.");
            return Ok(());
        }
    }

    // The Daemon takes its instance lock before any other startup work, so a second one fails
    // before it resolves credentials or builds a Host.
    #[cfg(feature = "daemon")]
    let instance_lock = if matches!(command, miso::cli::Command::Daemon) {
        Some(miso::daemon::acquire_lock().map_err(|e| {
            tracing::error!(error = %e, "could not take the daemon instance lock");
            e
        })?)
    } else {
        None
    };
    let prompt_modes = startup_config.prompt_modes;
    let loaded = match startup_config.load {
        ConfigLoad::Loaded(loaded) => loaded,
        ConfigLoad::Deferred { error, .. } => {
            return Err(startup_error(std::io::ErrorKind::InvalidData, error));
        }
    };
    let config = loaded.config;
    let config_state = miso::config::ConfigState::new(loaded.saved, loaded.env_locks, &config_path);
    // Miso as a Client of the Daemon: the Daemon holds the credentials and runs the Session, so
    // nothing below (auth, provider, in-process Agent) is needed.
    #[cfg(feature = "daemon")]
    if let Some(start) = startup_session_mode(&command) {
        return run_client(&config, &prompt_modes, config_path, start);
    }
    let auth_path = miso::auth::auth_store_path().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve auth store path");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let auth_store = miso::auth::load_auth_store(&auth_path).map_err(|e| {
        tracing::error!(error = %e, "failed to load auth store");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    #[cfg(feature = "daemon")]
    if let Some(lock) = instance_lock {
        return run_daemon(
            lock,
            config,
            prompt_modes,
            auth_path,
            auth_store,
            config_path,
            config_state,
        );
    }
    let canonical_launch_cwd = launch_directory()?;
    let store_root = config_path
        .parent()
        .expect("config path always has a parent")
        .to_path_buf();
    let startup_mode = startup_session_mode(&command).expect("auth commands already returned");
    let startup = miso::startup::resolve_startup(
        store_root,
        &miso::project::UserPaths {
            config_path: config_path.clone(),
            home: std::env::home_dir(),
        },
        miso::project::ClientEnv::capture(),
        &config.tools.limits,
        &canonical_launch_cwd,
        startup_mode,
    )
    .map_err(|e| startup_resolve_error(&command, e))?;
    let config = miso::agent::live_session::overlay_session_model(config, startup.model());

    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    let (provider, initial_settings) = runtime
        .block_on(resolve_startup_state(
            &config,
            &auth_path,
            &auth_store,
            startup.model(),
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
            startup,
            prompt_modes,
            auth_path,
            config_path,
            config_state,
        }))
        .map_err(|e| {
            tracing::error!(error = %e, "application exited with error");
            e
        })
}

/// The canonical directory `miso` was launched from.
fn launch_directory() -> std::io::Result<std::path::PathBuf> {
    let current = std::env::current_dir().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve current working directory");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    current.canonicalize().map_err(|e| {
        tracing::error!(error = %e, "failed to canonicalize startup working directory");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })
}

/// Runs `miso`, `miso --continue` and `miso --resume <id>` as a Client of the Daemon.
#[cfg(feature = "daemon")]
fn run_client(
    config: &miso::config::Config,
    prompt_modes: &miso::prompt::PromptModeRegistry,
    config_path: std::path::PathBuf,
    start: miso::agent::live_session::StartupSessionMode,
) -> std::io::Result<()> {
    let cwd = launch_directory()?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    runtime
        .block_on(miso::app::remote::run(miso::app::remote::ClientInputs {
            theme: miso::ui::theme::resolve(&config.theme),
            config,
            prompt_modes,
            config_path,
            start,
            cwd,
            env: miso::project::ClientEnv::capture(),
        }))
        .inspect_err(|e| tracing::error!(error = %e, "client exited with error"))
}

/// Runs `miso daemon`: the Agent daemon in the foreground, until it idles out or is signalled.
#[cfg(feature = "daemon")]
fn run_daemon(
    lock: miso::daemon::InstanceLock,
    config: miso::config::Config,
    prompt_modes: miso::prompt::PromptModeRegistry,
    auth_path: std::path::PathBuf,
    auth_store: miso::auth::AuthStore,
    config_path: std::path::PathBuf,
    config_state: miso::config::ConfigState,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    let stop = runtime
        .block_on(async {
            let (provider, _) = resolve_startup_state(&config, &auth_path, &auth_store, None)
                .await
                .inspect_err(|e| tracing::error!(error = %e, "failed to resolve startup state"))?;
            miso::daemon::run_foreground(
                &lock,
                miso::daemon::DaemonInputs {
                    config,
                    prompt_modes,
                    auth_path,
                    config_path,
                    config_state,
                    provider,
                },
            )
            .await
        })
        .inspect_err(|e| tracing::error!(error = %e, "daemon failed"))?;
    if let miso::daemon::Stop::Signal(signal) = stop {
        // A crash-only stop: no drain, no waiting for the runtime's tasks. `lock` stays held
        // until the process is gone.
        flush_tracing();
        std::process::exit(128 + signal);
    }
    // Idle exit: the socket is gone, so free the lock now for the next Daemon rather than after
    // the runtime drops.
    drop(lock);
    Ok(())
}

struct AppOpts {
    config: miso::config::Config,
    provider: miso::provider::factory::ActiveProvider,
    initial_settings: miso::agent::types::CallSettings,
    startup: miso::startup::Startup,
    prompt_modes: miso::prompt::PromptModeRegistry,
    auth_path: std::path::PathBuf,
    config_path: std::path::PathBuf,
    config_state: miso::config::ConfigState,
}

async fn run_app(opts: AppOpts) -> std::io::Result<()> {
    let AppOpts {
        config,
        provider,
        initial_settings,
        startup,
        prompt_modes,
        auth_path,
        config_path,
        config_state,
    } = opts;
    tracing::info!("main started");
    let theme = miso::ui::theme::resolve(&config.theme);

    tracing::info!("creating app");
    let app = miso::app::MisoApp::new(miso::app::MisoAppInputs {
        theme,
        provider,
        initial_settings,
        startup,
        config: &config,
        prompt_modes,
        auth_path,
        config_path,
        config_state,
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

        assert_eq!(startup.config(), &Config::default());
        assert_eq!(startup.deferred_error(), Some("bad config"));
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
        assert_eq!(
            startup_session_mode(&miso::cli::Command::AuthLogout(
                miso::config::ProviderKind::OpenAi
            )),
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

        assert_eq!(startup.config().mode, "review");
        assert!(
            startup
                .deferred_error()
                .unwrap()
                .contains("unsupported mode 'review'")
        );
    }
}
