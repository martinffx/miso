//! The open threads of one editor connection, and how each is opened on a Daemon connection of its
//! own. The task that runs a thread is `Owner`, in the parent module.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;

use agent_client_protocol::v1::schema::{
    ClientCapabilities, ListSessionsRequest, ListSessionsResponse, LoadSessionRequest,
    LoadSessionResponse, McpServer, NewSessionRequest, NewSessionResponse, PromptRequest,
    PromptResponse, ResumeSessionRequest, ResumeSessionResponse, SessionConfigOption, SessionId,
    SessionInfo, SetSessionConfigOptionRequest, SetSessionConfigOptionResponse,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode, JsonRpcResponse};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::convert::{self, Models, Offer, Toggles};
use super::error::invalid_params;
use super::sent::Sent;
use super::thread::{
    Children, Editor, Forms, Link, Owner, Reach, STOPPED_HINT, Settled, Stopped, Subagents, Thread,
    Workspace, settle,
};
use miso_client::Replicas;
use miso_client::{ConnectError, Seated};
use miso_client::{Launcher, Standing, Target};
use miso_client::{MAX_TITLE_CHARS, OpenParams, OpenStart, SessionEntry};
use miso_core::config::home_of;
use miso_core::project::ClientEnv;

/// The open threads of one editor connection, by the id of the Session each follows: two spellings
/// of one id are one thread. The thread keeps the id the editor wrote.
#[derive(Clone)]
pub(super) struct Threads {
    target: Arc<Target>,
    open: Arc<Mutex<HashMap<Uuid, Thread>>>,
    /// What the editor said it shows, when it initialized.
    support: Arc<OnceLock<Support>>,
    /// The environment every Session is opened with, captured once.
    env: Arc<ClientEnv>,
    /// The profiles and models the editor can pick from.
    models: Models,
    /// What the threads last heard of the Daemon: that it is stopping.
    stopped: Stopped,
}

/// What the editor shows: forms, on/off options and child threads.
#[derive(Clone, Copy, Default)]
struct Support {
    forms: Forms,
    toggles: Toggles,
    subagents: Subagents,
}

impl Threads {
    pub(super) fn new(target: Target) -> Self {
        Self {
            target: Arc::new(target),
            open: Arc::default(),
            support: Arc::default(),
            env: Arc::new(ClientEnv::capture()),
            models: Models::default(),
            stopped: Stopped::default(),
        }
    }

    /// These threads, opening Sessions with `env` instead of this process's.
    #[cfg(test)]
    pub(super) fn with_env(self, env: ClientEnv) -> Self {
        Self {
            env: Arc::new(env),
            ..self
        }
    }

    /// The profiles and models offered are `models`, not the built-in table's.
    pub(super) fn with_models(mut self, models: Models) -> Self {
        self.models = models;
        self
    }

    /// The editor initialized: what it shows is read once, here.
    pub(super) fn initialized(&self, capabilities: &ClientCapabilities) {
        let _ = self.support.set(Support {
            forms: Forms::from(capabilities),
            toggles: Toggles::from(capabilities),
            subagents: Subagents::from(capabilities),
        });
    }

    /// The thread with ACP session id `id`.
    pub(super) fn get(&self, id: &SessionId) -> Option<Thread> {
        let key = Uuid::parse_str(&id.0).ok()?;
        self.open().get(&key).cloned()
    }

    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Thread>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `session/prompt`: sends the text to the thread's root. The thread answers `responder`
    /// when the prompt has ended.
    pub(super) fn prompt(
        &self,
        request: PromptRequest,
        responder: Responder<PromptResponse>,
    ) -> Result<(), Error> {
        let Some(thread) = self.get(&request.session_id) else {
            let message = format!("unknown session {}", request.session_id);
            return responder.respond_with_error(invalid_params(message));
        };
        thread.prompt(&request.prompt, responder)
    }

    /// `session/set_config_option`: sends the change to the thread's root. The thread answers
    /// `responder` when the Daemon has.
    pub(super) fn set_config_option(
        &self,
        request: SetSessionConfigOptionRequest,
        responder: Responder<SetSessionConfigOptionResponse>,
    ) -> Result<(), Error> {
        let Some(thread) = self.get(&request.session_id) else {
            let message = format!("unknown session {}", request.session_id);
            return responder.respond_with_error(invalid_params(message));
        };
        thread.set_option(&request.config_id, &request.value, responder)
    }

    /// `session/cancel`: stops what the thread's root is running. A thread that is unknown, has
    /// ended or has nothing running is only logged: a notification has no answer.
    pub(super) fn cancel(&self, id: &SessionId) {
        match self.get(id) {
            Some(thread) => thread.cancel(),
            None => tracing::info!(session = %id, "cancel for an unknown session"),
        }
    }

    /// `session/new`: opens a new Session on a connection of its own, answers with its id, then
    /// starts the thread, so the editor has the id before the first update.
    pub(super) async fn new_session(
        self,
        request: NewSessionRequest,
        responder: Responder<NewSessionResponse>,
        cx: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        let NewSessionRequest {
            cwd, mcp_servers, ..
        } = request;
        ignoring(&mcp_servers);
        let answer =
            |id: &SessionId, options| NewSessionResponse::new(id.clone()).config_options(options);
        self.open_thread(Opening::New, cwd, responder, answer, cx)
            .await
    }

    /// `session/load`: opens the stored Session, sends the editor all of it, then answers and
    /// starts the thread. The replay is sent by the task that answers, so it comes first.
    pub(super) async fn load_session(
        self,
        request: LoadSessionRequest,
        responder: Responder<LoadSessionResponse>,
        cx: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        let LoadSessionRequest {
            session_id,
            cwd,
            mcp_servers,
            ..
        } = request;
        ignoring(&mcp_servers);
        let opening = Opening::stored(session_id, History::Replay);
        match opening {
            Ok(opening) => {
                let answer =
                    |_: &SessionId, options| LoadSessionResponse::new().config_options(options);
                self.open_thread(opening, cwd, responder, answer, cx).await
            }
            Err(error) => responder.respond_with_error(error),
        }
    }

    /// `session/resume`: opens the stored Session and answers with no history; what the editor
    /// is sent from then on is what changes.
    pub(super) async fn resume_session(
        self,
        request: ResumeSessionRequest,
        responder: Responder<ResumeSessionResponse>,
        cx: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        let ResumeSessionRequest {
            session_id,
            cwd,
            mcp_servers,
            ..
        } = request;
        ignoring(&mcp_servers);
        let opening = Opening::stored(session_id, History::Skip);
        match opening {
            Ok(opening) => {
                let answer =
                    |_: &SessionId, options| ResumeSessionResponse::new().config_options(options);
                self.open_thread(opening, cwd, responder, answer, cx).await
            }
            Err(error) => responder.respond_with_error(error),
        }
    }

    /// `session/list`: the stored root Sessions of `cwd`, or of every Project, in the Daemon's
    /// order. The question opens no Session.
    ///
    /// Once a thread of this editor connection has heard the Daemon say it is stopping, a list
    /// asks a Daemon that is already running and starts none: an editor refreshing its list is
    /// not the user asking for a Daemon. With none running, the answer says the Daemon stopped.
    pub(super) async fn list_sessions(
        self,
        request: ListSessionsRequest,
        responder: Responder<ListSessionsResponse>,
    ) -> Result<(), Error> {
        let cwd = request.cwd;
        // Read once: the launcher the target carries and the error a refusal becomes name the
        // same state.
        let stopped = self.stopped.held();
        let target = self.listing_target(stopped);
        let listed = off_thread(move || {
            let cwd = cwd.as_deref().map(folder).transpose()?;
            miso_client::Client::list_sessions(&target, cwd).map_err(|error| match error {
                // Only the launcher `listing_target` gave can fail here, and it refuses.
                ConnectError::Launch(_) if stopped => {
                    Error::new(ErrorCode::INTERNAL_ERROR, STOPPED_HINT)
                }
                other => refused(&other),
            })
        })
        .await
        .and_then(|listed| listed);
        match listed {
            Ok(entries) => responder.respond(ListSessionsResponse::new(
                entries.into_iter().map(info).collect(),
            )),
            Err(error) => responder.respond_with_error(error),
        }
    }

    /// Where a list connects: to the Daemon at the target, and once a thread heard it say it is
    /// stopping, with a launcher that refuses to start one.
    fn listing_target(&self, stopped: bool) -> Target {
        let target = &self.target;
        let launcher: Arc<dyn Launcher + Send + Sync> = if stopped {
            Arc::new(NoLaunch)
        } else {
            target.launcher.clone()
        };
        Target {
            socket: target.socket.clone(),
            launcher,
            patience: target.patience,
            version: target.version.clone(),
        }
    }

    /// Opens the thread `opening` names, registers it, answers with `answer` and starts it. A
    /// thread already open on the same id is ended: it is replaced, so no connection is left
    /// behind and its prompts are answered. Nothing the Daemon runs is stopped by that.
    async fn open_thread<R: JsonRpcResponse>(
        self,
        opening: Opening,
        cwd: PathBuf,
        responder: Responder<R>,
        answer: impl FnOnce(&SessionId, Vec<SessionConfigOption>) -> R + Send + 'static,
        cx: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        let target = self.target.clone();
        let support = self.support.get().copied().unwrap_or_default();
        // An editor that shows forms may be asked about the folder first, on a new Session.
        let asking = support.forms == Forms::Supported;
        let first = if asking {
            OpenStart::New
        } else {
            opening.start()
        };
        let env = self.env.clone();
        let seated = off_thread(move || open(target, first, cwd, &env))
            .await
            .and_then(|seated| seated);
        let home = home_of(&self.env);
        let settled = match seated {
            Ok(seated) if asking => {
                settle(
                    &cx,
                    responder.id(),
                    &opening.start(),
                    home.as_deref(),
                    seated,
                )
                .await
            }
            Ok((seated, reach)) => Ok(Settled {
                seated,
                reach,
                said: None,
            }),
            Err(error) => Err(error),
        };
        let mut owner = match settled.and_then(|settled| {
            seat(
                cx,
                settled,
                &opening,
                support,
                self.models.clone(),
                self.stopped.clone(),
            )
        }) {
            Ok((thread, owner)) => {
                // A Daemon answered, so it is no longer known to be stopped.
                self.stopped.ended();
                let replaced = self.open().insert(owner.session(), thread);
                if let Some(replaced) = replaced {
                    replaced.replaced();
                }
                owner
            }
            Err(error) => return responder.respond_with_error(error),
        };
        // What the answer says of the options counts as sent, so it comes before the replay.
        let options = owner.options();
        // A replay is answered by the owner, once every Subagent has been sent, with the options
        // as they are then.
        if opening.replays() {
            let id = owner.id.clone();
            let answering = move |replayed| match replayed {
                Ok(options) => responder.respond(answer(&id, options)),
                Err(error) => responder.respond_with_error(error),
            };
            return owner.start(Some(Box::new(answering)));
        }
        responder.respond(answer(&owner.id, options))?;
        owner.start(None)
    }
}

/// Starts nothing: a list asks a Daemon that is running and never starts one.
struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(&self) -> io::Result<()> {
        Err(io::Error::other(STOPPED_HINT))
    }
}

/// What a thread is opened on.
enum Opening {
    New,
    /// A stored Session, by the id the editor wrote, which is the thread's id.
    Stored {
        asked: SessionId,
        id: Uuid,
        history: History,
    },
}

/// Whether the editor is sent a stored Session's content when it opens it.
#[derive(Clone, Copy)]
enum History {
    Replay,
    Skip,
}

impl Opening {
    /// A stored Session; its id must be a UUID.
    fn stored(asked: SessionId, history: History) -> Result<Self, Error> {
        let id = asked
            .to_string()
            .parse()
            .map_err(|_| invalid_params(format!("session id must be a UUID: {asked}")))?;
        Ok(Self::Stored { asked, id, history })
    }

    fn start(&self) -> OpenStart {
        match self {
            Self::New => OpenStart::New,
            Self::Stored { id, .. } => OpenStart::Resume { id: *id },
        }
    }

    fn replays(&self) -> bool {
        matches!(
            self,
            Self::Stored {
                history: History::Replay,
                ..
            }
        )
    }
}

/// Says what is not used of the editor's request.
fn ignoring(mcp_servers: &[McpServer]) {
    if !mcp_servers.is_empty() {
        tracing::warn!(
            count = mcp_servers.len(),
            "ignoring the editor's MCP servers"
        );
    }
}

/// The folder the editor named, canonical as `miso` launched there would resolve it. A path that
/// is not absolute, or that cannot be resolved, is the editor's error.
fn folder(cwd: &Path) -> Result<PathBuf, Error> {
    if !cwd.is_absolute() {
        return Err(invalid_params(format!(
            "cwd must be an absolute path: {}",
            cwd.display()
        )));
    }
    cwd.canonicalize()
        .map_err(|error| invalid_params(format!("cannot use cwd {}: {error}", cwd.display())))
}

/// A listed Session as ACP shows it, its title on one line.
fn info(entry: SessionEntry) -> SessionInfo {
    SessionInfo::new(entry.id.to_string(), entry.launch_directory)
        .title(
            entry
                .title
                .and_then(|title| convert::one_line(&title, MAX_TITLE_CHARS)),
        )
        .updated_at(entry.updated_at.to_rfc3339())
}

/// Opens the Session `start` names at `cwd` as a plain `miso` launched there would, with this
/// process's environment, and how to open it again.
fn open(
    target: Arc<Target>,
    start: OpenStart,
    cwd: PathBuf,
    env: &ClientEnv,
) -> Result<(Seated, Reach), Error> {
    let cwd = folder(&cwd)?;
    let open = OpenParams {
        start,
        cwd,
        env: env.utf8_vars(),
    };
    let seated =
        miso_client::Client::open_session(&target, &open).map_err(|error| refused(&error))?;
    Ok((seated, Reach { target, open }))
}

/// What the editor is told of a call to the Daemon that failed: a Session the Daemon does not
/// hold is a resource that was not found.
pub(super) fn refused(error: &ConnectError) -> Error {
    let code = match error {
        ConnectError::NotFound(_) => ErrorCode::RESOURCE_NOT_FOUND,
        _ => ErrorCode::INTERNAL_ERROR,
    };
    Error::new(code, describe(error))
}

/// What the editor is told of a connect that failed. Only the log says why a Daemon did not start;
/// `NotStarted` names it already.
fn describe(error: &ConnectError) -> String {
    match error {
        ConnectError::Launch(_) => format!(
            "{error}; the log is {}",
            miso_core::config::log_path().display()
        ),
        _ => error.to_string(),
    }
}

/// A thread on `seated`, and the owner that runs it once the editor has its id. What the editor
/// has been sent starts empty, except for a Session it resumed, which counts as sent.
fn seat(
    cx: ConnectionTo<Client>,
    settled: Settled,
    opening: &Opening,
    support: Support,
    models: Models,
    stopped: Stopped,
) -> Result<(Thread, Owner), Error> {
    let Settled {
        seated,
        reach,
        said,
    } = settled;
    let Seated {
        client,
        standing,
        daemon_version: _,
        opened,
        snapshot,
    } = seated;
    if let Standing::Other(version) = standing {
        tracing::warn!(%version, "the daemon is from another miso");
    }
    let replicas = Replicas::new(*snapshot);
    let root = opened.origin.workspace_root().to_path_buf();
    let workspace = Workspace {
        root: root.clone(),
        agents: opened.catalogs.agents.clone(),
    };
    let commands = convert::skill_commands(&opened.catalogs.skills);
    let (id, sent) = match opening {
        Opening::New => (
            SessionId::new(opened.session_id.to_string()),
            Sent::new(root.clone()),
        ),
        Opening::Stored { asked, history, .. } => (
            asked.clone(),
            match history {
                History::Replay => Sent::new(root.clone()),
                History::Skip => Sent::primed(root.clone(), replicas.root()),
            },
        ),
    };
    let Support {
        forms,
        toggles,
        subagents,
    } = support;
    let children = match opening {
        Opening::Stored {
            history: History::Skip,
            ..
        } => Children::primed(subagents, root.clone(), &replicas),
        _ => Children::new(subagents, root.clone()),
    };
    let toggles_notice = match toggles {
        Toggles::Unsupported => convert::toggles_notice(replicas.root()),
        Toggles::Supported => None,
    };
    let notice = match (toggles_notice, said) {
        (Some(first), Some(second)) => Some(format!("{first}\n\n{second}")),
        (first, second) => first.or(second),
    };
    let offer = Offer {
        modes: opened.catalogs.modes.clone(),
        default_model: opened.catalogs.model.clone(),
        toggles,
        models,
        providers: None,
    };
    let editor = Editor {
        commands,
        forms,
        children,
        notice,
    };
    Owner::new(
        id,
        cx,
        Link {
            client,
            reach,
            stopped,
        },
        replicas,
        sent.offering(offer),
        workspace,
        editor,
    )
}

/// Runs the blocking `work` on a thread of its own, not a runtime's.
pub(super) async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    let (done, result) = oneshot::channel();
    thread::Builder::new()
        .name("miso-acp-open".into())
        .spawn(move || {
            let _ = done.send(work());
        })
        .map_err(Error::into_internal_error)?;
    result
        .await
        .map_err(|_| Error::new(ErrorCode::INTERNAL_ERROR, "opening the session failed"))
}
