//! A `Client` that survives a dropped socket (US-6).
//!
//! `ReconnectingClient` keeps a table of the calls it sent and has not yet seen answered. When the
//! socket drops it dials again with a bounded exponential backoff, greets the Daemon, opens its
//! root again and attaches for a snapshot, sends each unanswered `request` again with its original
//! Request Id, and tells the drainer through `Inbound::Reconnecting` and `Inbound::Reconnected`.
//! The Daemon deduplicates a request by its id, except `/clear`, which it deduplicates per stream
//! only, so a retried `/clear` opens another fresh root. A call leaves the
//! table when its answer arrives, so the drainer sees one answer per call even when the Daemon
//! answers both the original and the retry.
//!
//! Where it runs: one supervisor thread owns the connection. It reads the socket, settles each
//! answer against the table, and does every blocking reconnect step (connect, `hello`, `open`,
//! `attach`), so the Runtime's per-frame `drain` is a `try_iter` that never waits. `send` from the
//! Runtime only takes two short locks and one socket write, and never waits on a reconnect: a
//! `request` sent while the socket is down is held in the table and goes out with the retries.
//!
//! A reconnect never starts a Daemon. One that finds no Daemon listening, finds another build's
//! (`ConnectError::Upgraded`), or reaches one that refuses to seat the Client on its Session
//! again, ends in `Inbound::Lost` or `Inbound::Upgraded` and the Client stops retrying for good.
//! Only a listening Daemon that drops the handshake, or a line that dropped again, is tried again
//! after the next backoff.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryIter};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::hello::{Connecting, KILL_AFTER, OsSignals, Signaller, Target};
use super::{
    CALL_PATIENCE, Client, ConnectError, Inbound, Launcher, START_PATIENCE, daemon_not_running,
    write_line,
};
use crate::agent::protocol::{Outcome, Reply};
use crate::protocol::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, ServerMessage, ServerResult,
    Snapshot,
};

/// The wait between reconnect attempts: `first`, doubling up to `cap`.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub first: Duration,
    pub cap: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            first: Duration::from_millis(50),
            cap: Duration::from_secs(2),
        }
    }
}

impl Backoff {
    fn after(self, delay: Duration) -> Duration {
        (delay * 2).min(self.cap)
    }
}

/// Where to dial again, and how to start or stop a Daemon on the first connect. A reconnect
/// starts and stops nothing: the launcher, signaller and waits serve the first connect only.
/// Owned, because the supervisor thread outlives the caller's stack.
pub struct Reconnect {
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub launcher: Arc<dyn Launcher + Send + Sync>,
    pub signaller: Arc<dyn Signaller + Send + Sync>,
    pub patience: Duration,
    pub kill_after: Duration,
    pub backoff: Backoff,
}

impl Reconnect {
    /// The current user's Daemon, with the usual waits.
    pub fn current(launcher: Arc<dyn Launcher + Send + Sync>) -> Self {
        Self {
            socket: super::socket_path(),
            lock: crate::fs_private::runtime_dir().join(crate::daemon::LOCK_FILE),
            launcher,
            signaller: Arc::new(OsSignals),
            patience: START_PATIENCE,
            kill_after: KILL_AFTER,
            backoff: Backoff::default(),
        }
    }

    /// Where a connect or a reconnect dials, with this config's waits.
    pub fn target(&self) -> Target<'_> {
        Target {
            socket: self.socket.clone(),
            lock: self.lock.clone(),
            launcher: &*self.launcher,
            signaller: &*self.signaller,
            patience: self.patience,
            kill_after: self.kill_after,
        }
    }
}

/// The socket as the callers see it.
enum Link {
    Up(UnixStream),
    /// Dropped: a supervisor is dialling.
    Reconnecting,
    /// Given up for good, or the Client was dropped.
    Stopped,
}

/// The root the Client holds, as far as seating it again needs.
#[derive(Clone)]
struct Root {
    session_id: Uuid,
    cwd: PathBuf,
    env: BTreeMap<String, String>,
}

/// The calls sent and not yet answered, in send order, and the root they are about.
#[derive(Default)]
struct Table {
    pending: Vec<ClientMessage>,
    root: Option<Root>,
}

impl Table {
    /// Whether the drainer should see `message`. An answer removes its call from the table; one
    /// whose call is not in it is a second answer (or a stale one) and is dropped. Notifications
    /// and errors with no id pass.
    fn settle(&mut self, message: &ServerMessage) -> bool {
        let id = match message {
            ServerMessage::Result { id, .. } => *id,
            ServerMessage::Error { id: Some(id), .. } => *id,
            ServerMessage::Error { id: None, .. } | ServerMessage::SessionUpdate { .. } => {
                return true;
            }
        };
        let Some(at) = self.pending.iter().position(|call| call.id == id) else {
            return false;
        };
        let call = self.pending.remove(at);
        if let ServerMessage::Result { result, .. } = message {
            self.learn(&call.call, result);
        }
        true
    }

    /// Follows the root the Daemon seats the Client on: the one `open` opened, then the one a
    /// `/clear` moved it to.
    fn learn(&mut self, call: &ClientCall, result: &ServerResult) {
        match (call, result) {
            (ClientCall::Open(open), ServerResult::Opened(opened)) => {
                self.root = Some(Root {
                    session_id: opened.session_id,
                    cwd: open.cwd.clone(),
                    env: open.env.clone(),
                });
            }
            (
                _,
                ServerResult::Reply(Reply::Accepted {
                    outcome:
                        Some(Outcome::NewSession {
                            session_id: Some(session_id),
                        }),
                    ..
                }),
            ) => {
                if let Some(root) = &mut self.root {
                    root.session_id = *session_id;
                }
            }
            _ => {}
        }
    }
}

struct Shared {
    /// Taken before `table`, and the only one held across a socket write.
    link: Mutex<Link>,
    table: Mutex<Table>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Only a `request` is sent again after a reconnect: the Daemon deduplicates it by id.
fn is_request(message: &ClientMessage) -> bool {
    matches!(message.call, ClientCall::Request(_))
}

/// A `Client` that dials again when the socket drops. Built from a greeted `Client`.
pub struct ReconnectingClient {
    shared: Arc<Shared>,
    inbox: Receiver<Inbound>,
}

impl ReconnectingClient {
    /// Takes over `client`, which is already greeted, and starts the supervisor thread.
    pub fn new(client: Client, config: Reconnect) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            link: Mutex::new(Link::Up(client.writer.try_clone()?)),
            table: Mutex::default(),
        });
        let (out, inbox) = mpsc::channel();
        let supervised = shared.clone();
        thread::Builder::new()
            .name("miso-client-supervisor".into())
            .spawn(move || supervise(client, &config, &supervised, &out))?;
        Ok(Self { shared, inbox })
    }

    /// Sends `message` and keeps it until it is answered. A `request` sent while the socket is
    /// down is held and goes out after the reconnect; any other call fails with `NotConnected`,
    /// because a reconnect voids it.
    pub fn send(&self, message: &ClientMessage) -> io::Result<()> {
        let mut link = locked(&self.shared.link);
        let retried = is_request(message);
        let writer = match &mut *link {
            Link::Up(writer) => Some(writer),
            Link::Reconnecting if retried => None,
            Link::Reconnecting | Link::Stopped => {
                return Err(io::ErrorKind::NotConnected.into());
            }
        };
        locked(&self.shared.table).pending.push(message.clone());
        let Some(writer) = writer else { return Ok(()) };
        match write_line(writer, message) {
            Ok(()) => Ok(()),
            // The drop shows up as `Reconnecting`, and the request goes out again then.
            Err(_) if retried => Ok(()),
            Err(error) => {
                locked(&self.shared.table)
                    .pending
                    .retain(|call| call.id != message.id);
                Err(error)
            }
        }
    }

    /// What has arrived since the last call, without waiting: the Runtime's per-frame drain.
    pub fn drain(&self) -> TryIter<'_, Inbound> {
        self.inbox.try_iter()
    }
}

impl Drop for ReconnectingClient {
    /// Closes the socket, which ends the supervisor's read, and stops it dialling again.
    fn drop(&mut self) {
        let mut link = locked(&self.shared.link);
        if let Link::Up(writer) = &*link {
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
        *link = Link::Stopped;
    }
}

/// Why a reconnect attempt did not produce a connection.
enum Attempt {
    /// Try again after the next backoff.
    Retry,
    /// Give up and tell the drainer.
    Stop(Box<Inbound>),
    /// The `ReconnectingClient` is gone.
    Dropped,
}

/// Reads the socket, settles what it reads and reconnects when it ends, until the Client is
/// dropped or a reconnect gives up.
fn supervise(mut client: Client, config: &Reconnect, shared: &Shared, out: &Sender<Inbound>) {
    loop {
        if !pump(&client, shared, out) {
            return;
        }
        {
            let mut link = locked(&shared.link);
            if matches!(*link, Link::Stopped) {
                return;
            }
            *link = Link::Reconnecting;
        }
        if out.send(Inbound::Reconnecting).is_err() {
            return;
        }
        match redial(config, shared) {
            Ok((again, snapshot)) => {
                client = again;
                if out.send(Inbound::Reconnected(snapshot)).is_err() {
                    return;
                }
            }
            Err(Attempt::Stop(inbound)) => {
                *locked(&shared.link) = Link::Stopped;
                let _ = out.send(*inbound);
                return;
            }
            Err(Attempt::Retry | Attempt::Dropped) => return,
        }
    }
}

/// Forwards what `client` reads until its stream ends (`true`) or the drainer is gone (`false`).
fn pump(client: &Client, shared: &Shared, out: &Sender<Inbound>) -> bool {
    loop {
        let inbound = match client.inbox.recv() {
            Ok(Inbound::Message(message)) => {
                if !locked(&shared.table).settle(&message) {
                    continue;
                }
                Inbound::Message(message)
            }
            Ok(Inbound::Disconnected(_)) | Err(_) => return true,
            Ok(other) => other,
        };
        if out.send(inbound).is_err() {
            return false;
        }
    }
}

/// Dials until a connection is back and seated, or an attempt says to stop.
fn redial(config: &Reconnect, shared: &Shared) -> Result<(Client, Option<Box<Snapshot>>), Attempt> {
    let mut delay = config.backoff.first;
    loop {
        match attempt(config, shared) {
            Err(Attempt::Retry) => {}
            done => return done,
        }
        if matches!(*locked(&shared.link), Link::Stopped) {
            return Err(Attempt::Dropped);
        }
        thread::sleep(delay);
        delay = config.backoff.after(delay);
    }
}

/// One try: connect and greet, seat the Client on its root again, then send the unanswered
/// requests again and make the new socket the live one.
fn attempt(
    config: &Reconnect,
    shared: &Shared,
) -> Result<(Client, Option<Box<Snapshot>>), Attempt> {
    let mut client = match Client::connect_greeted(&config.target(), Connecting::Reconnect) {
        Ok(client) => client,
        Err(ConnectError::Upgraded) => return Err(Attempt::Stop(Box::new(Inbound::Upgraded))),
        Err(ConnectError::Io { source, .. }) if daemon_not_running(&source) => {
            return Err(lost("the daemon stopped; run miso again"));
        }
        Err(error @ ConnectError::Io { .. }) => return Err(lost(&error.to_string())),
        Err(error) => {
            tracing::debug!(%error, "reconnect attempt failed");
            return Err(Attempt::Retry);
        }
    };
    let root = locked(&shared.table).root.clone();
    let snapshot = root.map(|root| client.seat(&root)).transpose()?;
    let mut link = locked(&shared.link);
    if matches!(*link, Link::Stopped) {
        return Err(Attempt::Dropped);
    }
    let mut writer = client.writer.try_clone().map_err(|_| Attempt::Retry)?;
    let mut table = locked(&shared.table);
    // Held in `link` order: nothing is sent between these writes and the swap.
    table.pending.retain(is_request);
    for message in &table.pending {
        write_line(&mut writer, message).map_err(|_| Attempt::Retry)?;
    }
    *link = Link::Up(writer);
    Ok((client, snapshot))
}

impl Client {
    /// Opens `root` again and attaches to it, answering its snapshot.
    fn seat(&mut self, root: &Root) -> Result<Box<Snapshot>, Attempt> {
        let open = ClientCall::Open(OpenParams {
            start: OpenStart::Resume {
                id: root.session_id,
            },
            cwd: root.cwd.clone(),
            env: root.env.clone(),
        });
        let ServerResult::Opened(_) = self.call(open)? else {
            return Err(lost("the Daemon answered open with something else"));
        };
        let attach = ClientCall::Attach(AttachParams {
            session_id: root.session_id,
            since: None,
        });
        match self.call(attach)? {
            ServerResult::Snapshot(snapshot) => Ok(snapshot),
            _ => Err(lost("the Daemon answered attach with something else")),
        }
    }

    /// Sends `call` and waits for its answer. The Daemon refusing it ends the reconnect; the
    /// connection failing is for the next attempt.
    fn call(&mut self, call: ClientCall) -> Result<ServerResult, Attempt> {
        let id = Uuid::new_v4();
        self.send(&ClientMessage { id, call })
            .map_err(|_| Attempt::Retry)?;
        let deadline = Instant::now() + CALL_PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(Inbound::Message(ServerMessage::Result {
                    id: answered,
                    result,
                })) if answered == id => return Ok(result),
                Ok(Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error,
                })) if answered == id => {
                    return Err(lost(&format!(
                        "the daemon would not reopen the session: {error}"
                    )));
                }
                Ok(Inbound::Disconnected(_))
                | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    return Err(Attempt::Retry);
                }
                // Nothing else is due before the answer.
                Ok(_) => {}
            }
        }
    }
}

fn lost(reason: &str) -> Attempt {
    Attempt::Stop(Box::new(Inbound::Lost(reason.to_owned())))
}

#[cfg(test)]
mod tests;
