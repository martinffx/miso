use miso::cli::{LaunchOptions, PrintOptions};
use miso::daemon_control::Control;
use miso_core::build::Build;
use miso_session::StartupSessionMode;
use std::io::Write as _;
use std::sync::Mutex;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{
    EnvFilter, Layer as _, fmt, layer::SubscriberExt, util::SubscriberInitExt,
};

static TRACING_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);

/// Writes out the log lines still buffered. Statics are never dropped, so `main` calls this before
/// it returns, and a path that calls `process::exit` (which runs no destructors) calls it first.
fn flush_tracing() {
    drop(TRACING_GUARD.lock().ok().and_then(|mut guard| guard.take()));
}

#[derive(Debug, PartialEq)]
struct StartupConfig {
    prompt_modes: miso_core::prompt::PromptModeRegistry,
    load: ConfigLoad,
}

/// How the config load went: fully loaded, or failed in a way only auth commands survive.
#[derive(Debug, PartialEq)]
enum ConfigLoad {
    Loaded(Box<miso_core::config::LoadedConfig>),
    Deferred {
        config: Box<miso_core::config::Config>,
        error: String,
    },
}

impl StartupConfig {
    fn config(&self) -> &miso_core::config::Config {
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

/// What a command that does not finish at once goes on to run.
enum Launch {
    /// Miso as a Client of the Daemon, starting this Session.
    Client {
        start: StartupSessionMode,
        options: LaunchOptions,
    },
    /// `miso --resume` with no Session id: the Session Picker opens before Miso is a Client, and
    /// what it returns resumes as `--resume <id>` does.
    Pick(LaunchOptions),
    /// One prompt answered without the TUI.
    Print(PrintOptions),
    /// The Daemon, holding its instance lock.
    Daemon(miso_daemon::InstanceLock),
    /// An ACP agent on stdio, for an editor.
    Acp,
}

/// A `miso auth` command, which finishes at once.
enum AuthCommand {
    OpenAi,
    OpenRouter,
    Logout(miso_core::config::ProviderId),
}

/// A command, sorted before any startup work.
enum Plan {
    Auth(AuthCommand),
    /// `miso sessions`, which reads the Session Store and needs no loaded config.
    Sessions {
        all: bool,
    },
    /// `miso start`, `stop`, `restart` or `status`.
    Control(Control),
    /// `miso update`, which works with an invalid config, to install a release that fixes it.
    Update,
    Launch(Launch),
}

fn command_defers_config_errors(command: &miso::cli::Command) -> bool {
    matches!(
        command,
        miso::cli::Command::AuthOpenAi
            | miso::cli::Command::AuthOpenRouter
            | miso::cli::Command::AuthLogout(_)
            | miso::cli::Command::Sessions { .. }
            | miso::cli::Command::Update
            | miso::cli::Command::Control(Control::Stop | Control::Status)
    )
}

fn resolve_startup_config(
    command: &miso::cli::Command,
    config_result: Result<miso_core::config::LoadedConfig, miso_core::config::ConfigError>,
) -> Result<StartupConfig, miso_core::config::ConfigError> {
    let prompt_modes = miso_core::prompt::PromptModeRegistry::built_in();
    match config_result {
        Ok(loaded) => Ok(StartupConfig {
            prompt_modes,
            load: ConfigLoad::Loaded(Box::new(loaded)),
        }),
        Err(err) if command_defers_config_errors(command) => Ok(StartupConfig {
            prompt_modes,
            load: ConfigLoad::Deferred {
                config: Box::new(miso_core::config::Config::default()),
                error: err.to_string(),
            },
        }),
        Err(err) => Err(err),
    }
}

fn load_startup_config(
    command: &miso::cli::Command,
    config_path: &std::path::Path,
    model_names: &miso_core::config::ModelNames,
) -> Result<StartupConfig, miso_core::config::ConfigError> {
    let mut startup = resolve_startup_config(
        command,
        miso_core::config::Config::load_with_state_from(config_path, model_names),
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

fn init_tracing(config: &miso_core::config::Config, command: &miso::cli::Command) {
    let (log_level, _) =
        miso_core::config::effective_log_filter(&config.log_level, |key| std::env::var(key).ok());

    let env_filter = EnvFilter::new(&log_level);
    let (filter_layer, filter_handle) = tracing_subscriber::reload::Layer::new(env_filter);
    miso::logging::set_reload_filter(move |filter| {
        let _ = filter_handle.modify(|current| *current = EnvFilter::new(filter));
    });

    let log_path = miso_core::config::log_path();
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
    miso_ui::flush_log_with(flush_tracing);

    let layer = fmt::layer().with_writer(non_blocking).with_ansi(false);
    let layer = layer
        .event_format(miso_daemon::Tagged::new(match command {
            miso::cli::Command::Daemon => "daemon",
            miso::cli::Command::Acp => "acp",
            miso::cli::Command::Print(_) => "print",
            _ => "tui",
        }))
        // rmcp's events can quote URLs and header values, so no log level turns them on.
        .with_filter(miso_tools::without_library_logs());
    tracing_subscriber::registry()
        .with(filter_layer)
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
            // `eprintln!` panics when stderr is closed.
            let _ = writeln!(std::io::stderr(), "Error: {e}");
            if let Some(hint) = drafts_hint(std::env::args_os()) {
                let _ = writeln!(std::io::stderr(), "{hint}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

/// How to get the drafts back after a relaunched TUI could not start: none unless `args` name a
/// handover file that is still there. It names the binary as `args` ran it, which after a
/// relaunch is the recorded path.
fn drafts_hint(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<String> {
    let mut args = args.into_iter().peekable();
    let exe = std::path::PathBuf::from(args.peek()?);
    let Ok(miso::cli::Command::Relaunched(path)) = miso::cli::parse_from(args) else {
        return None;
    };
    path.exists().then(|| {
        let command = miso_ui::resume_command(&exe, &path);
        format!("To get your drafts back, run:\n  {command}")
    })
}

/// What `hello` carries as `version`: the package version, `+`, the git commit the build was
/// made from (`unknown` outside a repository). It is for information: only the package version is
/// compared. Only the binary reads the commit, so library code does not depend on it.
fn build_id() -> semver::Version {
    concat!(env!("CARGO_PKG_VERSION"), "+", env!("MISO_BUILD_COMMIT"))
        .parse()
        .expect("the build id is a semver version")
}

/// This process's build id and Build, made once.
fn identify() -> std::io::Result<(semver::Version, Build)> {
    let version = build_id();
    let release_target = option_env!("MISO_RELEASE_TARGET");
    #[cfg(debug_assertions)]
    let (version, release_target) = match test_build()? {
        Some(version) => (version, Some("test")),
        None => (version, release_target),
    };
    let build = Build::new(release_target, version.clone(), &std::env::current_exe()?)?;
    Ok((version, build))
}

/// Lets a test run a debug binary as a release: `MISO_TEST_BUILD=<semver version>`, such as
/// `0.3.0`, makes it a release of that version for the target `test`. A Daemon it starts
/// inherits the variable. A release build never reads it.
#[cfg(debug_assertions)]
fn test_build() -> std::io::Result<Option<semver::Version>> {
    let Some(value) = std::env::var_os("MISO_TEST_BUILD") else {
        return Ok(None);
    };
    match value.to_str().and_then(|value| value.parse().ok()) {
        Some(version) => Ok(Some(version)),
        None => Err(startup_error(
            std::io::ErrorKind::InvalidInput,
            format!("MISO_TEST_BUILD is not a version such as 0.3.0: {value:?}"),
        )),
    }
}

/// What `miso --version` prints. Other builds of Miso read the version as the second word, so a
/// source build says what it is after it.
fn version_line(version: &semver::Version, build: &Build) -> String {
    let mut package = version.clone();
    package.build = semver::BuildMetadata::EMPTY;
    match build {
        Build::Release { .. } => format!("miso {package}"),
        Build::Source { .. } => format!("miso {package} (source)"),
    }
}

fn run() -> std::io::Result<()> {
    let (version, build) = identify()?;
    let command = match miso::cli::parse_from(std::env::args_os()) {
        Ok(command) => command,
        Err(err) if err.kind() == clap::error::ErrorKind::DisplayVersion => {
            return writeln!(std::io::stdout(), "{}", version_line(&version, &build));
        }
        Err(err) => {
            let kind = err.kind();
            err.print().map_err(std::io::Error::other)?;
            if kind == clap::error::ErrorKind::DisplayHelp {
                return Ok(());
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid CLI arguments",
            ));
        }
    };
    // The Daemon takes its instance lock before any other startup work, so a second one fails
    // before it parses the model cache, loads the config or resolves credentials.
    let plan = match &command {
        miso::cli::Command::Run(options) => Plan::Launch(Launch::Client {
            start: StartupSessionMode::New,
            options: *options,
        }),
        miso::cli::Command::Continue(options) => Plan::Launch(Launch::Client {
            start: StartupSessionMode::Continue,
            options: *options,
        }),
        miso::cli::Command::Resume { target, options } => match target {
            miso::cli::ResumeTarget::Id(id) => Plan::Launch(Launch::Client {
                start: StartupSessionMode::Resume(*id),
                options: *options,
            }),
            miso::cli::ResumeTarget::Pick => Plan::Launch(Launch::Pick(*options)),
        },
        // The handover names the Session and its options.
        miso::cli::Command::Relaunched(_) => Plan::Launch(Launch::Client {
            start: StartupSessionMode::New,
            options: LaunchOptions::default(),
        }),
        miso::cli::Command::Print(options) => Plan::Launch(Launch::Print(options.clone())),
        miso::cli::Command::Daemon => Plan::Launch(Launch::Daemon(
            miso_daemon::acquire_lock().inspect_err(|e| {
                init_tracing(&miso_core::config::Config::default(), &command);
                tracing::error!(error = %e, "could not take the daemon instance lock");
            })?,
        )),
        miso::cli::Command::Acp => Plan::Launch(Launch::Acp),
        miso::cli::Command::DelegationRelay(socket) => return miso_tools::relay_delegation(socket),
        miso::cli::Command::Control(control) => Plan::Control(*control),
        miso::cli::Command::Update => Plan::Update,
        miso::cli::Command::Sessions { all } => Plan::Sessions { all: *all },
        miso::cli::Command::AuthOpenAi => Plan::Auth(AuthCommand::OpenAi),
        miso::cli::Command::AuthOpenRouter => Plan::Auth(AuthCommand::OpenRouter),
        miso::cli::Command::AuthLogout(provider) => {
            Plan::Auth(AuthCommand::Logout(provider.clone()))
        }
    };
    let config_path = miso_core::config::config_path();
    let model_names = miso_core::model_catalog::fetch::read_model_names();
    let startup_config = match load_startup_config(&command, &config_path, &model_names) {
        Ok(startup_config) => startup_config,
        Err(err) => {
            init_tracing(&miso_core::config::Config::default(), &command);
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
    if let ConfigLoad::Loaded(loaded) = &startup_config.load {
        for warning in &loaded.warnings {
            tracing::warn!("{warning}");
        }
    }
    for diagnostic in startup_config.prompt_modes.diagnostics() {
        tracing::warn!(prompt_file = %diagnostic.path.display(), warning = %diagnostic.message,
            "skipped prompt file");
    }
    let exe = build.exe().to_path_buf();
    let launch = match plan {
        Plan::Auth(auth) => {
            let config_ok = startup_config.deferred_error().is_none();
            return run_auth(auth, version, exe, config_ok);
        }
        Plan::Control(control) => {
            let code = miso::daemon_control::run(control, version, exe)?;
            flush_tracing();
            std::process::exit(code)
        }
        Plan::Sessions { all } => return miso::sessions::run(all),
        Plan::Update => {
            let code = miso::update::run(&build, releases())?;
            flush_tracing();
            std::process::exit(code)
        }
        Plan::Launch(launch) => launch,
    };

    let prompt_modes = startup_config.prompt_modes;
    let loaded = match startup_config.load {
        ConfigLoad::Loaded(loaded) => loaded,
        ConfigLoad::Deferred { error, .. } => {
            return Err(startup_error(std::io::ErrorKind::InvalidData, error));
        }
    };
    let miso_core::config::LoadedConfig {
        config,
        saved,
        env_locks,
        warnings: _,
    } = *loaded;
    let config_state = miso_core::config::ConfigState::new(saved, env_locks, &config_path);
    let lock = match launch {
        // Miso as a Client of the Daemon: the Daemon holds the credentials and runs the Session,
        // so nothing below (auth, provider, Agent) is needed.
        Launch::Client { start, options } => {
            let take_over = match command {
                miso::cli::Command::Relaunched(path) => {
                    Some(miso::app::remote::TakeOver::read(path))
                }
                _ => None,
            };
            return run_client(
                &config,
                &model_names,
                start,
                options,
                version,
                exe,
                take_over,
            );
        }
        // `miso --resume` with no id: the picker reads the Session Store and runs before the
        // Daemon is started, so browsing opens nothing. Leaving it opens nothing either.
        Launch::Pick(options) => {
            let id = match pick_session(&config, &launch_directory()?)? {
                Some(id) => id,
                None => return Ok(()),
            };
            // What the picker chose resumes exactly as `--resume <id>` does, with the same
            // LaunchOptions.
            return run_client(
                &config,
                &model_names,
                StartupSessionMode::Resume(id),
                options,
                version,
                exe,
                None,
            );
        }
        // Nothing but ACP reaches stdout: the handshake needs no credential, and the Daemon is
        // started only when a thread opens or the editor lists Sessions.
        Launch::Acp => return run_acp(config.providers.clone(), model_names, version, exe),
        Launch::Print(options) => {
            let inputs = daemon_inputs(
                config,
                prompt_modes,
                config_path,
                config_state,
                model_names,
                version,
                exe.clone(),
            )?;
            return run_print(options, inputs, exe);
        }
        Launch::Daemon(lock) => lock,
    };
    let inputs = daemon_inputs(
        config,
        prompt_modes,
        config_path,
        config_state,
        model_names,
        version,
        exe,
    )?;
    run_daemon(lock, inputs, &build)
}

/// Where a Daemon looks for releases. A test build never asks the published ones: it asks
/// `MISO_TEST_RELEASES`, and nowhere without one.
fn releases() -> miso_daemon::Releases {
    let test = cfg!(debug_assertions) && std::env::var_os("MISO_TEST_BUILD").is_some();
    let base = if test {
        std::env::var("MISO_TEST_RELEASES").unwrap_or_default()
    } else {
        miso_daemon::RELEASES.into()
    };
    miso_daemon::Releases::new(&base)
}

fn resolve_auth_path() -> std::io::Result<std::path::PathBuf> {
    miso_provider_http::auth_store_path().map_err(|e| {
        tracing::error!(error = %e, "failed to resolve auth store path");
        startup_error(std::io::ErrorKind::InvalidData, e)
    })
}

/// Runs a `miso auth` command, then restarts the Daemon so it reads the new credentials.
fn run_auth(
    command: AuthCommand,
    version: semver::Version,
    exe: std::path::PathBuf,
    config_ok: bool,
) -> std::io::Result<()> {
    let auth_path = resolve_auth_path()?;
    match command {
        AuthCommand::OpenAi => miso::cli::run_openai_auth_command(auth_path, |auth_path| {
            miso_provider_http::authorize_and_store(auth_path)
        })
        .map_err(|e| {
            tracing::error!(error = %e, "openai auth command failed");
            std::io::Error::other(e.to_string())
        })?,
        AuthCommand::OpenRouter => miso::cli::run_openrouter_auth_command(
            auth_path,
            miso::cli::prompt_for_openrouter_api_key,
        )
        .map_err(|e| {
            tracing::error!(error = %e, "openrouter auth command failed");
            std::io::Error::other(e.to_string())
        })?,
        AuthCommand::Logout(provider) => {
            miso_provider_http::remove_auth_records(auth_path, &provider).map_err(|e| {
                tracing::error!(error = %e, "auth logout command failed");
                std::io::Error::other(e.to_string())
            })?;
            println!("Logged out of {provider}.");
        }
    }
    miso::cli::restart_daemon_for_new_credentials(version, exe, config_ok)?;
    Ok(())
}

/// Runs the Session Picker for `miso --resume` with no Session id, with the Theme from `config`,
/// and returns the Session it chose, or `None` when the user left without choosing one.
///
/// The signal handlers are held for exactly as long as the picker does, and installed before it
/// takes the terminal, so a signal gives the terminal back instead of ending the process with it
/// still raw. Once the picker is gone its handlers are gone with it, so the UI installs its own
/// on a clean slate and its second-signal hard exit works as it does without a picker.
fn pick_session(
    config: &miso_core::config::Config,
    dir: &std::path::Path,
) -> std::io::Result<Option<uuid::Uuid>> {
    let signals = PickerSignals::hold();
    let chosen = miso::sessions::pick(
        dir,
        miso_core::config::ThemeName::parse(&config.theme),
        signals.quit(),
    );
    drop(signals);
    chosen.inspect_err(|e| {
        if e.kind() != std::io::ErrorKind::InvalidInput && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::error!(error = %e, "the session picker failed");
        }
    })
}

/// Set by [`PickerSignals`]'s handler: the picker reads it and leaves without choosing.
static PICKER_QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The signals that end the Session Picker: Ctrl-C from another process, and the hang-up and
/// terminate a closing terminal or a supervisor sends.
const PICKER_SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGHUP, libc::SIGTERM];

/// The signal handlers held while the picker owns the terminal. Dropping them puts back the
/// handlers that were there before, so nothing they installed outlives the picker.
struct PickerSignals {
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

impl PickerSignals {
    /// Takes SIGINT, SIGHUP and SIGTERM, turning each into the quit flag the picker reads.
    fn hold() -> Self {
        use std::sync::atomic::Ordering;

        PICKER_QUIT.store(false, Ordering::SeqCst);
        // SAFETY: all zeroes is a sigaction with no handler, no flags and an empty mask; the
        // flag records what was installed before, for the drop to put back.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = picker_quit as extern "C" fn(libc::c_int) as *const () as usize;
        // Other calls in progress are retried; `poll` still returns `EINTR`, so the picker's
        // wait ends at once and reads the flag.
        action.sa_flags = libc::SA_RESTART;
        let previous = PICKER_SIGNALS
            .iter()
            .map(|signal| {
                // SAFETY: both point to a sigaction, and the handler only sets an atomic flag,
                // which is safe to do at any point.
                let mut old = action;
                unsafe { libc::sigaction(*signal, &action, &mut old) };
                (*signal, old)
            })
            .collect();
        Self { previous }
    }

    /// The flag a signal sets, which the picker checks as it waits.
    fn quit(&self) -> &'static std::sync::atomic::AtomicBool {
        &PICKER_QUIT
    }
}

impl Drop for PickerSignals {
    fn drop(&mut self) {
        for (signal, old) in &self.previous {
            // SAFETY: `old` is what `sigaction` gave for this signal.
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

/// Sets the picker's quit flag from a signal. A signal handler may only touch async-signal-safe
/// state, and a store to a lock-free atomic is one.
extern "C" fn picker_quit(_: libc::c_int) {
    PICKER_QUIT.store(true, std::sync::atomic::Ordering::SeqCst);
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
fn run_client(
    config: &miso_core::config::Config,
    model_names: &miso_core::config::ModelNames,
    start: StartupSessionMode,
    options: LaunchOptions,
    version: semver::Version,
    exe: std::path::PathBuf,
    take_over: Option<miso::app::remote::TakeOver>,
) -> std::io::Result<()> {
    let cwd = launch_directory()?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    runtime
        .block_on(miso::app::remote::run(
            miso::app::remote::ClientInputs {
                theme: miso_core::config::ThemeName::parse(&config.theme),
                config,
                model_names,
                start,
                options,
                cwd,
                env: miso_core::project::ClientEnv::capture(),
            },
            version,
            exe,
            take_over,
        ))
        .inspect_err(|e| tracing::error!(error = %e, "client exited with error"))
}

/// What the Daemon, and a `miso -p` that finds none running, serve Sessions with.
fn daemon_inputs(
    config: miso_core::config::Config,
    prompt_modes: miso_core::prompt::PromptModeRegistry,
    config_path: std::path::PathBuf,
    config_state: miso_core::config::ConfigState,
    model_names: miso_core::config::ModelNames,
    version: semver::Version,
    exe: std::path::PathBuf,
) -> std::io::Result<miso_daemon::DaemonInputs> {
    Ok(miso_daemon::DaemonInputs {
        auth_path: resolve_auth_path()?,
        // Resolves each Provider Profile's models.dev mapping from the config's provider table.
        models: miso_core::model_catalog::ModelCatalog::with_providers(config.providers.clone()),
        config,
        prompt_modes,
        config_path,
        config_state,
        model_names,
        version,
        exe,
        reload_log_filter: miso::logging::reload_filter,
    })
}

/// Runs `miso -p`, and exits with its code.
fn run_print(
    options: PrintOptions,
    inputs: miso_daemon::DaemonInputs,
    exe: std::path::PathBuf,
) -> std::io::Result<()> {
    let code = miso::print::run(options, launch_directory()?, inputs, exe)?;
    flush_tracing();
    std::process::exit(code)
}

/// Runs `miso acp`: the ACP agent on stdio, until stdin closes.
fn run_acp(
    providers: miso_core::config::ProviderTable,
    model_names: miso_core::config::ModelNames,
    version: semver::Version,
    exe: std::path::PathBuf,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    runtime
        .block_on(miso_acp::run_stdio(providers, model_names, version, exe))
        .inspect_err(|e| tracing::error!(error = %e, "acp exited with error"))
}

/// Runs `miso daemon`: the Agent daemon in the foreground, until a Client or a signal stops it.
fn run_daemon(
    lock: miso_daemon::InstanceLock,
    inputs: miso_daemon::DaemonInputs,
    build: &Build,
) -> std::io::Result<()> {
    let releases = releases();
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tracing::error!(error = %e, "failed to create tokio runtime");
        startup_error(std::io::ErrorKind::Other, e)
    })?;
    let stopped = runtime.block_on(async {
        miso_core::model_catalog::fetch::spawn_refresh(inputs.models.clone());
        miso_daemon::run_foreground(&lock, inputs, build, releases).await
    });
    if let Ok(miso_daemon::Stop::Signal(signal)) = stopped {
        // `lock` stays held until the process is gone.
        miso_daemon::cut_off();
        flush_tracing();
        std::process::exit(128 + signal);
    }
    if let Ok(miso_daemon::Stop::Update) = stopped {
        miso_daemon::cut_off();
        flush_tracing();
        miso_daemon::exec_daemon(build.exe());
        // The next Client starts a Daemon.
        std::process::exit(1);
    }
    let stopped = stopped.inspect_err(|e| tracing::error!(error = %e, "daemon failed"));
    // A failure: the Daemon no longer serves, so free the lock now for the next one rather than
    // after the runtime ends. The sweep goes last, when no task can start a process.
    drop(lock);
    miso_daemon::end_runtime(runtime);
    miso_tools::stop_all_process_groups();
    stopped.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::config::Config;
    use miso_provider_http::{AuthRecord, AuthStore, SecretValue};

    #[test]
    fn auth_command_config_failures_fall_back_to_default_tracing_config() {
        let startup = resolve_startup_config(
            &miso::cli::Command::AuthOpenAi,
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap();

        assert_eq!(startup.config(), &Config::default());
        assert_eq!(startup.deferred_error(), Some("bad config"));
    }

    #[test]
    fn sessions_command_defers_config_errors_and_deferral_survives_a_bad_toml() {
        let startup = resolve_startup_config(
            &miso::cli::Command::Sessions { all: false },
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap();
        assert_eq!(startup.config(), &Config::default());
        assert_eq!(startup.deferred_error(), Some("bad config"));

        let tempdir = tempfile::tempdir().unwrap();
        let config_path = tempdir.path().join("miso.toml");
        std::fs::write(&config_path, "mode = \"review\"\n").unwrap();
        let startup = load_startup_config(
            &miso::cli::Command::Sessions { all: true },
            &config_path,
            &miso_core::config::ModelNames::default(),
        )
        .unwrap();
        assert!(
            startup
                .deferred_error()
                .unwrap()
                .contains("unsupported mode 'review'")
        );
    }

    #[test]
    fn run_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Run(LaunchOptions::default()),
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    #[test]
    fn continue_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Continue(LaunchOptions::default()),
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    #[test]
    fn resume_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Resume {
                target: miso::cli::ResumeTarget::Id(uuid::Uuid::new_v4()),
                options: LaunchOptions::default(),
            },
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    /// `miso -r` with no id fails on a broken config as `--resume <uuid>` does, before any picker
    /// could open.
    #[test]
    fn resume_pick_command_config_failures_remain_fatal() {
        let err = resolve_startup_config(
            &miso::cli::Command::Resume {
                target: miso::cli::ResumeTarget::Pick,
                options: LaunchOptions::default(),
            },
            Err(miso_core::config::ConfigError::Validation(
                "bad config".to_string(),
            )),
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "bad config");
    }

    /// The default config started on OpenAI, whose credentials these tests resolve.
    fn openai_config() -> Config {
        Config {
            model: miso_core::config::ModelId::from_legacy(
                miso_core::config::ProviderId::new("openai").unwrap(),
                "gpt-6.2-sol",
            ),
            ..Config::default()
        }
    }

    #[tokio::test]
    async fn startup_reports_clock_errors_without_panicking() {
        let config = openai_config();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let mut auth_store = AuthStore::default();
        auth_store.insert(
            miso_core::config::OPENAI_OAUTH_PROVIDER,
            AuthRecord::OAuth {
                access: SecretValue::from("access"),
                refresh: SecretValue::from("refresh"),
                expires: 1_000,
                account_id: Some("acct-1".to_string()),
            },
        );

        let err = miso_provider_http::resolve_credentials_for_startup_with(
            &config,
            &auth_store,
            &path,
            |_| None,
            || {
                Err(miso_provider_http::AuthError::OAuth(
                    "system clock error".to_string(),
                ))
            },
            |_refresh| async {
                Ok(miso_provider_http::RefreshTokenResponse {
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

    #[test]
    fn prompt_mode_load_failures_remain_fatal_for_run_command() {
        let tempdir = tempfile::tempdir().unwrap();
        let config_path = tempdir.path().join("miso.toml");
        std::fs::write(&config_path, "mode = \"review\"\n").unwrap();

        let err = load_startup_config(
            &miso::cli::Command::Run(LaunchOptions::default()),
            &config_path,
            &miso_core::config::ModelNames::default(),
        )
        .unwrap_err();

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

        let startup = load_startup_config(
            &miso::cli::Command::AuthOpenAi,
            &config_path,
            &miso_core::config::ModelNames::default(),
        )
        .unwrap();

        assert_eq!(startup.config().mode, "review");
        assert!(
            startup
                .deferred_error()
                .unwrap()
                .contains("unsupported mode 'review'")
        );
    }
}
