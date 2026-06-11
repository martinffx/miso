use clap::{Parser, Subcommand};
use std::ffi::OsString;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    AuthOpenAi,
    AuthOpenRouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    RunApp,
    Exit,
}

#[derive(Debug, Parser)]
#[command(name = "miso")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    Auth {
        #[command(subcommand)]
        command: AuthCommands,
    },
}

#[derive(Debug, Subcommand)]
enum AuthCommands {
    Openai,
    Openrouter,
}

pub fn parse_from<I, T>(args: I) -> Result<Command, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::try_parse_from(args)?;
    Ok(match cli.command {
        None => Command::Run,
        Some(Commands::Auth {
            command: AuthCommands::Openai,
        }) => Command::AuthOpenAi,
        Some(Commands::Auth {
            command: AuthCommands::Openrouter,
        }) => Command::AuthOpenRouter,
    })
}

pub fn run_openrouter_auth_command<P, F>(
    auth_path: P,
    prompt_for_api_key: F,
) -> Result<CommandAction, crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce() -> Result<String, crate::auth::AuthError>,
{
    let key = prompt_for_api_key()?;
    crate::auth::store_openrouter_api_key(auth_path, key)?;
    Ok(CommandAction::Exit)
}

pub fn run_openai_auth_command<P, F>(
    auth_path: P,
    authorize: F,
) -> Result<CommandAction, crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&Path) -> Result<(), crate::auth::AuthError>,
{
    authorize(auth_path.as_ref())?;
    Ok(CommandAction::Exit)
}

pub fn prompt_for_openrouter_api_key() -> Result<String, crate::auth::AuthError> {
    rpassword::prompt_password("OpenRouter API key: ")
        .map(|api_key| api_key.trim().to_string())
        .map_err(|err| crate::auth::AuthError::Read("<stdin>".into(), err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;

    #[test]
    fn no_subcommand_runs_normal_startup() {
        let command = parse_from(["miso"]).unwrap();
        assert_eq!(command, Command::Run);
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
    fn openrouter_auth_subcommand_rejects_removed_api_key_flag() {
        let err = parse_from(["miso", "auth", "openrouter", "--api-key", "sk-or-123"]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn openrouter_auth_command_prompts_and_writes_expected_auth_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let action = run_openrouter_auth_command(&path, || Ok("sk-or-123".to_string())).unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(action, CommandAction::Exit);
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

        let action = run_openai_auth_command(&path, |auth_path| {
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
        assert_eq!(action, CommandAction::Exit);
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
