//! The Session Registry: the daemon's live root Sessions, shared by every Client.
//!
//! `open` joins a live root by id or starts one, and hands back an `Attached`. A root stays live
//! while a Client is attached or work is executing. The root's loop decides when neither holds it,
//! because only the loop sees all of its own state, and then asks the registry to confirm under
//! the registry's lock that no Client has joined.
//!
//! A root goes Starting or Live, then Closing, then gone. Each change of state is made under one
//! lock that is never held across an await, and a slot that is Starting or Closing carries a
//! channel its sender drops when the change is done. An `open` that meets one waits on it and
//! starts over, so it never races a loop that still holds the Session Log's lock.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::host::{self, Host, LoadedReload};
use miso_agent::Command;
use miso_agent::RootClose;
use miso_agent::RootReload;
use miso_client::{Catalogs, OpenStart, SandboxStatus, SessionEntry};
use miso_core::config::{ModelId, ProviderId, TrustStanding, home_of};
use miso_core::project::{
    ClientEnv, Project, ProjectContext, ProjectError, SessionOrigin, UserPaths,
};
use miso_core::protocol::AgentError;
use miso_core::shell_permissions::ShellRules;
use miso_core::types::CallSettings;
use miso_core::workspace_scope::ReadRoot;
use miso_session::FeedHandle;
use miso_session::{LiveSessionError, StartupSessionMode};
use miso_session::{SessionStore, SessionStoreError};
use miso_session::{Startup, StartupError, resolve_startup};
use miso_tools::ShellSandbox;

mod wake;
use wake::Markers;
pub(crate) use wake::wake_cut_off;

/// Why a root could not be opened, or Sessions could not be listed. The server maps each to its
/// wire error.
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
        miso_session::map_live_session_error(LiveSessionError::Store(error)).into()
    }
}

impl From<StartupError> for OpenError {
    fn from(error: StartupError) -> Self {
        match error {
            StartupError::Project(error) => error.into(),
            StartupError::Session(error) => miso_session::map_live_session_error(error).into(),
        }
    }
}

/// The registry of live roots. Clones share it.
#[derive(Clone)]
pub(crate) struct SessionRegistry(Arc<Inner>);

/// Whom a registry serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Serving {
    Daemon,
    /// One `miso -p` run, which stops all work as it ends.
    OneRun,
}

struct Inner {
    serving: Serving,
    host: Arc<Host>,
    /// The directory the Session Store lives under.
    store_root: PathBuf,
    user: UserPaths,
    roots: Arc<Roots>,
    /// None for one `miso -p` run, whose work no Daemon takes up.
    markers: Option<Markers>,
}

impl SessionRegistry {
    pub(crate) fn new(serving: Serving, host: Host, store_root: PathBuf, user: UserPaths) -> Self {
        let markers = match serving {
            Serving::Daemon => Some(Markers::beside(&store_root)),
            Serving::OneRun => None,
        };
        Self(Arc::new(Inner {
            serving,
            markers,
            host: Arc::new(host),
            store_root,
            user,
            roots: Arc::default(),
        }))
    }

    /// Opens a root for a Client launched from `cwd` with `env`: joins the live root `start`
    /// names, or starts it. `New` always starts a fresh root. A root already live keeps the
    /// Project Context it started with; the Client's `cwd` and `env` start a root, and only its
    /// `env` is kept, for `/clear`.
    pub(crate) async fn open(
        &self,
        start: OpenStart,
        cwd: PathBuf,
        env: ClientEnv,
    ) -> Result<Attached, OpenError> {
        let seat = self.seat(start, &cwd, &env, None).await?;
        Ok(Attached {
            seat,
            registry: self.clone(),
            env,
        })
    }

    // review-decision: live_roots is only read by the registry's tests (directly and through `Fixture::roots`), which is why it is `cfg(test)` — a root is live exactly while a Client holds it or work executes, so the tests observe roots starting and stopping through the one query the registry itself uses to decide a root is done.
    /// The ids of the roots the registry holds now, whatever their state.
    #[cfg(test)]
    pub(crate) fn live_roots(&self) -> Vec<Uuid> {
        self.0.roots.lock().keys().copied().collect()
    }

    #[cfg(test)]
    pub(crate) fn config_state_for_test(&self) -> Arc<miso_core::config::ConfigState> {
        self.0.host.config_state()
    }

    #[cfg(test)]
    pub(crate) fn config_owner_for_test(&self) -> &miso_agent::ConfigOwner {
        self.0.host.config_owner()
    }

    /// How long `files` and `git` let a `git` call run: the Saved Default as of now.
    fn git_timeout(&self) -> Duration {
        let saved = self.0.host.config_state();
        Duration::from_millis(saved.saved.file_reference_git_timeout_ms.get())
    }

    /// Re-reads config, Modes, instruction files, skills, agent definitions and per-root
    /// resources, then swaps them into every live root for future turns and tool calls.
    pub(crate) async fn reload(&self) -> Result<(), String> {
        let reload = self.0.host.load_reload().await?;
        self.apply_reload(reload).await
    }

    /// Prepares every live root against the reloaded config, publishes it and sends each root
    /// what it swaps in. A root that cannot be prepared changes nothing.
    pub(super) async fn apply_reload(&self, reload: LoadedReload) -> Result<(), String> {
        let saved = reload.loaded.saved.clone();
        let providers = reload.loaded.config.providers.clone();
        let config_path = self.0.host.config_state().path.to_path_buf();
        let auth_path = self.0.host.auth_path().to_path_buf();
        let roots: Vec<Arc<LiveRoot>> = self
            .0
            .roots
            .lock()
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(root) => Some(root.clone()),
                Slot::Starting(_) | Slot::Closing(_) => None,
            })
            .collect();
        let mut prepared = Vec::with_capacity(roots.len());
        for root in roots {
            let old = root.running().context;
            let saved = saved.clone();
            let config_path = config_path.clone();
            let auth_path = auth_path.clone();
            let providers = providers.clone();
            let built = tokio::task::spawn_blocking(move || {
                prepare_root_reload(&old, &saved, &config_path, &auth_path, &providers)
            })
            .await
            .map_err(|error| error.to_string())??;
            prepared.push((root, built));
        }
        let (config, changed_providers) = self.0.host.commit_reload(reload);
        for (root, built) in prepared {
            let PreparedRoot {
                context,
                tool_limits,
                shell_rules,
                read_roots,
                sandbox,
                max_children,
            } = built;
            let reload = RootReload {
                config: config.clone(),
                prompt_modes: self.0.host.prompt_modes(),
                context: context.clone(),
                tool_limits,
                shell_rules,
                config_mcp_rules: self.0.host.config_mcp_rules().clone(),
                read_roots,
                sandbox: sandbox.clone(),
                max_children,
                changed_providers: changed_providers.clone(),
            };
            *root
                .running
                .write()
                .unwrap_or_else(|poison| poison.into_inner()) = Running { context, sandbox };
            let _ = root.commands.send(Command::Reload(Box::new(reload)));
        }
        Ok(())
    }

    /// Stops the work of every root and resolves once each has closed. True when every root got its
    /// last changes to the disk as it closed. One still starting is stopped as soon as it is live.
    pub(crate) async fn stop_roots(&self) -> bool {
        while let Some(changing) = self.0.roots.stop_live() {
            wait(changing).await;
        }
        self.0.roots.every_saved()
    }

    /// How many live root Sessions have work that loading them would continue: a turn or a
    /// message that is executing, its own or a Subagent's, as `Session::has_work_to_wake` reads
    /// it. A root that only waits for an approval or an answer has none. The feeds are taken under
    /// the lock and read after it, so no root's loop is held up by the count.
    pub(crate) fn unfinished_sessions(&self) -> usize {
        let feeds: Vec<FeedHandle> = self
            .0
            .roots
            .lock()
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(root) => Some(root.feed.clone()),
                Slot::Starting(_) | Slot::Closing(_) => None,
            })
            .collect();
        feeds.iter().filter(|feed| feed.has_work_to_wake()).count()
    }

    /// The seat for a root, found or started on a task of its own: a Client that stops waiting
    /// cannot leave a root half started. A root nobody then holds is stopped like any other.
    async fn seat(
        &self,
        start: OpenStart,
        cwd: &Path,
        env: &ClientEnv,
        selected: Option<ModelId>,
    ) -> Result<Seat, OpenError> {
        let (registry, cwd, env) = (self.clone(), cwd.to_path_buf(), env.clone());
        let (opening, _waiting) = watch::channel(());
        joined(
            tokio::spawn(
                async move { registry.open_root(start, cwd, env, opening, selected).await },
            )
            .await,
        )?
    }

    async fn open_root(
        &self,
        start: OpenStart,
        cwd: PathBuf,
        env: ClientEnv,
        opening: watch::Sender<()>,
        selected: Option<ModelId>,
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
            return self
                .start_root(pending, mode, &cwd, env, opening, selected)
                .await;
        }
    }

    /// The stored root Sessions launched from `cwd`, or from anywhere without one, newest first.
    /// The directory is resolved as `open` resolves its own. Git and the scan run off the
    /// executor, so a slow one holds up nothing else.
    pub(crate) async fn list(&self, cwd: Option<PathBuf>) -> Result<Vec<SessionEntry>, OpenError> {
        let store_root = self.0.store_root.clone();
        let listed = joined(
            tokio::task::spawn_blocking(move || match cwd {
                Some(cwd) => Ok(store_for(store_root, &cwd)?.list()?),
                None => Ok::<_, OpenError>(SessionStore::list_all(&store_root)?),
            })
            .await,
        )??;
        Ok(listed
            .into_iter()
            .filter_map(SessionEntry::from_listed)
            .collect())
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
                let store = store_for(store_root, &cwd)?;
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
        opening: watch::Sender<()>,
        selected: Option<ModelId>,
    ) -> Result<Seat, OpenError> {
        let host = &self.0.host;
        let (store_root, user, cwd) = (
            self.0.store_root.clone(),
            self.0.user.clone(),
            cwd.to_path_buf(),
        );
        let defaults = host.config_state();
        let limits = defaults.saved.tool_limits.clone();
        let providers = (*host.providers().table()).clone();
        let startup = joined(
            tokio::task::spawn_blocking(move || -> Result<Startup, OpenError> {
                let launch = cwd.canonicalize()?;
                Ok(resolve_startup(
                    store_root, &user, env, &limits, &providers, &launch, mode,
                )?)
            })
            .await,
        )??;
        // Before the open, which writes to the log: the run's end would stop that work for good.
        if self.0.serving == Serving::OneRun
            && let Some(id) = startup.continuing()
        {
            return Err(OpenError::Io(miso_client::busy_session(id)));
        }
        // A disconnected Client can abandon a new CLI before it owns any
        // conversation. Once startup succeeds, finish registration as usual.
        // A model switch must fail before moving the Client if credentials are
        // missing. A normal open still offers the transcript and a setup hint.
        if let Some(model) = &selected
            && host.providers().table().acp(&model.provider()).is_none()
        {
            host.providers()
                .get(&model.provider())
                .await
                .map_err(|e| OpenError::Io(e.to_string()))?;
        }
        let default = selected.unwrap_or_else(|| defaults.effective_model());
        let external = match startup.runtime() {
            Some(runtime) => matches!(runtime, miso_core::types::SessionRuntime::Acp { .. }),
            None => host.providers().table().acp(&default.provider()).is_some(),
        };
        let (model, driver) = tokio::select! {
            result = host.providers().runtime(&startup, default) => result.map_err(OpenError::Io)?,
            () = opening.closed(), if external => return Err(OpenError::Io("ACP open abandoned".into())),
        };
        let settings = CallSettings {
            model,
            reasoning_effort: defaults.effective_reasoning_effort(),
        };
        let blocking_host = host.clone();
        let mut root = joined(
            tokio::task::spawn_blocking(move || {
                blocking_host.start_root(startup, settings, driver)
            })
            .await,
        )??;

        let id = root.live_session.session().id();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let live = Arc::new(LiveRoot {
            id,
            commands,
            feed: root.live_session.feed_handle(),
            running: RwLock::new(Running {
                context: root.context.clone(),
                sandbox: root.shell_sandbox.clone(),
            }),
            clients: watch::Sender::new(0),
            closing: Mutex::default(),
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
        // Before the loop is spawned, so work that starts always has its marker.
        if let Some(markers) = &self.0.markers {
            markers.write(id, root.context.origin.clone()).await;
        }
        // Live, with the opener's seat counted, before the loop makes its first check.
        let seat = pending.live(live.clone());
        let roots = self.0.roots.clone();
        let handshake = {
            let (roots, live) = (roots.clone(), live.clone());
            Box::new(move || roots.begin_close(&live, 0))
        };
        root.close = Some(
            RootClose::new(live.clients.subscribe(), handshake).with_record(Box::new({
                let roots = roots.clone();
                move |saved| roots.record_saved(saved)
            })),
        );
        let handle = root.spawn(command_rx);
        tokio::spawn(watch_root(roots, self.0.markers.clone(), live, handle));
        Ok(seat)
    }
}

/// The Session Store of the Project and Launch Directory `cwd` resolves to.
fn store_for(store_root: PathBuf, cwd: &Path) -> Result<SessionStore, OpenError> {
    let origin = SessionOrigin::from_launch(cwd)?;
    let project = Project::from_origin(&origin)?;
    Ok(SessionStore::from_config_root(store_root, project, origin))
}

/// A Client's hold on one live root, taken by opening it. The root stays live while any is held.
/// Dropping it, or moving to a new Session, gives the hold up.
pub(crate) struct Attached {
    seat: Seat,
    registry: SessionRegistry,
    env: ClientEnv,
}

impl Attached {
    pub(crate) fn session_id(&self) -> Uuid {
        self.seat.0.id
    }

    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the root runs in.
    pub(crate) fn context(&self) -> Arc<ProjectContext> {
        self.seat.0.running().context
    }

    /// How long `files` and `git` let a `git` call run in this root, or `None` when Miso may not
    /// run `git` there: a root that is untrusted while a Sandbox is active.
    pub(crate) fn git_timeout(&self) -> Option<Duration> {
        self.seat
            .0
            .running()
            .sandbox
            .git_allowed()
            .then(|| self.registry.git_timeout())
    }

    /// The catalogs of the root's own context and Sandbox, not of the Client that opened it.
    pub(crate) fn catalogs(&self) -> Catalogs {
        let Running { context, sandbox } = self.seat.0.running();
        self.registry.0.host.catalogs(&context, &sandbox)
    }

    /// What the Client is told about the root's Sandbox, as in `catalogs`.
    pub(crate) fn sandbox_status(&self) -> SandboxStatus {
        host::sandbox_status(&self.seat.0.running().sandbox)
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

    /// `/clear`: this Client moves to a fresh root and leaves the old one. Any other Client stays
    /// on the old root and its work goes on; if this Client held its only seat, the old root is
    /// closed like any root and sent `Clear`, so its work stops. The fresh root starts in the
    /// Session's origin. If it cannot be opened this Client stays, and the old root is untouched.
    pub(crate) async fn start_new(&mut self) -> Result<(), OpenError> {
        let fresh = self.fresh().await?;
        self.move_to(fresh);
        Ok(())
    }

    pub(crate) fn is_acp(&self, provider: &ProviderId) -> bool {
        let table = self.registry.0.host.providers().table();
        table.acp(provider).is_some()
    }

    pub(crate) async fn fresh_model(&self, model: Option<ModelId>) -> Result<Self, OpenError> {
        let cwd = self.context().origin.launch_directory().to_path_buf();
        let seat = self
            .registry
            .seat(OpenStart::New, &cwd, &self.env, model)
            .await?;
        Ok(Self {
            seat,
            registry: self.registry.clone(),
            env: self.env.clone(),
        })
    }

    pub(crate) fn fresh(&self) -> impl Future<Output = Result<Self, OpenError>> + '_ {
        self.fresh_model(None)
    }

    pub(crate) fn move_to(&mut self, fresh: Self) {
        let old = std::mem::replace(&mut self.seat, fresh.seat);
        // Closing is decided under the lock with this Client's seat the only one held, so a
        // Client that joined meanwhile keeps the root running.
        if self.registry.0.roots.begin_close(&old.0, 1) {
            let _ = old.0.commands.send(Command::Clear);
        }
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
    running: RwLock<Running>,
    /// How many seats are held; changed only through `Seat`.
    clients: watch::Sender<usize>,
    /// The hold on this root's Closing slot, kept here until its loop has ended. Set, under the
    /// roots lock, by the loop's close handshake.
    closing: Mutex<Option<Pending>>,
}

impl LiveRoot {
    fn running(&self) -> Running {
        self.running
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

/// What the root runs under, swapped together by `/reload`.
#[derive(Clone)]
struct Running {
    context: Arc<ProjectContext>,
    sandbox: Arc<ShellSandbox>,
}

struct PreparedRoot {
    context: Arc<ProjectContext>,
    tool_limits: miso_core::config::ToolLimits,
    shell_rules: ShellRules,
    read_roots: Vec<ReadRoot>,
    sandbox: Arc<ShellSandbox>,
    max_children: usize,
}

fn prepare_root_reload(
    old: &ProjectContext,
    saved: &miso_core::config::SavedDefaults,
    config_path: &Path,
    auth_path: &Path,
    providers: &miso_core::config::ProviderTable,
) -> Result<PreparedRoot, String> {
    let user = UserPaths {
        config_path: config_path.to_path_buf(),
        home: home_of(&old.env),
    };
    let context = Arc::new(
        ProjectContext::resolve(
            old.origin.clone(),
            old.env.clone(),
            &user,
            &saved.tool_limits,
            providers,
            old.origin.launch_directory(),
        )
        .map_err(|error| error.to_string())?,
    );
    let workspace_root = context.origin.workspace_root();
    let root_path = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let trust = TrustStanding::of(
        &root_path,
        home_of(&context.env).as_deref(),
        &saved.projects,
    )
    .effective();
    let sandbox = Arc::new(
        miso_tools::shell_sandbox(
            saved.sandbox_mode,
            workspace_root,
            &context.env,
            auth_path,
            &miso_core::fs_private::runtime_dir(),
            trust,
        )
        .map_err(|error| error.to_string())?,
    );
    let read_roots = ReadRoot::resolve_all(&saved.read_roots, &context.env);
    Ok(PreparedRoot {
        context,
        tool_limits: saved.tool_limits.clone(),
        shell_rules: ShellRules::lenient(saved.shell_rules.clone()),
        read_roots,
        sandbox,
        max_children: saved.max_concurrent_agents.get(),
    })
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
struct Roots {
    slots: Mutex<HashMap<Uuid, Slot>>,
    /// Whether some root's loop closed without its last changes reaching the disk; kept once set,
    /// for `stop_roots` to answer with.
    unsaved: AtomicBool,
}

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
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records whether a root's last changes reached the disk as its loop closed. Called by the
    /// loop itself, before the root's slot is released.
    fn record_saved(&self, saved: bool) {
        if !saved {
            self.unsaved.store(true, Ordering::SeqCst);
        }
    }

    /// Whether every root that closed in this registry saved its last changes.
    fn every_saved(&self) -> bool {
        !self.unsaved.load(Ordering::SeqCst)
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

    /// Moves `root` to Closing if it is still the live root and exactly `seats` seats are held,
    /// both decided under the lock; the slot's hold stays in the root until its loop has ended.
    fn begin_close(self: &Arc<Self>, root: &Arc<LiveRoot>, seats: usize) -> bool {
        let mut slots = self.lock();
        let ours = matches!(slots.get(&root.id), Some(Slot::Live(live)) if Arc::ptr_eq(live, root));
        if !ours || *root.clients.borrow() != seats {
            return false;
        }
        self.mark_closing(&mut slots, root);
        true
    }

    /// Moves every live root to Closing, whoever holds it, and tells its loop to stop. Returns a
    /// Starting or Closing root to wait on before looking again, or `None` once no root is left.
    fn stop_live(self: &Arc<Self>) -> Option<watch::Receiver<()>> {
        let mut slots = self.lock();
        let live: Vec<_> = slots
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(root) => Some(root.clone()),
                Slot::Starting(_) | Slot::Closing(_) => None,
            })
            .collect();
        for root in live {
            self.mark_closing(&mut slots, &root);
            let _ = root.commands.send(Command::Shutdown);
        }
        slots.values().find_map(|slot| match slot {
            Slot::Starting(done) | Slot::Closing(done) => Some(done.clone()),
            Slot::Live(_) => None,
        })
    }

    fn mark_closing(self: &Arc<Self>, slots: &mut HashMap<Uuid, Slot>, root: &Arc<LiveRoot>) {
        let (wake, done) = watch::channel(());
        slots.insert(root.id, Slot::Closing(done));
        *root.closing.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Pending::new(self, root.id, wake));
    }

    /// Lets go of a root whose loop has ended: ends its Closing, if it was moved there, or drops
    /// it if the loop ended by itself.
    fn release(&self, root: &Arc<LiveRoot>) {
        let closing = {
            let mut slots = self.lock();
            let closing = root
                .closing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let ours =
                matches!(slots.get(&root.id), Some(Slot::Live(live)) if Arc::ptr_eq(live, root));
            if closing.is_none() && ours {
                slots.remove(&root.id);
            }
            closing
        };
        // Dropping the hold takes the lock again, to remove the slot and wake the waiters.
        drop(closing);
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

/// Holds a root until its loop has ended, then lets it go. The loop decides for itself when it
/// is done.
async fn watch_root(
    roots: Arc<Roots>,
    markers: Option<Markers>,
    root: Arc<LiveRoot>,
    handle: JoinHandle<Result<(), AgentError>>,
) {
    let ran_to_end = report(handle.await);
    // A loop that failed leaves its marker, as a crash does. Removed before the release, so an
    // open waiting for the slot cannot have its new marker deleted.
    if ran_to_end && let Some(markers) = markers {
        markers.remove(root.id).await;
    }
    roots.release(&root);
}

/// Logs how a root's loop ended; true when it ran to its end.
fn report(result: Result<Result<(), AgentError>, tokio::task::JoinError>) -> bool {
    match result {
        Ok(Ok(())) => return true,
        Ok(Err(error)) => tracing::error!(%error, "a root's agent loop failed"),
        Err(error) => tracing::error!(%error, "a root's agent task did not finish"),
    }
    false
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

#[cfg(test)]
mod count_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wake_tests;

#[cfg(test)]
mod stored_model_fallback_tests {
    use super::*;
    use crate::test_support::{Fixture, instant, snapshot};
    use miso_core::config::{EnvLock, SettingKey};
    use std::collections::BTreeMap;

    #[derive(Clone)]
    pub(super) struct LogWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub(super) fn capture_warnings() -> (
        LogWriter,
        tracing::subscriber::DefaultGuard,
        tracing::Dispatch,
    ) {
        let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        (logs, guard, second)
    }

    pub(super) fn output(logs: &LogWriter) -> String {
        String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
    }

    /// Seeds a stored root Session whose last saved Model ID names `gone/model`.
    async fn seed_stored_model(f: &Fixture) -> (Uuid, PathBuf) {
        let launch = f.launch();
        let origin = miso_core::project::SessionOrigin::from_launch(&launch).unwrap();
        let project = miso_core::project::Project::from_origin(&origin).unwrap();
        let store = miso_session::SessionStore::from_config_root(
            f.tmp.path().join("state"),
            project,
            origin,
        );
        let mut session = miso_core::types::Session::default();
        miso_core::types::apply_settings(
            &mut session,
            CallSettings::with_model("gone/model".parse().unwrap()),
        );
        miso_session::seed_log(&store, &session);
        (session.id(), launch)
    }

    #[tokio::test]
    async fn a_stored_model_whose_provider_is_gone_opens_on_the_default_model_with_a_warning() {
        let f = Fixture::new(instant("ok")).await;
        let (id, launch) = seed_stored_model(&f).await;
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);

        let (logs, _guard, _second) = capture_warnings();
        let attached = f
            .registry
            .open(OpenStart::Resume { id }, launch, env)
            .await
            .unwrap();
        let session = snapshot(&attached).await;
        let logs = output(&logs);

        assert_eq!(
            session.settings().model,
            "openai/gpt-6.2-sol".parse().unwrap()
        );
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains("gone/model"), "{logs}");
        assert!(logs.contains("openai/gpt-6.2-sol"), "{logs}");
        drop(attached);
        f.settle().await;
    }

    #[tokio::test]
    async fn the_default_for_a_gone_stored_provider_respects_the_environment_lock() {
        let locks = BTreeMap::from([(
            SettingKey::Model,
            EnvLock {
                var: "MISO_MODEL",
                value: "openai/gpt-5".into(),
            },
        )]);
        let f = Fixture::with_env_locks(instant("ok"), locks).await;
        let (id, launch) = seed_stored_model(&f).await;
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);

        let attached = f
            .registry
            .open(OpenStart::Resume { id }, launch, env)
            .await
            .unwrap();
        let session = snapshot(&attached).await;

        assert_eq!(session.settings().model, "openai/gpt-5".parse().unwrap());
        drop(attached);
        f.settle().await;
    }
}
