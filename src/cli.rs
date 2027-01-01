use crate::daemon_control::Control;
use clap::{ArgGroup, CommandFactory, Parser, Subcommand};
use miso_client::OpenStart;
use miso_core::config::{ProviderId, ProviderKind, ProviderTable};
use miso_core::view_state::Verbosity;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Options for one interactive launch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LaunchOptions {
    pub yolo: bool,
    pub verbosity: Option<Verbosity>,
}

/// One prompt answered without the TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintOptions {
    pub prompt: String,
    pub start: OpenStart,
    pub yolo: bool,
}

/// Which Session `--resume` opens: one named on the command line, or one the user picks from the
/// stored Sessions of this directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeTarget {
    /// `miso --resume`, with no Session id: the Session Picker opens before Miso connects.
    Pick,
    /// `miso --resume <id>`: that Session, unchanged.
    Id(Uuid),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run(LaunchOptions),
    Continue(LaunchOptions),
    Resume {
        target: ResumeTarget,
        options: LaunchOptions,
    },
    Print(PrintOptions),
    /// Take over from the TUI that wrote this handover file and relaunched.
    Relaunched(PathBuf),
    AuthOpenAi,
    AuthOpenRouter,
    AuthLogout(ProviderId),
    /// Run the Agent daemon in the foreground.
    Daemon,
    /// Start, stop, restart or look at the Daemon.
    Control(Control),
    /// Install the latest release.
    Update,
    /// List stored Sessions, newest first, without starting the Daemon.
    Sessions {
        all: bool,
    },
    /// Serve ACP on stdio for an editor.
    Acp,
    DelegationRelay(std::path::PathBuf),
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
    /// Answer PROMPT without the TUI and print the answer. Piped input is sent with it.
    #[arg(
        short = 'p',
        long = "print",
        value_name = "PROMPT",
        conflicts_with = "verbosity"
    )]
    print: Option<String>,
    /// Open the most recent existing Session whose Workspace Root is this directory's.
    #[arg(short = 'c', long = "continue")]
    continue_session: bool,
    /// Open a stored Session of this directory: SESSION_ID, or the Session Picker's choice when
    /// no id is given. The picker lists the Sessions newest first.
    #[arg(
        short = 'r',
        long = "resume",
        value_name = "SESSION_ID",
        value_parser = parse_resume_session_id
    )]
    resume_session: Option<Option<Uuid>>,
    /// Turn Yolo Mode on for the Session: shell and MCP calls skip prompts, and
    /// unreadable or outside-workspace shell calls are refused.
    #[arg(long)]
    yolo: bool,
    /// Summarise thoughts and tool calls.
    #[arg(long, group = "verbosity")]
    quiet: bool,
    /// Show tool inputs and outputs.
    #[arg(long, group = "verbosity")]
    verbose: bool,
    /// How a relaunching TUI hands over, and how to run it again if it could not start.
    #[arg(
        long,
        hide = true,
        value_name = "HANDOVER",
        conflicts_with_all = [
            "print", "continue_session", "resume_session", "yolo", "quiet", "verbose"
        ]
    )]
    relaunched: Option<PathBuf>,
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
    /// Start the daemon in the background. It runs until it is stopped.
    Start,
    /// Stop the daemon. Unfinished work continues when it next starts.
    Stop,
    /// Replace the daemon with one from this miso. Unfinished work continues.
    Restart,
    /// Show whether the daemon is running. Exits 1 when it is not.
    Status,
    /// Install the latest release, whatever the `update` setting.
    Update,
    /// Sign in to a provider, or remove a saved credential.
    #[command(after_help = "claude-agent has no login here: run `claude auth login`.")]
    Auth {
        #[command(subcommand)]
        command: AuthCommands,
    },
    /// Run the Agent daemon in the foreground.
    Daemon,
    /// List stored Sessions, newest first, without starting the Daemon.
    Sessions {
        /// List every Project's Sessions, with the directory each was launched from.
        #[arg(long)]
        all: bool,
    },
    /// Serve ACP on stdio for an editor.
    Acp,
    #[command(hide = true, name = miso_core::acp::Relay::COMMAND)]
    DelegationRelay { socket: std::path::PathBuf },
}

#[derive(Debug, Subcommand)]
enum AuthCommands {
    /// Sign in with your OpenAI account.
    Openai,
    /// Save an OpenRouter API key.
    Openrouter,
    /// Remove the saved credential for a provider.
    Logout {
        #[arg(value_parser = parse_logout_provider)]
        provider: ProviderId,
    },
}

fn parse_logout_provider(value: &str) -> Result<ProviderId, String> {
    let provider = ProviderId::from_spelling(value).map_err(|err| err.to_string())?;
    if ProviderKind::resolve(&provider, &ProviderTable::built_in()).is_some() {
        Ok(provider)
    } else {
        Err(format!("unsupported provider '{provider}'"))
    }
}

pub fn parse_from<I, T>(args: I) -> Result<Command, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::try_parse_from(args)?;
    let options = LaunchOptions {
        yolo: cli.yolo,
        verbosity: if cli.quiet {
            Some(Verbosity::Quiet)
        } else if cli.verbose {
            Some(Verbosity::Verbose)
        } else {
            None
        },
    };
    // `--resume`'s optional value becomes `ResumeTarget` here, so no `Option<Option<_>>` travels
    // past the clap struct.
    let resume = resume_target(cli.resume_session);
    Ok(match cli.command {
        None if let Some(prompt) = cli.print => Command::Print(PrintOptions {
            prompt,
            start: match resume {
                Some(ResumeTarget::Id(id)) => OpenStart::Resume { id },
                // `-p` answers one prompt in the Session named on the command line: it has no
                // picker to choose one in.
                Some(ResumeTarget::Pick) => return Err(print_needs_session_id()),
                None if cli.continue_session => OpenStart::Continue,
                None => OpenStart::New,
            },
            yolo: cli.yolo,
        }),
        None if let Some(path) = cli.relaunched => Command::Relaunched(path),
        None if let Some(target) = resume => Command::Resume { target, options },
        None if cli.continue_session => Command::Continue(options),
        None => Command::Run(options),
        Some(Commands::Auth {
            command: AuthCommands::Openai,
        }) => Command::AuthOpenAi,
        Some(Commands::Auth {
            command: AuthCommands::Openrouter,
        }) => Command::AuthOpenRouter,
        Some(Commands::Auth {
            command: AuthCommands::Logout { provider },
        }) => Command::AuthLogout(provider),
        Some(Commands::Daemon) => Command::Daemon,
        Some(Commands::Start) => Command::Control(Control::Start),
        Some(Commands::Stop) => Command::Control(Control::Stop),
        Some(Commands::Restart) => Command::Control(Control::Restart),
        Some(Commands::Status) => Command::Control(Control::Status),
        Some(Commands::Update) => Command::Update,
        Some(Commands::Sessions { all }) => Command::Sessions { all },
        Some(Commands::Acp) => Command::Acp,
        Some(Commands::DelegationRelay { socket }) => Command::DelegationRelay(socket),
    })
}

/// Which Session `--resume` opens, from clap's optional value: `None` when the flag was not
/// given at all, `Pick` when it was given with no id, and the id when one was given.
fn resume_target(resume: Option<Option<Uuid>>) -> Option<ResumeTarget> {
    resume.map(|id| match id {
        Some(id) => ResumeTarget::Id(id),
        None => ResumeTarget::Pick,
    })
}

/// `miso -r -p PROMPT`: `-p` answers one prompt in the Session named on the command line.
fn print_needs_session_id() -> clap::Error {
    Cli::command().error(
        clap::error::ErrorKind::ArgumentConflict,
        "-p needs a session id: give `--resume <SESSION_ID>` or leave `--resume` off",
    )
}

pub fn run_openrouter_auth_command<P, F>(
    auth_path: P,
    prompt_for_api_key: F,
) -> Result<(), miso_provider_http::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce() -> Result<String, miso_provider_http::AuthError>,
{
    let key = prompt_for_api_key()?;
    miso_provider_http::store_openrouter_api_key(auth_path, key)?;
    Ok(())
}

pub fn run_openai_auth_command<P, F>(
    auth_path: P,
    authorize: F,
) -> Result<(), miso_provider_http::AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&Path) -> Result<(), miso_provider_http::AuthError>,
{
    authorize(auth_path.as_ref())?;
    Ok(())
}

pub fn prompt_for_openrouter_api_key() -> Result<String, miso_provider_http::AuthError> {
    rpassword::prompt_password("OpenRouter API key: ")
        .map(|api_key| api_key.trim().to_string())
        .map_err(|err| miso_provider_http::AuthError::Read("<stdin>".into(), err))
}

/// The Daemon keeps the credentials it resolved until it exits, so after they change it is shut
/// down and another is started, which reads the new ones. The credentials are saved by now, so a
/// Daemon that does not start is reported and fails nothing. None can start unless `config_ok`.
pub fn restart_daemon_for_new_credentials(
    version: semver::Version,
    exe: PathBuf,
    config_ok: bool,
) -> std::io::Result<()> {
    if !miso_daemon::shutdown_if_running(version.clone())? {
        return Ok(());
    }
    if !config_ok {
        println!("Stopped the Miso daemon. It cannot start again until miso.toml is fixed.");
        return Ok(());
    }
    match miso_client::start_daemon(version, exe) {
        Ok(_) => println!("Restarted the Miso daemon so it uses the new credentials."),
        Err(error) => println!("Stopped the Miso daemon, but {error}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_provider_http::SecretValue;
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

    fn provider(name: &str) -> ProviderId {
        ProviderId::new(name).unwrap()
    }

    #[test]
    fn sessions_subcommand_parses_with_or_without_all() {
        assert_eq!(
            parse_from(["miso", "sessions"]).unwrap(),
            Command::Sessions { all: false }
        );
        assert_eq!(
            parse_from(["miso", "sessions", "--all"]).unwrap(),
            Command::Sessions { all: true }
        );
    }

    #[test]
    fn sessions_rejects_unknown_flags_and_tui_flags() {
        for args in [
            &["miso", "sessions", "--nope"][..],
            &["miso", "sessions", "--yolo"],
            &["miso", "--yolo", "sessions"],
            &["miso", "sessions", "--quiet"],
            &["miso", "-p", "hi", "sessions"],
        ] {
            assert!(parse_from(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn daemon_control_subcommands_parse() {
        for (name, control) in [
            ("start", Control::Start),
            ("stop", Control::Stop),
            ("restart", Control::Restart),
            ("status", Control::Status),
        ] {
            assert_eq!(
                parse_from(["miso", name]).unwrap(),
                Command::Control(control)
            );
            assert!(parse_from(["miso", "--yolo", name]).is_err());
        }
    }

    #[test]
    fn help_explains_sessions() {
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();
        assert!(help.contains("sessions"), "{help}");
        let help = parse_from(["miso", "sessions", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("--all"), "{help}");
        assert!(help.contains("newest first"), "{help}");
    }

    #[test]
    fn acp_subcommand_parses_and_is_in_help() {
        assert_eq!(parse_from(["miso", "acp"]).unwrap(), Command::Acp);
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();
        assert!(help.contains("daemon"), "{help}");
        assert!(help.contains("acp"), "{help}");
    }

    #[test]
    fn auth_logout_parses_each_provider() {
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openai"]).unwrap(),
            Command::AuthLogout(provider("openai"))
        );
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openrouter"]).unwrap(),
            Command::AuthLogout(provider("openrouter"))
        );
        assert_eq!(
            parse_from(["miso", "auth", "logout", "openai_oauth"]).unwrap(),
            Command::AuthLogout(provider("openai"))
        );
    }

    #[test]
    fn auth_logout_rejects_unknown_or_missing_provider() {
        let err = parse_from(["miso", "auth", "logout", "nope"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);

        let err = parse_from(["miso", "auth", "logout", "cloudflare"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);

        let err = parse_from(["miso", "auth", "logout"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn no_subcommand_runs_normal_startup() {
        let command = parse_from(["miso"]).unwrap();
        assert_eq!(command, Command::Run(LaunchOptions::default()));
    }

    #[test]
    fn continue_flag_parses_for_short_form() {
        let command = parse_from(["miso", "-c"]).unwrap();
        assert_eq!(command, Command::Continue(LaunchOptions::default()));
    }

    #[test]
    fn continue_flag_parses_for_long_form() {
        let command = parse_from(["miso", "--continue"]).unwrap();
        assert_eq!(command, Command::Continue(LaunchOptions::default()));
    }

    #[test]
    fn resume_flag_parses_for_short_form() {
        let session_id = Uuid::new_v4();
        let command = parse_from(["miso", "-r", &session_id.to_string()]).unwrap();
        assert_eq!(
            command,
            Command::Resume {
                target: ResumeTarget::Id(session_id),
                options: LaunchOptions::default(),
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
                target: ResumeTarget::Id(session_id),
                options: LaunchOptions::default(),
            }
        );
    }

    #[test]
    fn resume_with_no_id_asks_for_the_session_picker() {
        for flag in ["-r", "--resume"] {
            assert_eq!(
                parse_from(["miso", flag]).unwrap(),
                Command::Resume {
                    target: ResumeTarget::Pick,
                    options: LaunchOptions::default(),
                },
                "{flag}"
            );
        }
    }

    #[test]
    fn resume_with_no_id_keeps_the_other_launch_options() {
        for (flag, options) in [
            (
                "--yolo",
                LaunchOptions {
                    yolo: true,
                    verbosity: None,
                },
            ),
            (
                "--quiet",
                LaunchOptions {
                    yolo: false,
                    verbosity: Some(Verbosity::Quiet),
                },
            ),
            (
                "--verbose",
                LaunchOptions {
                    yolo: false,
                    verbosity: Some(Verbosity::Verbose),
                },
            ),
        ] {
            for args in [
                vec!["miso", "-r", flag],
                vec!["miso", flag, "-r"],
                vec!["miso", "--resume", flag],
            ] {
                assert_eq!(
                    parse_from(&args).unwrap(),
                    Command::Resume {
                        target: ResumeTarget::Pick,
                        options,
                    },
                    "{args:?}"
                );
            }
        }
        // Both together, in either order.
        let both = LaunchOptions {
            yolo: true,
            verbosity: Some(Verbosity::Quiet),
        };
        assert_eq!(
            parse_from(["miso", "-r", "--yolo", "--quiet"]).unwrap(),
            Command::Resume {
                target: ResumeTarget::Pick,
                options: both,
            }
        );
    }

    #[test]
    fn print_with_resume_and_no_id_is_rejected() {
        for args in [
            &["miso", "-r", "-p", "hi"][..],
            &["miso", "-p", "hi", "-r"],
            &["miso", "--resume", "--print", "hi"],
        ] {
            let err = parse_from(args).unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{args:?}"
            );
            assert!(err.to_string().contains("-p needs a session id"), "{err}");
        }
    }

    #[test]
    fn print_with_resume_and_an_id_is_unchanged() {
        let id = Uuid::new_v4();

        assert_eq!(
            parse_from(["miso", "-r", &id.to_string(), "-p", "hi"]).unwrap(),
            Command::Print(PrintOptions {
                prompt: "hi".into(),
                start: OpenStart::Resume { id },
                yolo: false,
            })
        );
    }

    #[test]
    fn help_explains_both_resume_forms_and_continue() {
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();

        assert!(help.contains("--resume"), "{help}");
        assert!(help.contains("SESSION_ID"), "{help}");
        assert!(help.contains("picker"), "{help}");
        assert!(help.contains("--continue"), "{help}");
        assert!(help.contains("most recent"), "{help}");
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
                target: ResumeTarget::Id(
                    Uuid::parse_str("123e4567-e89b-12d3-a456-426614174000").unwrap()
                ),
                options: LaunchOptions::default(),
            }
        );
    }

    #[test]
    fn yolo_flag_parses_alone_and_with_continue_or_resume() {
        let id = Uuid::new_v4();
        let options = LaunchOptions {
            yolo: true,
            verbosity: None,
        };
        assert_eq!(
            parse_from(["miso", "--yolo"]).unwrap(),
            Command::Run(options)
        );
        assert_eq!(
            parse_from(["miso", "--yolo", "-c"]).unwrap(),
            Command::Continue(options)
        );
        assert_eq!(
            parse_from(["miso", "--yolo", "-r", &id.to_string()]).unwrap(),
            Command::Resume {
                target: ResumeTarget::Id(id),
                options,
            }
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
    fn print_parses_alone_and_with_yolo_and_continue_or_resume() {
        let id = Uuid::new_v4();
        let resume = id.to_string();
        for (start_args, start) in [
            (&[][..], OpenStart::New),
            (&["--continue"], OpenStart::Continue),
            (&["--resume", &resume], OpenStart::Resume { id }),
        ] {
            for yolo in [false, true] {
                for flag in ["-p", "--print"] {
                    let mut args = vec!["miso", flag, "solve pi"];
                    args.extend(start_args);
                    args.extend(yolo.then_some("--yolo"));
                    assert_eq!(
                        parse_from(&args).unwrap(),
                        Command::Print(PrintOptions {
                            prompt: "solve pi".into(),
                            start: start.clone(),
                            yolo,
                        }),
                        "{args:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn print_needs_a_prompt_and_conflicts_with_subcommands_and_tui_flags() {
        for args in [
            &["miso", "-p"][..],
            &["miso", "-p", "--yolo"],
            &["miso", "-p", "hi", "daemon"],
            &["miso", "daemon", "-p", "hi"],
            &["miso", "-p", "hi", "acp"],
            &["miso", "-p", "hi", "auth", "openai"],
            &["miso", "-p", "hi", "--quiet"],
            &["miso", "--verbose", "-p", "hi"],
            &["miso", "-p", "hi", "--continue", "--resume", RESUME_ID],
        ] {
            assert!(parse_from(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn relaunched_takes_a_handover_file_and_stays_out_of_help() {
        assert_eq!(
            parse_from(["miso", "--relaunched", "/run/relaunch-1.json"]).unwrap(),
            Command::Relaunched("/run/relaunch-1.json".into())
        );
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();
        assert!(!help.contains("relaunched"), "{help}");
    }

    #[test]
    fn relaunched_conflicts_with_every_other_session_option() {
        for other in [
            &["-p", "hi"][..],
            &["-c"],
            &["-r", RESUME_ID],
            &["--yolo"],
            &["--quiet"],
            &["--verbose"],
            &["daemon"],
        ] {
            let mut args = vec!["miso", "--relaunched", "/run/relaunch-1.json"];
            args.extend(other);
            assert!(parse_from(&args).is_err(), "{args:?}");
        }
    }

    /// How a TUI asks a binary on disk whether it would take a handover, before it execs it.
    #[test]
    fn asking_the_version_of_a_relaunch_answers_only_where_the_option_is_known() {
        let err = parse_from(["miso", "--relaunched", "probe", "--version"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayVersion);

        // A build without the option fails on it before it reaches `--version`.
        let err = parse_from(["miso", "--unknown", "probe", "--version"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    const RESUME_ID: &str = "123e4567-e89b-12d3-a456-426614174000";

    #[test]
    fn verbosity_flags_apply_to_each_interactive_launch_with_or_without_yolo() {
        let id = Uuid::new_v4();
        for (flag, level) in [
            ("--quiet", Verbosity::Quiet),
            ("--verbose", Verbosity::Verbose),
        ] {
            for yolo in [false, true] {
                let options = LaunchOptions {
                    yolo,
                    verbosity: Some(level),
                };
                let mut args = vec!["miso", flag];
                if yolo {
                    args.push("--yolo");
                }
                assert_eq!(parse_from(&args).unwrap(), Command::Run(options));
                let resume_id = id.to_string();
                args.push("--continue");
                assert_eq!(parse_from(&args).unwrap(), Command::Continue(options));
                args.pop();
                args.extend(["--resume", &resume_id]);
                assert_eq!(
                    parse_from(args).unwrap(),
                    Command::Resume {
                        target: ResumeTarget::Id(id),
                        options,
                    }
                );
            }
        }
    }

    #[test]
    fn verbosity_flags_conflict_with_one_another_and_with_subcommands() {
        let err = parse_from(["miso", "--quiet", "--verbose"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
        for flag in ["--quiet", "--verbose"] {
            for args in [
                &["miso", "daemon", flag][..],
                &["miso", flag, "daemon"],
                &["miso", flag, "auth", "openai"],
                &["miso", "auth", "openai", flag],
                &["miso", flag, "acp"],
                &["miso", "acp", flag],
            ] {
                assert!(parse_from(args).is_err(), "{args:?}");
            }
        }
    }

    #[test]
    fn help_explains_quiet() {
        let help = parse_from(["miso", "--help"]).unwrap_err().to_string();
        assert!(
            help.contains("--quiet") && help.contains("Summarise thoughts and tool calls"),
            "{help}"
        );
        assert!(help.contains("--verbose"), "{help}");
    }

    #[test]
    fn continue_and_resume_flags_conflict() {
        let id = Uuid::new_v4().to_string();
        for args in [
            &["miso", "-c", "-r", &id][..],
            &["miso", "-c", "-r"],
            &["miso", "-r", "-c"],
        ] {
            let err = parse_from(args).unwrap_err();

            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{args:?}"
            );
        }
    }

    #[test]
    fn auth_help_points_claude_agent_users_to_claude() {
        let help = parse_from(["miso", "auth", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("claude auth login"), "{help}");
        assert_eq!(
            parse_from(["miso", "auth", "logout", "claude-agent"]).unwrap(),
            Command::AuthLogout(provider("claude-agent"))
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
    fn openrouter_auth_subcommand_rejects_removed_api_key_flag() {
        let err = parse_from(["miso", "auth", "openrouter", "--api-key", "sk-or-123"]).unwrap_err();

        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn openrouter_auth_command_prompts_and_writes_expected_auth_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openrouter_auth_command(&path, || Ok("sk-or-123".to_string())).unwrap();

        let store = miso_provider_http::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(miso_core::config::OPENROUTER_PROVIDER),
            Some(&miso_provider_http::AuthRecord::ApiKey {
                key: SecretValue::from("sk-or-123"),
            })
        );
    }

    #[test]
    fn openrouter_auth_interactive_path_stores_same_record_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        run_openrouter_auth_command(&path, || Ok("sk-or-456".to_string())).unwrap();

        let store = miso_provider_http::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(miso_core::config::OPENROUTER_PROVIDER),
            Some(&miso_provider_http::AuthRecord::ApiKey {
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
            miso_provider_http::store_openai_oauth_record(
                auth_path,
                "access-token".to_string(),
                "refresh-token".to_string(),
                42,
                Some("acct-123".to_string()),
            )
        })
        .unwrap();

        let store = miso_provider_http::AuthStore::load_from(&path).unwrap();
        assert_eq!(
            store.get(miso_core::config::OPENAI_OAUTH_PROVIDER),
            Some(&miso_provider_http::AuthRecord::OAuth {
                access: SecretValue::from("access-token"),
                refresh: SecretValue::from("refresh-token"),
                expires: 42,
                account_id: Some("acct-123".to_string()),
            })
        );
    }
}
