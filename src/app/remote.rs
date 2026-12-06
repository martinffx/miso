//! Startup on the daemon build: the terminal UI as a Client of the Daemon.
//!
//! `miso`, `miso --continue` and `miso --resume <id>` connect to the Daemon (starting it when it is
//! not running), `open` a root Session from the Client's directory and environment, `attach` for
//! its Snapshot, and run the same UI as the in-process build over an Agent Store that follows the
//! Daemon (`MisoUi`). The Daemon keeps the turn running when this process ends.
//!
//! The Daemon does not yet send the startup catalogs (`Opened.catalogs`, the catalogs task), so the
//! banner and panels are built from the config and from what `open` and `attach` answered. The
//! Skill Catalog is empty, the Agent Catalog holds only the built-in `general`, and the read roots
//! are the config's, expanded from the Client Environment.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{MisoUi, hard_exit, mode_entries, selection_metadata, shutdown_on_signals};
use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::{StartupSessionMode, overlay_session_model, stored_model};
use crate::agent::protocol::Command;
use crate::agent::workspace_scope::ReadRoot;
use crate::client::hello::Connecting;
use crate::client::reconnect::{Reconnect, ReconnectingClient};
use crate::client::{Client, DetachedDaemon, Inbound};
use crate::config::Config;
use crate::project::ClientEnv;
use crate::prompt::PromptModeRegistry;
use crate::protocol::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, RpcError, ServerMessage,
    ServerResult,
};
use crate::ui::store::AgentStore;
use crate::ui::store::agent::remote::DaemonConnection;
use crate::ui::theme::UiTheme;

/// How long the Daemon has to answer `open` and `attach` at startup.
const CALL_PATIENCE: Duration = Duration::from_secs(10);
/// How often startup looks for the answer.
const POLL: Duration = Duration::from_millis(5);

/// What the daemon-build startup is given.
pub struct ClientInputs<'a> {
    pub theme: UiTheme,
    pub config: &'a Config,
    pub prompt_modes: &'a PromptModeRegistry,
    /// The `miso.toml` the config was read from, shown beside the Config permission rules.
    pub config_path: PathBuf,
    /// New, Continue or Resume, as the command line chose.
    pub start: StartupSessionMode,
    /// The directory `miso` was launched from, canonical.
    pub cwd: PathBuf,
    pub env: ClientEnv,
}

/// Connects to the Daemon, opens the Session and runs the UI until the user quits. When the Client
/// has stopped for good (a newer Miso replaced the Daemon, or it would not seat us again), the
/// reason is printed to stderr once the terminal is back.
pub async fn run(inputs: ClientInputs<'_>) -> io::Result<()> {
    // Connecting is blocking IO, as the Client is: nothing else is running on this runtime yet.
    ClientApp::connect(Reconnect::current(Arc::new(DetachedDaemon)), inputs)?
        .run()
        .await
}

/// A Client of the Daemon with its Session open and its UI ready to run.
pub(crate) struct ClientApp {
    ui: MisoUi,
    store: AgentStore,
    ended: Ended,
}

impl ClientApp {
    /// Connects through `reconnect` (starting the Daemon when none is listening), opens the
    /// Session `inputs.start` names from `inputs.cwd` and `inputs.env`, and attaches to it.
    pub(crate) fn connect(reconnect: Reconnect, inputs: ClientInputs<'_>) -> io::Result<Self> {
        let ClientInputs {
            theme,
            config,
            prompt_modes,
            config_path,
            start,
            cwd,
            env,
        } = inputs;
        let open = OpenParams {
            start: open_start(start),
            cwd,
            env: env_map(&env),
        };
        let client = Client::connect_greeted(&reconnect.target(), Connecting::First)
            .map_err(io::Error::other)?;
        let link = Link::new(ReconnectingClient::new(client, reconnect)?);
        let ServerResult::Opened(opened) = link.call(ClientCall::Open(open.clone()))? else {
            return Err(io::Error::other(
                "the Daemon answered open with something else",
            ));
        };
        let attach = ClientCall::Attach(AttachParams {
            session_id: opened.session_id,
            since: None,
        });
        let ServerResult::Snapshot(snapshot) = link.call(attach)? else {
            return Err(io::Error::other(
                "the Daemon answered attach with something else",
            ));
        };

        // A resumed Session keeps its own model over the configured one, as in-process.
        let config = overlay_session_model(config.clone(), stored_model(&snapshot.session));
        let read_roots = ReadRoot::resolve_all(&config.permissions.read_roots, &env)
            .iter()
            .map(|root| root.path().to_path_buf())
            .collect();
        let metadata = selection_metadata(
            &config,
            mode_entries(prompt_modes),
            Arc::default(),
            opened.origin.workspace_root(),
            config_path,
            read_roots,
        );
        let ended = link.ended.clone();
        Ok(Self {
            ui: MisoUi::new(theme, Arc::new(AgentCatalog::default()), metadata),
            store: AgentStore::remote(Box::new(link), open, *snapshot),
            ended,
        })
    }

    /// Runs the UI. The Session stays in the Daemon when it ends.
    pub(crate) async fn run(self) -> io::Result<()> {
        let Self { ui, store, ended } = self;
        let quit = Arc::new(AtomicBool::new(false));
        // A signal ends the UI. There is no in-process Agent to shut down, so its command goes
        // nowhere; the receiver is held so the send does not fail.
        let (commands, _unread) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let signals = shutdown_on_signals(commands, quit.clone(), hard_exit)?;
        let result = ui.run(store, quit).await;
        signals.abort();
        // The terminal is restored by now, so this is seen.
        if let Some(reason) = ended.reason() {
            eprintln!("{reason}");
        }
        result
    }
}

fn open_start(mode: StartupSessionMode) -> OpenStart {
    match mode {
        StartupSessionMode::New => OpenStart::New,
        StartupSessionMode::Continue => OpenStart::Continue,
        StartupSessionMode::Resume(id) => OpenStart::Resume { id },
    }
}

/// The Client Environment as the wire carries it. A variable that is not UTF-8 is left out.
fn env_map(env: &ClientEnv) -> BTreeMap<String, String> {
    env.iter()
        .filter_map(|(name, value)| Some((name.to_str()?.to_owned(), value.to_str()?.to_owned())))
        .collect()
}

/// Why the Client stopped for good, once it has.
#[derive(Clone, Default)]
struct Ended(Arc<Mutex<Option<String>>>);

impl Ended {
    fn slot(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note(&self, inbound: &Inbound) {
        let reason = match inbound {
            Inbound::Upgraded => "Miso was upgraded; restart",
            Inbound::Lost(message) => message,
            _ => return,
        };
        self.slot().get_or_insert_with(|| reason.to_owned());
    }

    fn reason(&self) -> Option<String> {
        self.slot().clone()
    }
}

/// The Client as the Agent Store drives it. It holds what startup read past its answers, and
/// notes why the Client stopped for good, for `ClientApp::run` to say.
struct Link {
    client: ReconnectingClient,
    /// Arrived at startup after the answer being waited for: the store's first drain returns it.
    carried: Mutex<VecDeque<Inbound>>,
    ended: Ended,
}

impl Link {
    fn new(client: ReconnectingClient) -> Self {
        Self {
            client,
            carried: Mutex::default(),
            ended: Ended::default(),
        }
    }

    fn carried(&self) -> MutexGuard<'_, VecDeque<Inbound>> {
        self.carried.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `call` and waits for its answer. Whatever arrives before or after the answer is
    /// kept for the store. A Client that drops or stops meanwhile fails the call, since a
    /// reconnect voids it.
    fn call(&self, call: ClientCall) -> io::Result<ServerResult> {
        let id = Uuid::new_v4();
        self.client.send(&ClientMessage { id, call })?;
        let deadline = Instant::now() + CALL_PATIENCE;
        let mut kept = Vec::new();
        let answer = loop {
            let mut arrived: VecDeque<Inbound> = self.client.drain().collect();
            let mut answer = None;
            while let Some(inbound) = arrived.pop_front() {
                self.ended.note(&inbound);
                match inbound {
                    Inbound::Message(ServerMessage::Result {
                        id: answered,
                        result,
                    }) if answered == id => {
                        answer = Some(Ok(result));
                    }
                    Inbound::Message(ServerMessage::Error {
                        id: Some(answered),
                        error,
                    }) if answered == id => answer = Some(Err(refusal(&error))),
                    Inbound::Upgraded => answer = Some(Err(stopped("Miso was upgraded; restart"))),
                    Inbound::Lost(message) => answer = Some(Err(stopped(&message))),
                    Inbound::Reconnecting | Inbound::Reconnected(_) | Inbound::Disconnected(_) => {
                        answer = Some(Err(stopped("lost the daemon while starting")));
                    }
                    other => kept.push(other),
                }
                if answer.is_some() {
                    break;
                }
            }
            if let Some(answer) = answer {
                kept.extend(arrived);
                break answer;
            }
            if Instant::now() >= deadline {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the daemon did not answer",
                ));
            }
            thread::sleep(POLL);
        };
        self.carried().extend(kept);
        answer
    }
}

fn refusal(error: &RpcError) -> io::Error {
    io::Error::other(format!("could not open the session: {error}"))
}

fn stopped(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, message.to_owned())
}

impl DaemonConnection for Link {
    fn send(&self, message: &ClientMessage) -> io::Result<()> {
        self.client.send(message)
    }

    fn drain(&self) -> Vec<Inbound> {
        let mut arrived: Vec<Inbound> = self.carried().drain(..).collect();
        arrived.extend(self.client.drain());
        for inbound in &arrived {
            self.ended.note(inbound);
        }
        arrived
    }
}

#[cfg(test)]
mod tests;
