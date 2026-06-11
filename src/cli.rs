use clap::{Parser, Subcommand};
use std::ffi::OsString;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    AuthOpenAi,
    AuthOpenRouter { api_key: Option<String> },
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
    Openrouter {
        #[arg(long = "api-key")]
        api_key: Option<String>,
    },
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
            command: AuthCommands::Openrouter { api_key },
        }) => {
            Command::AuthOpenRouter { api_key }
        }
    })
}

pub fn run_openrouter_auth_command<P, F>(
    auth_path: P,
    api_key: Option<String>,
    prompt_for_api_key: F,
) -> Result<CommandAction, crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce() -> Result<String, crate::auth::AuthError>,
{
    let key = match api_key {
        Some(api_key) => api_key,
        None => prompt_for_api_key()?,
    };
    crate::auth::store_openrouter_api_key(auth_path, key)?;
    Ok(CommandAction::Exit)
}

pub fn run_openai_auth_command<P, F>(auth_path: P, authorize: F) -> Result<CommandAction, crate::auth::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&Path) -> Result<(), crate::auth::AuthError>,
{
    authorize(auth_path.as_ref())?;
    Ok(CommandAction::Exit)
}

pub fn prompt_for_openrouter_api_key() -> Result<String, crate::auth::AuthError> {
    use std::io::{self, Write};

    let mut stdout = io::stdout();
    stdout
        .write_all(b"OpenRouter API key: ")
        .map_err(|err| crate::auth::AuthError::Write("<stdout>".into(), err))?;
    stdout
        .flush()
        .map_err(|err| crate::auth::AuthError::Write("<stdout>".into(), err))?;

    let mut api_key = String::new();
    io::stdin()
        .read_line(&mut api_key)
        .map_err(|err| crate::auth::AuthError::Read("<stdin>".into(), err))?;

    Ok(api_key.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(command, Command::AuthOpenRouter { api_key: None });
    }

    #[test]
    fn openrouter_auth_subcommand_parses_optional_api_key_flag() {
        let command = parse_from(["miso", "auth", "openrouter", "--api-key", "sk-or-123"])
            .unwrap();
        assert_eq!(
            command,
            Command::AuthOpenRouter {
                api_key: Some("sk-or-123".to_string()),
            }
        );
    }

    #[test]
    fn openrouter_auth_flag_path_writes_expected_auth_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let action = run_openrouter_auth_command(&path, Some("sk-or-123".to_string()), || {
            panic!("prompt should not run when --api-key is provided")
        })
        .unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(action, CommandAction::Exit);
        assert_eq!(
            store.get(crate::auth::OPENROUTER_PROVIDER),
            Some(&crate::auth::AuthRecord::ApiKey {
                key: "sk-or-123".to_string(),
            })
        );
    }

    #[test]
    fn openrouter_auth_interactive_path_stores_same_record_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openrouter_auth_command(&path, None, || Ok("sk-or-456".to_string())).unwrap();

        let store = crate::auth::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(crate::auth::OPENROUTER_PROVIDER),
            Some(&crate::auth::AuthRecord::ApiKey {
                key: "sk-or-456".to_string(),
            })
        );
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
            store.get(crate::auth::OPENAI_PROVIDER),
            Some(&crate::auth::AuthRecord::OAuth {
                access: "access-token".to_string(),
                refresh: "refresh-token".to_string(),
                expires: 42,
                account_id: Some("acct-123".to_string()),
            })
        );
    }
}
