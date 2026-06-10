use clap::{Parser, Subcommand};
use std::ffi::OsString;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    AuthOpenAi,
    AuthOpenRouter { api_key: Option<String> },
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
}
