use std::sync::OnceLock;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

static TRACING_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

#[derive(Debug, PartialEq)]
struct StartupConfig {
    config: miso::config::Config,
    deferred_error: Option<String>,
}

fn startup_error(kind: std::io::ErrorKind, err: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(kind, err.to_string())
}

fn map_session_store_error(err: miso::session_store::SessionStoreError) -> std::io::Error {
    match err {
        miso::session_store::SessionStoreError::Io(err) => err,
        miso::session_store::SessionStoreError::NotFound { .. } => {
            startup_error(std::io::ErrorKind::NotFound, err)
        }
        miso::session_store::SessionStoreError::Parse(_)
        | miso::session_store::SessionStoreError::Validation(_) => {
            startup_error(std::io::ErrorKind::InvalidData, err)
        }
    }
}

fn resolve_startup_session(
    command: &miso::cli::Command,
    store: &miso::session_store::SessionStore,
) -> std::io::Result<Option<miso::agent::types::Session>> {
    match command {
        miso::cli::Command::Run => Ok(None),
        miso::cli::Command::Continue => store
            .latest()
            .map_err(map_session_store_error)?
            .map(|record| record.session)
            .ok_or_else(|| {
                startup_error(
                    std::io::ErrorKind::NotFound,
                    "no stored session found for the current project",
                )
            })
            .map(Some),
        miso::cli::Command::Resume(session_id) => store
            .read(*session_id)
            .map(|record| Some(record.session))
            .map_err(map_session_store_error),
        miso::cli::Command::AuthOpenAi | miso::cli::Command::AuthOpenRouter => Ok(None),
    }
}

fn resolve_startup_config(
    command: &miso::cli::Command,
    config_result: Result<miso::config::Config, miso::config::ConfigError>,
) -> Result<StartupConfig, miso::config::ConfigError> {
    match config_result {
        Ok(config) => Ok(StartupConfig {
            config,
            deferred_error: None,
        }),
        Err(err)
            if matches!(
                command,
                miso::cli::Command::AuthOpenAi | miso::cli::Command::AuthOpenRouter
            ) =>
        {
            Ok(StartupConfig {
                config: miso::config::Config::default(),
                deferred_error: Some(err.to_string()),
            })
        }
        Err(err) => Err(err),
    }
}

fn load_startup_config(
    command: &miso::cli::Command,
    config_path: &std::path::Path,
) -> Result<StartupConfig, miso::config::ConfigError> {
    resolve_startup_config(command, miso::config::Config::load_from(config_path))
}

async fn resolve_startup_state(
    config: &miso::config::Config,
    auth_path: &std::path::Path,
    auth_store: &miso::auth::AuthStore,
) -> std::io::Result<(
    miso::provider::factory::ActiveProvider,
    miso::agent::types::CallSettings,
)> {
    let resolved_auth = miso::auth::resolve_credentials_for_startup(config, auth_store, auth_path)
        .await
        .map_err(|e| startup_error(std::io::ErrorKind::InvalidInput, e))?;
    let provider = miso::provider::factory::build_provider(config, &resolved_auth, auth_path)
        .map_err(|e| startup_error(std::io::ErrorKind::InvalidInput, e))?;
    let initial_settings = miso::agent::types::CallSettings {
        model: config.model.clone(),
        reasoning_effort: config.reasoning_effort,
    };
    Ok((provider, initial_settings))
}

fn init_tracing(config: &miso::config::Config) {
    // Priority: RUST_LOG env var > config.log_level > "info"
    let log_level = std::env::var("RUST_LOG").unwrap_or_else(|_| config.log_level.clone());

    let env_filter = EnvFilter::new(&log_level);

    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("miso.log")
        .expect("Failed to open miso.log");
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

    let config = startup_config.config;
    let auth_path = miso::auth::auth_store_path().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve auth store path");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let auth_store = miso::auth::load_auth_store(&auth_path).map_err(|e| {
        tracing::error!(error = %e, "failed to load auth store");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let project = miso::project::Project::resolve().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve project");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })?;
    let session_store = miso::session_store::SessionStore::from_config_root(
        config_path
            .parent()
            .expect("config path always has a parent")
            .to_path_buf(),
        project,
    );
    let initial_session = resolve_startup_session(&command, &session_store).map_err(|e| {
        tracing::error!(error = %e, command = ?command, "failed to resolve startup session");
        e
    })?;

    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    let (provider, initial_settings) = runtime
        .block_on(resolve_startup_state(&config, &auth_path, &auth_store))
        .map_err(|e| {
            tracing::error!(error = %e, "failed to resolve startup state");
            e
        })?;
    runtime
        .block_on(run_app(config, provider, initial_settings, initial_session))
        .map_err(|e| {
            tracing::error!(error = %e, "application exited with error");
            e
        })
}

async fn run_app(
    config: miso::config::Config,
    provider: miso::provider::factory::ActiveProvider,
    initial_settings: miso::agent::types::CallSettings,
    initial_session: Option<miso::agent::types::Session>,
) -> std::io::Result<()> {
    tracing::info!("main started");
    let theme = miso::ui::theme::resolve(&config.theme);

    tracing::info!("creating app");
    let app = miso::app::MisoApp::new(theme, provider, initial_settings, initial_session)?;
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
    use miso::project::Project;
    use miso::session_store::{SessionRecord, SessionStore};
    use chrono::{Duration, Utc};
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
            provider: "openrouter".to_string(),
            model: "moonshotai/kimi-k2.6".to_string(),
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

        let (_provider, settings) = resolve_startup_state(&config, &path, &auth_store)
            .await
            .unwrap();

        assert_eq!(settings.model, "moonshotai/kimi-k2.6");
        assert_eq!(settings.reasoning_effort, Some(Effort::High));
    }

    #[tokio::test]
    async fn fail_fast_config_and_auth_errors_stop_before_tui_initialization() {
        let config = Config {
            provider: miso::config::OPENAI_OAUTH_PROVIDER.to_string(),
            ..Config::default()
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let err = resolve_startup_state(&config, &path, &AuthStore::default())
            .await
            .unwrap_err();

        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            "OpenAI OAuth credentials not found; run 'miso auth openai'"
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

    fn stored_record(updated_at: chrono::DateTime<Utc>) -> SessionRecord {
        let created_at = updated_at - Duration::seconds(5);
        let mut session = miso::agent::types::Session::default();
        session.enqueue(miso::agent::types::UserMessage::new("stored"));

        SessionRecord {
            id: session.id(),
            branch: Some("main".to_string()),
            created_at,
            updated_at,
            session,
        }
    }

    fn project() -> Project {
        Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap()
    }

    #[test]
    fn plain_startup_creates_no_session_record_before_first_user_turn() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());

        let selected = resolve_startup_session(&miso::cli::Command::Run, &store).unwrap();

        assert_eq!(selected, None);
        assert!(!dir.path().join("sessions").exists());
    }

    #[test]
    fn continue_loads_latest_session_for_current_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let older = stored_record(Utc::now());
        let newer = stored_record(Utc::now() + Duration::seconds(10));
        store.write(&older).unwrap();
        store.write(&newer).unwrap();

        let selected = resolve_startup_session(&miso::cli::Command::Continue, &store)
            .unwrap()
            .unwrap();

        assert_eq!(selected.id(), newer.session.id());
    }

    #[test]
    fn resume_loads_exact_session_for_current_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = stored_record(Utc::now());
        store.write(&record).unwrap();

        let selected = resolve_startup_session(&miso::cli::Command::Resume(record.id), &store)
            .unwrap()
            .unwrap();

        assert_eq!(selected.id(), record.session.id());
    }

    #[test]
    fn resume_not_found_is_project_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());

        let err = resolve_startup_session(&miso::cli::Command::Resume(uuid::Uuid::new_v4()), &store)
            .unwrap_err();

        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
