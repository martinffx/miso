//! The Daemon process: the instance lock, the socket, the signals and the idle timer around the
//! Server.
//!
//! One Daemon runs per runtime directory, held by an exclusive lock for the process's life. Every
//! stop is a crash (ADR-0015): a signal, or a Client's `shutdown`, ends the process with no
//! drain, and a socket it leaves behind is replaced by the next Daemon, which holds the lock and
//! so knows nobody serves it. The one orderly exit is idleness: no Client connected and no root live, for the grace period. A
//! root is live while a Client holds it or work executes, because a root with neither closes
//! itself (a call parked on an approval or a question is not executing), so the Daemon reads
//! "nothing executing" as an empty `SessionRegistry::live_roots`.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use semver::Version;
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::Runtime;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};

use super::host::{Host, HostInputs};
use super::server::Server;
use super::sessions::{Serving, SessionRegistry, resume_cut_off};
use crate::factory::ProviderPool;
use miso_core::config::{Config, ConfigState, ModelNames};
use miso_core::fs_private::{
    create_private_directory, flock_exclusive, reject_symlink, repair_private_directory,
    repair_private_file, runtime_dir,
};
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::{ClientEnv, UserPaths};
use miso_core::prompt::PromptModeRegistry;

/// How long the Daemon stays up with no Client and no executing work.
pub(crate) const IDLE_GRACE: Duration = Duration::from_secs(5 * 60);

/// How long `acquire_lock` waits for a held lock, and how often it tries meanwhile. A stopped
/// Daemon holds the lock for up to `SAVE_GRACE` (see `cut_off`).
const LOCK_PATIENCE: Duration = miso_session::SAVE_GRACE.saturating_add(Duration::from_secs(1));
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// The instance lock's file name in the runtime directory; the running Daemon holds it, so a second one cannot start.
pub(crate) const LOCK_FILE: &str = "daemon.lock";
/// The socket's file name in the runtime directory; Clients connect to it.
pub(crate) use miso_client::SOCKET_FILE;

/// Why `run` returned. A stop by signal is a crash: the caller exits the process at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// No Client and nothing executing for the grace period.
    Idle,
    /// SIGINT, SIGTERM or SIGHUP, with its number. A Client's `shutdown` stops as SIGTERM does.
    Signal(i32),
}

/// What `miso daemon` and `Hosted` are launched with: the process-wide state the Host is built from.
pub struct DaemonInputs {
    pub config: Config,
    pub prompt_modes: PromptModeRegistry,
    pub auth_path: PathBuf,
    pub config_path: PathBuf,
    pub config_state: ConfigState,
    /// The models.dev model names read at startup, passed to config saves.
    pub model_names: ModelNames,
    /// The Model Catalog. `run_foreground`'s caller refreshes it; `Hosted::start` does so itself.
    pub models: ModelCatalog,
    /// This build's id, which `hello` answers with.
    pub version: Version,
    /// Replaces the process's tracing filter after `/reload`.
    pub reload_log_filter: fn(&str),
}

/// The exclusive hold that makes this process the one Daemon of its runtime directory. The OS lets
/// go when the process exits, so the caller keeps it until then.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    /// Takes the lock in `dir`, creating the private directory. Fails with `WouldBlock` when another
    /// Daemon holds it.
    pub(crate) fn take(dir: &Path) -> io::Result<Self> {
        create_private_directory(dir)?;
        repair_private_directory(dir)?;
        let path = dir.join(LOCK_FILE);
        reject_symlink(&path)?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        repair_private_file(&path)?;
        flock_exclusive(&file).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("another daemon holds {}", path.display()),
            ),
            _ => error,
        })?;
        Ok(Self { _file: file })
    }
}

/// Takes the instance lock in the user's runtime directory. `miso daemon` calls it before any
/// other startup work, so a second Daemon fails before it resolves credentials or builds a Host.
/// A held lock is retried for a moment: a stopping Daemon closes its socket before its lock
/// goes, so a Client can have started this one already, and it launches only once.
pub fn acquire_lock() -> io::Result<InstanceLock> {
    take_within(&runtime_dir(), LOCK_PATIENCE)
}

fn take_within(dir: &Path, patience: Duration) -> io::Result<InstanceLock> {
    let deadline = std::time::Instant::now() + patience;
    loop {
        match InstanceLock::take(dir) {
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(LOCK_RETRY);
            }
            taken => return taken,
        }
    }
}

/// How long the runtime gets to finish what it is writing after an idle exit or a failure.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// Ends the Daemon's runtime after an idle exit or a failure; a stop by signal uses `cut_off`.
/// Dropping a runtime waits without limit for its blocking tasks, and one that is stuck would
/// leave an unreachable process behind.
pub fn end_runtime(runtime: Runtime) {
    end_runtime_within(runtime, EXIT_GRACE);
}

/// Ends this process's work as a crash would, for a caller that exits next (ADR-0015). The logs
/// close first, so nothing the stop ends is recorded: not a killed command's result, a dropped
/// stream or a Client gone. The runtime is left running: ending it would only let tasks see each
/// other end. Each `claude` gets a SIGTERM, as when it is dropped: closing its pipes would let it
/// finish its answer first. What was half done stays as a crash leaves it: a Sandboxed call's
/// private temp dir, a `write`'s or `edit`'s temporary file beside its target, a refreshed login
/// not yet saved.
pub fn cut_off() {
    if !miso_session::stop_saving() {
        tracing::warn!("the last changes of some Session were not written in time");
    }
    miso_tools::stop_all_process_groups();
    miso_provider_claude::stop_all_claude_processes();
}

/// `end_runtime` for a stop that cannot wait as long.
pub(crate) fn end_runtime_within(runtime: Runtime, grace: Duration) {
    runtime.shutdown_timeout(grace);
}

/// Runs the Daemon in the foreground, in the user's runtime directory, until `Stop`.
pub async fn run_foreground(lock: &InstanceLock, inputs: DaemonInputs) -> io::Result<Stop> {
    let version = inputs.version.clone();
    let registry = registry(inputs, Serving::Daemon)?;
    run(
        lock,
        &runtime_dir(),
        IDLE_GRACE,
        registry,
        version,
        ClientEnv::capture(),
    )
    .await
}

/// The registry over a new Host, the same for the Daemon and for `Hosted`.
pub(crate) fn registry(inputs: DaemonInputs, serving: Serving) -> io::Result<SessionRegistry> {
    let DaemonInputs {
        config,
        prompt_modes,
        auth_path,
        config_path,
        config_state,
        model_names,
        models,
        version: _,
        reload_log_filter,
    } = inputs;
    let store_root = config_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "config path has no parent"))?;
    let host = Host::new(HostInputs {
        reload_log_filter,
        config: &config,
        prompt_modes,
        // Nothing is resolved here: a Session whose provider has no credential still opens.
        providers: ProviderPool::from_config(auth_path.clone(), &config),
        auth_path,
        config_state,
        model_names,
        models,
    });
    let user = UserPaths {
        config_path,
        home: std::env::home_dir(),
    };
    Ok(SessionRegistry::new(serving, host, store_root, user))
}

/// Replaces a stale socket in `dir` and serves Clients on it, one task per connection, until a
/// signal or `grace` of idleness. Meanwhile it takes up the work the last Daemon was cut off from,
/// each login shell starting from `own_env`, and is not idle until it has. The
/// `InstanceLock` is the proof that no other Daemon serves `dir`.
pub(crate) async fn run(
    _lock: &InstanceLock,
    dir: &Path,
    grace: Duration,
    registry: SessionRegistry,
    version: Version,
    own_env: ClientEnv,
) -> io::Result<Stop> {
    let socket = dir.join(SOCKET_FILE);
    let listener = bind(&socket)?;
    tracing::info!(pid = std::process::id(), socket = %socket.display(), "daemon listening");

    let server = Server::new(registry.clone(), version);
    let mut connections = JoinSet::new();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    // With the handlers in place, so that a signal stops what this starts.
    let resume_pass = tokio::spawn(resume_cut_off(registry.clone(), own_env));
    // Idleness only starts or ends at an accept, a hang-up or a root closing, and a root closes
    // with no event the Daemon can wait on, so the Daemon looks at a few times per grace.
    let mut poll =
        tokio::time::interval((grace / 4).clamp(Duration::from_millis(10), Duration::from_secs(1)));
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut idle_since: Option<Instant> = None;
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let server = server.clone();
                    connections.spawn(serve_connection(server, stream));
                }
                Err(error) => {
                    tracing::warn!(%error, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            _ = poll.tick() => {}
            _ = server.shutdown_requested() => {
                tracing::info!("a Client asked the daemon to shut down");
                return Ok(stopped_by(libc::SIGTERM, connections));
            }
            _ = interrupt.recv() => return Ok(stopped_by(libc::SIGINT, connections)),
            _ = terminate.recv() => return Ok(stopped_by(libc::SIGTERM, connections)),
            _ = hangup.recv() => return Ok(stopped_by(libc::SIGHUP, connections)),
        }
        if resume_pass.is_finished() && connections.is_empty() && registry.live_roots().is_empty() {
            if idle_since.get_or_insert_with(Instant::now).elapsed() >= grace {
                break;
            }
        } else {
            idle_since = None;
        }
    }
    // Stop accepting, then leave. A Client that connects after this finds no socket and starts
    // its own Daemon; one already in the accept backlog is closed with no answer, which the Client
    // treats as no Daemon running (client/hello.rs) and starts its own too.
    drop(listener);
    if let Err(error) = fs::remove_file(&socket) {
        tracing::warn!(%error, "could not remove the socket");
    }
    tracing::info!("daemon idle; exiting");
    Ok(Stop::Idle)
}

/// The connections go with the process, not before it: a root must not see its Clients leave.
fn stopped_by(signal: i32, mut connections: JoinSet<()>) -> Stop {
    connections.detach_all();
    tracing::info!(signal, "daemon stopped by signal");
    Stop::Signal(signal)
}

pub(crate) async fn serve_connection(server: Server, stream: UnixStream) {
    let (reader, writer) = stream.into_split();
    if let Err(error) = server.serve(reader, writer).await {
        tracing::debug!(%error, "client stream failed");
    }
}

/// Binds `socket`, first removing what a Daemon that crashed left there: the lock is held, so
/// nothing serves it.
fn bind(socket: &Path) -> io::Result<UnixListener> {
    reject_symlink(socket)?;
    match fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    UnixListener::bind(socket)
}

#[cfg(test)]
mod tests;
