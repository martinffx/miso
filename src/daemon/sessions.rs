//! The Session Registry: the daemon's live root Sessions, shared by every Client.
//!
//! `open` joins a live root by id or starts one, and hands back an `Attached`. A root stays live
//! while a Client is attached or work is executing; once neither holds it, the registry stops it.
//! The registry keeps one `SessionView` per root as that liveness token: the loop shuts down when
//! every view is dropped, so dropping this one is how a root is stopped.
//!
//! A root goes Starting or Live, then Closing, then gone. Each change of state is made under one
//! lock that is never held across an await, and a slot that is Starting or Closing carries a
//! channel its sender drops when the change is done. An `open` that meets one waits on it and
//! starts over, so it never races a loop that still holds the Session Log's lock.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::host::Host;
use crate::agent::live_session::attach::FeedHandle;
use crate::agent::live_session::{LiveSessionError, SessionView, StartupSessionMode};
use crate::agent::protocol::{AgentError, Command};
use crate::agent::types::{
    AssistantTurn, CallSettings, Item, ItemId, Session, ToolItemStatus, Turn, TurnStatus,
    UserTurnStatus,
};
use crate::project::{ClientEnv, Project, ProjectContext, ProjectError, SessionOrigin, UserPaths};
use crate::protocol::OpenStart;
use crate::session_store::{SessionStore, SessionStoreError};
use crate::startup::{Startup, StartupError, resolve_startup};

/// Why a root could not be opened. The server maps each to its wire error.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpenError {
    /// No such Session, or no Session to continue, or a Workspace Root that is gone.
    #[error("{0}")]
    NotFound(String),
    /// The Session Log is corrupt or in a format this build cannot open.
    #[error("{0}")]
    Corrupt(String),
    /// Anything else: the store, a Provider's credentials, or another process holding the Session.
    #[error("{0}")]
    Io(String),
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound(error.to_string()),
            io::ErrorKind::InvalidData => Self::Corrupt(error.to_string()),
            _ => Self::Io(error.to_string()),
        }
    }
}

impl From<ProjectError> for OpenError {
    fn from(error: ProjectError) -> Self {
        match error {
            ProjectError::MissingWorkspaceRoot(_) => Self::NotFound(error.to_string()),
            other => Self::Io(other.to_string()),
        }
    }
}

impl From<SessionStoreError> for OpenError {
    fn from(error: SessionStoreError) -> Self {
        crate::startup::map_live_session_error(LiveSessionError::Store(error)).into()
    }
}

impl From<StartupError> for OpenError {
    fn from(error: StartupError) -> Self {
        match error {
            StartupError::Project(error) => error.into(),
            StartupError::Session(error) => crate::startup::map_live_session_error(error).into(),
        }
    }
}

/// The registry of live roots. Clones share it.
#[derive(Clone)]
pub(crate) struct SessionRegistry(Arc<Inner>);

struct Inner {
    host: Arc<Host>,
    /// The directory the Session Store lives under.
    store_root: PathBuf,
    user: UserPaths,
    roots: Arc<Roots>,
}

impl SessionRegistry {
    pub(crate) fn new(host: Host, store_root: PathBuf, user: UserPaths) -> Self {
        Self(Arc::new(Inner {
            host: Arc::new(host),
            store_root,
            user,
            roots: Arc::default(),
        }))
    }

    /// Opens a root for a Client launched from `cwd` with `env`: joins the live root `start`
    /// names, or starts it. `New` always starts a fresh root. A root already live keeps the
    /// Project Context it started with; the Client's `cwd` and `env` are used only to start one
    /// (and by `Attached::start_new`).
    pub(crate) async fn open(
        &self,
        start: OpenStart,
        cwd: PathBuf,
        env: ClientEnv,
    ) -> Result<Attached, OpenError> {
        let seat = self.seat(start, &cwd, &env).await?;
        Ok(Attached {
            seat,
            registry: self.clone(),
            cwd,
            env,
        })
    }

    /// The ids of the roots the registry holds now, whatever their state.
    pub(crate) fn live_roots(&self) -> Vec<Uuid> {
        self.0.roots.lock().keys().copied().collect()
    }

    /// The seat for a root, found or started on a task of its own: a Client that stops waiting
    /// cannot leave a root half started. A root nobody then holds is stopped like any other.
    async fn seat(&self, start: OpenStart, cwd: &Path, env: &ClientEnv) -> Result<Seat, OpenError> {
        let (registry, cwd, env) = (self.clone(), cwd.to_path_buf(), env.clone());
        joined(tokio::spawn(async move { registry.open_root(start, cwd, env).await }).await)?
    }

    async fn open_root(
        &self,
        start: OpenStart,
        cwd: PathBuf,
        env: ClientEnv,
    ) -> Result<Seat, OpenError> {
        loop {
            let target = match &start {
                OpenStart::New => None,
                OpenStart::Resume { id } => Some(*id),
                OpenStart::Continue => Some(self.latest(&cwd).await?),
            };
            let (pending, mode) = match target {
                None => (None, StartupSessionMode::New),
                Some(id) => match self.0.roots.claim(id) {
                    Claim::Joined(seat) => return Ok(seat),
                    Claim::Wait(done) => {
                        wait(done).await;
                        continue;
                    }
                    Claim::Vacant(pending) => (Some(pending), StartupSessionMode::Resume(id)),
                },
            };
            return self.start_root(pending, mode, &cwd, env).await;
        }
    }

    /// The id of the latest Session of the Workspace Root `cwd` is in.
    ///
    /// Found before claiming on purpose, so the caller reads the record while the slot is
    /// Starting. Resolving first could commit a stale model if the live root switched models and
    /// closed in between.
    async fn latest(&self, cwd: &Path) -> Result<Uuid, OpenError> {
        let (store_root, cwd) = (self.0.store_root.clone(), cwd.to_path_buf());
        joined(
            tokio::task::spawn_blocking(move || {
                let origin = SessionOrigin::from_launch(&cwd)?;
                let project = Project::from_origin(&origin)?;
                let store = SessionStore::from_config_root(store_root, project, origin);
                match store.latest()? {
                    Some(stored) => Ok(stored.id()),
                    None => Err(OpenError::NotFound(format!(
                        "no stored session found for workspace root {}",
                        store.origin().workspace_root().display()
                    ))),
                }
            })
            .await,
        )?
    }

    /// Starts the root `mode` names and registers it, taking the first seat. `pending` is the
    /// slot already claimed for a stored Session; a new one is claimed once its id exists. An
    /// error leaves nothing claimed.
    async fn start_root(
        &self,
        pending: Option<Pending>,
        mode: StartupSessionMode,
        cwd: &Path,
        env: ClientEnv,
    ) -> Result<Seat, OpenError> {
        let host = &self.0.host;
        let (store_root, user, cwd) = (
            self.0.store_root.clone(),
            self.0.user.clone(),
            cwd.to_path_buf(),
        );
        let limits = host.config().tools.limits.clone();
        let startup = joined(
            tokio::task::spawn_blocking(move || -> Result<Startup, OpenError> {
                let launch = cwd.canonicalize()?;
                Ok(resolve_startup(
                    store_root, &user, env, &limits, &launch, mode,
                )?)
            })
            .await,
        )??;
        let model = startup
            .model()
            .cloned()
            .unwrap_or_else(|| host.config().model.clone());
        let provider = host
            .providers()
            .get(&model.provider().to_string())
            .await
            .map_err(|error| OpenError::Io(error.to_string()))?;
        let settings = CallSettings {
            model,
            reasoning_effort: host.config().reasoning_effort,
        };
        let blocking_host = host.clone();
        let root = joined(
            tokio::task::spawn_blocking(move || {
                blocking_host.start_root(startup, settings, provider)
            })
            .await,
        )??;

        let id = root.live_session.session().id();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let feed = root.live_session.feed_handle();
        let context = root.context.clone();
        let (view, handle) = root.spawn(command_rx);
        let live = Arc::new(LiveRoot {
            id,
            commands,
            feed,
            context,
            clients: watch::Sender::new(0),
        });
        let pending = match pending {
            Some(pending) => pending,
            None => match self.0.roots.claim(id) {
                Claim::Vacant(pending) => pending,
                Claim::Joined(_) | Claim::Wait(_) => {
                    return Err(OpenError::Io(format!("Session {id} is already open")));
                }
            },
        };
        let seat = pending.live(live.clone());
        tokio::spawn(watch_root(self.0.roots.clone(), live, view, handle));
        Ok(seat)
    }
}

/// A Client's hold on one live root, taken by opening it. The root stays live while any is held.
/// Dropping it, or moving to a new Session, gives the hold up.
pub(crate) struct Attached {
    seat: Seat,
    registry: SessionRegistry,
    /// Where the Client was launched, kept to open it a fresh Session.
    cwd: PathBuf,
    env: ClientEnv,
}

impl Attached {
    pub(crate) fn session_id(&self) -> Uuid {
        self.seat.0.id
    }

    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the root runs in.
    pub(crate) fn context(&self) -> &Arc<ProjectContext> {
        &self.seat.0.context
    }

    /// Follows the root without a command to its loop.
    pub(crate) fn feed(&self) -> FeedHandle {
        self.seat.0.feed.clone()
    }

    /// The Session Store the root's Session Log, and its children's, live in.
    pub(crate) fn store(&self) -> SessionStore {
        let context = self.context();
        SessionStore::from_config_root(
            self.registry.0.store_root.clone(),
            context.project.clone(),
            context.origin.clone(),
        )
    }

    /// Sends `command` to the root's loop. If the loop has ended the command is dropped, with its
    /// reply sender, so whoever waits on the reply sees it closed.
    pub(crate) fn send(&self, command: Command) -> Result<(), RootEnded> {
        self.seat.0.commands.send(command).map_err(|_| RootEnded)
    }

    /// `/new`: this Client moves to a fresh root and leaves the old one, which any other Client
    /// stays on and whose work goes on. If the fresh root cannot be opened this Client stays.
    pub(crate) async fn start_new(&mut self) -> Result<(), OpenError> {
        self.seat = self
            .registry
            .seat(OpenStart::New, &self.cwd, &self.env)
            .await?;
        Ok(())
    }
}

/// The root's loop has ended, so it takes no more commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the root has ended")]
pub(crate) struct RootEnded;

/// One attached Client's count on a root. Taken under the registry's lock, so a decision to close
/// that holds the lock sees every Client that joined.
struct Seat(Arc<LiveRoot>);

impl Seat {
    fn take(root: &Arc<LiveRoot>) -> Self {
        root.clients.send_modify(|clients| *clients += 1);
        Self(root.clone())
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.clients.send_modify(|clients| *clients -= 1);
    }
}

/// What a Client reaches a live root through.
struct LiveRoot {
    id: Uuid,
    commands: mpsc::UnboundedSender<Command>,
    feed: FeedHandle,
    context: Arc<ProjectContext>,
    /// How many seats are held; changed only through `Seat`.
    clients: watch::Sender<usize>,
}

/// Where a root is in its life.
enum Slot {
    /// Being started: nothing else may start it.
    Starting(watch::Receiver<()>),
    Live(Arc<LiveRoot>),
    /// Its loop is stopping and holds the Session Log until it has finished.
    Closing(watch::Receiver<()>),
}

/// The slots of the roots, behind the one lock every change of state is made under. The lock is a
/// std mutex and is never held across an await.
#[derive(Default)]
struct Roots(Mutex<HashMap<Uuid, Slot>>);

enum Claim {
    /// The root is live and a seat on it is taken.
    Joined(Seat),
    /// The root is starting or closing; wait, then claim again.
    Wait(watch::Receiver<()>),
    /// Nothing holds the id: it is now Starting, and this is the way out of that state.
    Vacant(Pending),
}

impl Roots {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Slot>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn claim(self: &Arc<Self>, id: Uuid) -> Claim {
        let mut slots = self.lock();
        match slots.get(&id) {
            Some(Slot::Live(root)) => Claim::Joined(Seat::take(root)),
            Some(Slot::Starting(done) | Slot::Closing(done)) => Claim::Wait(done.clone()),
            None => {
                let (wake, done) = watch::channel(());
                slots.insert(id, Slot::Starting(done));
                Claim::Vacant(Pending::new(self, id, wake))
            }
        }
    }

    /// Moves `root` to Closing if no seat is held and `idle` says nothing is executing, both
    /// decided under the lock.
    fn begin_close(
        self: &Arc<Self>,
        root: &Arc<LiveRoot>,
        idle: impl FnOnce() -> bool,
    ) -> Option<Pending> {
        let mut slots = self.lock();
        let ours = matches!(slots.get(&root.id), Some(Slot::Live(live)) if Arc::ptr_eq(live, root));
        if !ours || *root.clients.borrow() != 0 || !idle() {
            return None;
        }
        let (wake, done) = watch::channel(());
        slots.insert(root.id, Slot::Closing(done));
        Some(Pending::new(self, root.id, wake))
    }

    /// Drops a root whose loop ended by itself.
    fn forget(&self, root: &Arc<LiveRoot>) {
        let mut slots = self.lock();
        if matches!(slots.get(&root.id), Some(Slot::Live(live)) if Arc::ptr_eq(live, root)) {
            slots.remove(&root.id);
        }
    }
}

/// A slot that is Starting or Closing. Dropping it ends the state: the slot is removed unless
/// `live` made it Live, and whoever waited on it wakes.
struct Pending {
    roots: Arc<Roots>,
    id: Uuid,
    /// Dropped after the slot has changed, which wakes the waiters.
    _wake: watch::Sender<()>,
    remove: bool,
}

impl Pending {
    fn new(roots: &Arc<Roots>, id: Uuid, wake: watch::Sender<()>) -> Self {
        Self {
            roots: roots.clone(),
            id,
            _wake: wake,
            remove: true,
        }
    }

    /// Makes the slot Live, with the first seat taken in the same step.
    fn live(mut self, root: Arc<LiveRoot>) -> Seat {
        self.remove = false;
        let mut slots = self.roots.lock();
        let seat = Seat::take(&root);
        slots.insert(self.id, Slot::Live(root));
        seat
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.remove {
            self.roots.lock().remove(&self.id);
        }
    }
}

/// Resolves once the state `done` belongs to has ended (its sender dropped).
async fn wait(mut done: watch::Receiver<()>) {
    let _ = done.changed().await;
}

/// Keeps a root live while it is wanted, then stops it. Owns the view that keeps the loop alive:
/// no seat held and nothing executing is when it drops it.
async fn watch_root(
    roots: Arc<Roots>,
    root: Arc<LiveRoot>,
    mut view: SessionView,
    mut handle: JoinHandle<Result<(), AgentError>>,
) {
    let mut clients = root.clients.subscribe();
    let closing = loop {
        tokio::select! {
            result = &mut handle => return ended(&roots, &root, result),
            () = until(&mut clients, |clients| *clients == 0) => {}
        }
        tokio::select! {
            result = &mut handle => return ended(&roots, &root, result),
            () = until(&mut clients, |clients| *clients > 0) => continue,
            idle = view.wait_for(|session| !is_executing(session)) => {
                if !idle {
                    // The Live Session is gone: the loop is finishing.
                    return ended(&roots, &root, (&mut handle).await);
                }
            }
        }
        if let Some(closing) = roots.begin_close(&root, || !is_executing(&view.observe())) {
            break closing;
        }
    };
    drop(view);
    ended_quietly(&mut handle).await;
    drop(closing);
}

/// Resolves once the seat count satisfies `pred`. The borrow `wait_for` returns is dropped here,
/// so a Client taking or giving up a seat is never held up by it.
async fn until(clients: &mut watch::Receiver<usize>, pred: impl FnMut(&usize) -> bool) {
    let _ = clients.wait_for(pred).await;
}

/// A loop that ended without being stopped: the root is gone.
fn ended(
    roots: &Roots,
    root: &Arc<LiveRoot>,
    result: Result<Result<(), AgentError>, tokio::task::JoinError>,
) {
    roots.forget(root);
    report(result);
}

async fn ended_quietly(handle: &mut JoinHandle<Result<(), AgentError>>) {
    report(handle.await);
}

fn report(result: Result<Result<(), AgentError>, tokio::task::JoinError>) {
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::error!(%error, "a root's agent loop failed"),
        Err(error) => tracing::error!(%error, "a root's agent task did not finish"),
    }
}

/// A task that did not finish: a panic is raised again here, a cancellation is an error.
fn joined<T>(result: Result<T, tokio::task::JoinError>) -> Result<T, OpenError> {
    result.map_err(|error| {
        if error.is_panic() {
            std::panic::resume_unwind(error.into_panic());
        }
        OpenError::Io(error.to_string())
    })
}

/// Whether `session` has work in progress that should not be cut off: a provider call, a running
/// tool, a User Turn being prepared or submitted, a response whose tools have all settled and
/// await the continuation, or a running child. A call parked on an approval or a question is not
/// executing: nothing proceeds until a Client answers, so it does not hold a root live. A Ready
/// User Turn is not counted either, since a provider call that failed before its first event
/// leaves one with nothing to retry it; the loop starts a Ready turn in the step that readies it.
fn is_executing(session: &Session) -> bool {
    let asked: HashSet<ItemId> = session
        .asked_questions()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    session.turns().iter().any(|turn| match &**turn {
        Turn::User(user) => matches!(
            user.status(),
            UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Submitting
        ),
        Turn::Assistant(assistant) => assistant_executing(assistant, &asked),
        Turn::DelegatedResult(_) | Turn::Summary(_) => false,
    }) || session.live().children().iter().any(|(_, child)| {
        child.delegation().is_some_and(|run| !run.is_settled())
            && (child.turns().is_empty() || is_executing(child))
    })
}

fn assistant_executing(turn: &AssistantTurn, asked: &HashSet<ItemId>) -> bool {
    match turn.status() {
        TurnStatus::Streaming => true,
        TurnStatus::AwaitingToolResponse => {
            let mut open = turn
                .items()
                .iter()
                .filter_map(|item| match &**item {
                    Item::Tool(tool) if tool.status().is_open() => Some(tool),
                    Item::Tool(_) | Item::Response(_) | Item::Reasoning(_) => None,
                })
                .peekable();
            // No open call: every result is in and the continuation is next.
            open.peek().is_none()
                || open.any(|tool| {
                    tool.status() != ToolItemStatus::AwaitingApproval && !asked.contains(&tool.id())
                })
        }
        TurnStatus::Finalized | TurnStatus::Interrupted => false,
    }
}

#[cfg(test)]
mod tests;
