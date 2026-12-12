use crate::config::ProviderKind;
use clap::{ArgGroup, Parser, Subcommand};
use std::ffi::OsString;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Start a new Session. `yolo` turns Yolo Mode on once attached.
    Run {
        yolo: bool,
    },
    Continue {
        yolo: bool,
    },
    Resume {
        id: Uuid,
        yolo: bool,
    },
    AuthOpenAi,
    AuthOpenRouter,
    AuthCloudflare,
    AuthLogout(ProviderKind),
    /// Run the Agent daemon in the foreground.
    Daemon,
    /// Serve ACP on stdio for an editor.
    Acp,
}

#[derive(Debug, Parser)]
#[command(name = "miso", version)]
#[command(args_conflicts_with_subcommands = true)]
#[command(group(
    ArgGroup::new("startup_mode")
        .args(["continue_session", "resume_session"])
        .multiple(false)
))]
struct Cli {
    #[arg(short = 'c', long = "continue")]
    continue_session: bool,
    #[arg(
        short = 'r',
        long = "resume",
        value_name = "SESSION_ID",
        value_parser = parse_resume_session_id
    )]
    resume_session: Option<Uuid>,
    /// Turn Yolo Mode on for the Session: shell calls skip prompts, and unreadable or
    /// outside-workspace ones are refused.
    #[arg(long)]
    yolo: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

fn parse_resume_session_id(value: &str) -> Result<Uuid, String> {
    let session_id = Uuid::parse_str(value).map_err(|err| err.to_string())?;
    if !is_full_hyphenated_uuid(value) {
        return Err("session id must be a full canonical UUID".to_string());
    }
    Ok(session_id)
}

fn is_full_hyphenated_uuid(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }

    for (index, ch) in value.chars().enumerate() {
        let should_be_hyphen = matches!(index, 8 | 13 | 18 | 23);
        if should_be_hyphen {
            if ch != '-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }

    true
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(after_help = "claude-agent has no login here: run `claude auth login`.")]
    Auth {
        #[command(subcommand)]
        command: AuthCommands,
    },
    /// Run the Agent daemon in the foreground.
    Daemon,
    /// Serve ACP on stdio for an editor. Hidden until it is documented.
    #[command(hide = true)]
    Acp,
}

#[derive(Debug, Subcommand)]
enum AuthCommands {
    Openai,
    Openrouter,
    Cloudflare,
    /// Remove the saved credential for a provider.
    Logout {
        #[arg(value_parser = ProviderKind::parse)]
        provider: ProviderKind,
    },
}

pub fn parse_from<I, T>(args: I) -> Result<Command, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::try_parse_from(args)?;
    Ok(match cli.command {
        None if let Some(id) = cli.resume_session => Command::Resume { id, yolo: cli.yolo },
        None if cli.continue_session => Command::Continue { yolo: cli.yolo },
        None => Command::Run { yolo: cli.yolo },
        Some(Commands::Auth {
            command: AuthCommands::Openai,
        }) => Command::AuthOpenAi,
        Some(Commands::Auth {
            command: AuthCommands::Openrouter,
        }) => Command::AuthOpenRouter,
        Some(Commands::Auth {
            command: AuthCommands::Cloudflare,
        }) => Command::AuthCloudflare,
        Some(Commands::Auth {
            command: AuthCommands::Logout { provider },
        }) => Command::AuthLogout(provider),
        Some(Commands::Daemon) => Command::Daemon,
        Some(Commands::Acp) => Command::Acp,
    })
}

pub fn run_openrouter_auth_command<P, F>(
    auth_path: P,
    prompt_for_api_key: F,
) -> Result<(), crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce() -> Result<String, crate::auth::AuthError>,
{
    let key = prompt_for_api_key()?;
    crate::auth::store_openrouter_api_key(auth_path, key)?;
    Ok(())
}

pub fn run_cloudflare_auth_command<P, F>(
    auth_path: P,
    prompt_for_token: F,
) -> Result<(), crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce() -> Result<String, crate::auth::AuthError>,
{
    let token = prompt_for_token()?;
    crate::auth::store_cloudflare_api_token(auth_path, token)?;
    Ok(())
}

pub fn run_openai_auth_command<P, F>(
    auth_path: P,
    authorize: F,
) -> Result<(), crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&Path) -> Result<(), crate::auth::AuthError>,
{
    authorize(auth_path.as_ref())?;
    Ok(())
}

pub fn prompt_for_openrouter_api_key() -> Result<String, crate::auth::AuthError> {
    rpassword::prompt_password("OpenRouter API key: ")
        .map(|api_key| api_key.trim().to_string())
        .map_err(|err| crate::auth::AuthError::Read("<stdin>".into(), err))
}

pub fn prompt_for_cloudflare_api_token() -> Result<String, crate::auth::AuthError> {
    rpassword::prompt_password("Cloudflare API token: ")
        .map(|token| token.trim().to_string())
        .map_err(|err| crate::auth::AuthError::Read("<stdin>".into(), err))
}

/// The Daemon keeps the credentials it resolved until it exits, so after they change it is shut
/// down; the next Client starts one that reads the new ones.
pub fn restart_daemon_for_new_credentials() -> std::io::Result<()> {
    if crate::daemon::shutdown_if_running()? {
        println!("Restarted the Miso daemon so it uses the new credentials.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;
    use uuid::Uuid;

    #[test]
    fn version_flag_prints_the_package_version() {
        let err = parse_from(["miso", "--version"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayVersion);
        assert!(err.to_string().contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn daemon_subcommand_parses() {
        assert_eq!(parse_from(["miso", "daemon"]).unwrap(), Command::Daemon);
    }

    #[test]
    fn acp_subcommand_parses_but_stays_out_of_help() {
        assert_eq!(parse_from(["miso", "acp"]).unwrap(), Command::Acp);
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();
        assert!(help.contains("daemon"), "{help}");
        assert!(!help.contains("acp"), "{help}");
    }

    #[test]
    fn auth_logout_parses_each_provider() {
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openai"]).unwrap(),
            Command::AuthLogout(ProviderKind::OpenAi)
        );
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openrouter"]).unwrap(),
            Command::AuthLogout(ProviderKind::OpenRouter)
        );
        assert_eq!(
            parse_from(["miso", "auth", "logout", "cloudflare"]).unwrap(),
            Command::AuthLogout(ProviderKind::Cloudflare)
        );
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openai_oauth"]).unwrap(),
            Command::AuthLogout(ProviderKind::OpenAi)
        );
    }

    #[test]
    fn auth_logout_rejects_unknown_or_missing_provider() {
        let err = parse_from(["miso", "auth", "logout", "nope"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);

        let err = parse_from(["miso", "auth", "logout"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn no_subcommand_runs_normal_startup() {
        let command = parse_from(["miso"]).unwrap();
        assert_eq!(command, Command::Run { yolo: false });
    }

    #[test]
    fn continue_flag_parses_for_short_form() {
        let command = parse_from(["miso", "-c"]).unwrap();
        assert_eq!(command, Command::Continue { yolo: false });
    }

    #[test]
    fn continue_flag_parses_for_long_form() {
        let command = parse_from(["miso", "--continue"]).unwrap();
        assert_eq!(command, Command::Continue { yolo: false });
    }

    #[test]
    fn resume_flag_parses_for_short_form() {
        let session_id = Uuid::new_v4();
        let command = parse_from(["miso", "-r", &session_id.to_string()]).unwrap();
        assert_eq!(
            command,
            Command::Resume {
                id: session_id,
                yolo: false
            }
        );
    }

    #[test]
    fn resume_flag_parses_for_long_form() {
        let session_id = Uuid::new_v4();
        let command = parse_from(["miso", "--resume", &session_id.to_string()]).unwrap();
        assert_eq!(
            command,
            Command::Resume {
                id: session_id,
                yolo: false
            }
        );
    }

    #[test]
    fn invalid_resume_uuid_is_rejected() {
        let err = parse_from(["miso", "--resume", "not-a-uuid"]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
    }

    #[test]
    fn non_canonical_resume_uuid_is_rejected() {
        let err = parse_from(["miso", "--resume", "123e4567e89b12d3a456426614174000"]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
    }

    #[test]
    fn uppercase_full_resume_uuid_is_accepted() {
        let command =
            parse_from(["miso", "--resume", "123E4567-E89B-12D3-A456-426614174000"]).unwrap();

        assert_eq!(
            command,
            Command::Resume {
                id: Uuid::parse_str("123e4567-e89b-12d3-a456-426614174000").unwrap(),
                yolo: false
            }
        );
    }

    #[test]
    fn yolo_flag_parses_alone_and_with_continue_or_resume() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_from(["miso", "--yolo"]).unwrap(),
            Command::Run { yolo: true }
        );
        assert_eq!(
            parse_from(["miso", "--yolo", "-c"]).unwrap(),
            Command::Continue { yolo: true }
        );
        assert_eq!(
            parse_from(["miso", "--yolo", "-r", &id.to_string()]).unwrap(),
            Command::Resume { id, yolo: true }
        );
    }

    #[test]
    fn yolo_flag_is_rejected_with_subcommands() {
        for args in [
            &["miso", "daemon", "--yolo"][..],
            &["miso", "--yolo", "daemon"],
            &["miso", "auth", "openai", "--yolo"],
        ] {
            assert!(parse_from(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn continue_and_resume_flags_conflict() {
        let err = parse_from(["miso", "-c", "-r", &Uuid::new_v4().to_string()]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn auth_help_points_claude_agent_users_to_claude() {
        let help = parse_from(["miso", "auth", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("claude auth login"), "{help}");
        assert_eq!(
            parse_from(["miso", "auth", "logout", "claude-agent"]).unwrap(),
            Command::AuthLogout(ProviderKind::ClaudeAgent)
        );
    }

    #[test]
    fn openai_auth_subcommand_dispatches_to_oauth_flow() {
        let command = parse_from(["miso", "auth", "openai"]).unwrap();
        assert_eq!(command, Command::AuthOpenAi);
    }

    #[test]
    fn openrouter_auth_subcommand_dispatches_to_api_key_flow() {
        let command = parse_from(["miso", "auth", "openrouter"]).unwrap();
        assert_eq!(command, Command::AuthOpenRouter);
    }

    #[test]
    fn cloudflare_auth_subcommand_dispatches_to_token_flow() {
        let command = parse_from(["miso", "auth", "cloudflare"]).unwrap();
        assert_eq!(command, Command::AuthCloudflare);
    }

    #[test]
    fn cloudflare_auth_command_prompts_and_stores_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_cloudflare_auth_command(&path, || Ok("cf-123".to_string())).unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(crate::auth::CLOUDFLARE_PROVIDER),
            Some(&crate::auth::AuthRecord::ApiKey {
                key: SecretValue::from("cf-123"),
            })
        );
    }

    #[test]
    fn cloudflare_auth_command_rejects_blank_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let err = run_cloudflare_auth_command(&path, || Ok("  ".to_string())).unwrap_err();

        assert_eq!(err.to_string(), "Cloudflare API token must not be empty");
    }

    #[test]
    fn openrouter_auth_subcommand_rejects_removed_api_key_flag() {
        let err = parse_from(["miso", "auth", "openrouter", "--api-key", "sk-or-123"]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn openrouter_auth_command_prompts_and_writes_expected_auth_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openrouter_auth_command(&path, || Ok("sk-or-123".to_string())).unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(crate::auth::OPENROUTER_PROVIDER),
            Some(&crate::auth::AuthRecord::ApiKey {
                key: SecretValue::from("sk-or-123"),
            })
        );
    }

    #[test]
    fn openrouter_auth_interactive_path_stores_same_record_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openrouter_auth_command(&path, || Ok("sk-or-456".to_string())).unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(crate::auth::OPENROUTER_PROVIDER),
            Some(&crate::auth::AuthRecord::ApiKey {
                key: SecretValue::from("sk-or-456"),
            })
        );
    }

    #[test]
    fn openrouter_auth_command_rejects_blank_api_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let err = run_openrouter_auth_command(&path, || Ok("   ".to_string())).unwrap_err();

        assert_eq!(err.to_string(), "OpenRouter API key must not be empty");
    }

    #[test]
    fn openai_auth_command_stores_successful_oauth_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openai_auth_command(&path, |auth_path| {
            crate::auth::store_openai_oauth_record(
                auth_path,
                "access-token".to_string(),
                "refresh-token".to_string(),
                42,
                Some("acct-123".to_string()),
            )
        })
        .unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(crate::auth::OPENAI_OAUTH_PROVIDER),
            Some(&crate::auth::AuthRecord::OAuth {
                access: SecretValue::from("access-token"),
                refresh: SecretValue::from("refresh-token"),
                expires: 42,
                account_id: Some("acct-123".to_string()),
            })
        );
    }
}
