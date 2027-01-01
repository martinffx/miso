//! Following the Daemon again. After a gap in the root's feed (a lag, a close, an update that does
//! not fold) the thread asks for a Snapshot: `attach`, or `open` and then `attach` when the Daemon
//! closed the root. When the connection drops it tries to connect again for a while
//! (`miso_client::reopen`), holding what the editor asks meanwhile, and resumes the same Session.
//! Either way the Snapshot replaces the Replicas and is compared with what the editor was sent.
//!
//! A Cancel the lost connection never answered is sent again first. A reloaded root opens in the
//! configured Mode unless it has work to continue, so the thread also asks for the Mode it was
//! showing again, and holds the editor back until that is answered. A Session with no turns has no
//! log to resume: it is reopened as an empty one under its id, on the Model it had. A Daemon that
//! predates that refuses, and the thread ends and says to start a new thread.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread;

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{PromptResponse, StopReason};
use tokio::sync::mpsc;

use super::options::Read;
use super::{Input, Owner, Stop};
use miso_client::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, ServerResult, Snapshot,
};
use miso_client::{Client as Daemon, ConnectError, Patience, Receiving, Reopening, Seated};
use miso_client::{Gap, RootLoop, Target};
use miso_core::config::ModelId;
use miso_core::prompt::ModeCatalogEntry;
use miso_core::protocol::{Action, RequestId};
use miso_core::session_log::stored_model;
use miso_core::types::Session;

/// Why a thread ended.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("lost the connection to the daemon")]
    Lost,
    #[error("the daemon would not reopen the session: {0}")]
    Reopen(String),
    #[error("lost the daemon and could not connect again: {0}")]
    Reconnect(String),
    #[error(
        "the daemon lost this session before it had any turns, so it cannot be resumed; start a new thread"
    )]
    NoTurns,
}

/// How to connect to the Daemon and open the thread's Session again.
pub(crate) struct Reach {
    pub(crate) target: Arc<Target>,
    /// The open that made the Session live; its start is replaced by a resume.
    pub(crate) open: OpenParams,
}

/// A Daemon connection, and how to make another.
pub(crate) struct Link {
    pub(crate) client: Daemon,
    pub(crate) reach: Reach,
}

/// A thread that is not yet back after its connection dropped, and what the editor asked
/// meanwhile, which is dealt with in order once it is.
pub(super) struct Away {
    awaiting: Awaiting,
    held: Vec<Input>,
}

enum Awaiting {
    /// The wait for the Daemon; dropping it gives the wait up.
    Daemon { _reopening: Reopening },
    /// The replies to what restores the Mode and the Model. A prompt must not overtake them: it
    /// would run in the wrong Mode, and a switch of provider refuses it.
    Restore,
}

/// What the thread showed before its connection dropped and is still to be restored. Each is kept
/// until the root shows it again, so that a second drop before then does not take what a reload
/// gave for what the thread showed.
#[derive(Default)]
pub(super) struct Restore {
    mode: Option<ShownMode>,
    model: Option<ModelId>,
    /// The requests sent to restore them that are not answered yet.
    asked: HashMap<RequestId, Part>,
}

struct ShownMode {
    id: String,
    /// The Mode the Session had logged, which another one since was set on purpose.
    logged: Option<String>,
}

#[derive(Clone, Copy)]
enum Part {
    Mode,
    Model,
}

impl Restore {
    /// The connection dropped while the thread showed `root`. What is already waiting to be
    /// restored stands.
    fn remember(&mut self, root: &Session) {
        self.asked.clear();
        let mode = root.live().mode();
        if self.mode.is_none() && !mode.is_empty() {
            self.mode = Some(ShownMode {
                id: mode.to_owned(),
                logged: root.logged_mode().map(str::to_owned),
            });
        }
        if self.model.is_none() {
            self.model = stored_model(root).cloned();
        }
    }

    /// Forgets what `root` shows again.
    pub(super) fn shown_by(&mut self, root: &Session) {
        self.mode.take_if(|mode| mode.id == root.live().mode());
        self.model
            .take_if(|model| stored_model(root) == Some(model));
    }

    /// The editor asks for `action`, which replaces what was to be restored.
    pub(super) fn overridden_by(&mut self, action: &Action) {
        match action {
            Action::SetMode(_) => self.mode = None,
            Action::SetModel(_) => self.model = None,
            _ => {}
        }
    }

    fn forget(&mut self, part: Part) {
        match part {
            Part::Mode => self.mode = None,
            Part::Model => self.model = None,
        }
    }
}

/// Whether the root's feed is followed. Updates that arrive while a Snapshot is awaited are older
/// than it, so they are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Following,
    /// `open` is out under this id; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId, RootLoop),
}

impl Owner {
    /// The root's feed cannot be followed: ask for a Snapshot.
    pub(super) fn gap(&mut self, gap: Gap) -> Result<(), Stop> {
        tracing::warn!(%gap, session = %self.id, "asking the daemon for a snapshot");
        match gap {
            Gap::Lagged | Gap::Fold(_) => {
                self.attach(RootLoop::Same);
                Ok(())
            }
            Gap::Closed => {
                self.reopen();
                Ok(())
            }
        }
    }

    /// Whether call `id` is one that recovery waits on.
    pub(super) fn recovering(&self, id: RequestId) -> bool {
        matches!(self.recovery, Recovery::Opening(asked) | Recovery::Attaching(asked, _) if asked == id)
    }

    /// The Daemon refused call `id`: if recovery waited on it, the thread cannot recover.
    pub(super) fn recovery_refused(&self, id: RequestId, why: &str) -> Result<(), Stop> {
        if !self.recovering(id) {
            return Ok(());
        }
        if predates_empty(why) {
            tracing::warn!(why, session = %self.id, "the daemon cannot reopen an empty session");
            return Err(Failure::NoTurns.into());
        }
        Err(Failure::Reopen(why.to_owned()).into())
    }

    /// The Daemon answered the call recovery waited on.
    pub(super) fn recovered(&mut self, result: ServerResult) -> Result<(), Stop> {
        match (self.recovery, result) {
            (Recovery::Opening(_), ServerResult::Opened(_)) => {
                self.attach(RootLoop::LoadedAgain);
                Ok(())
            }
            (Recovery::Attaching(_, root_loop), ServerResult::Snapshot(snapshot)) => {
                self.resnapshot(*snapshot, root_loop)
            }
            (_, other) => {
                Err(Failure::Reopen(format!("it answered with {other:?} instead")).into())
            }
        }
    }

    fn attach(&mut self, root_loop: RootLoop) {
        let id = RequestId::new_v4();
        let call = ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: self.session(),
        });
        // A write that fails is followed by the drop, which reconnects.
        self.recovery = if self.send_call(id, call) {
            Recovery::Attaching(id, root_loop)
        } else {
            Recovery::Following
        };
    }

    fn reopen(&mut self) {
        let id = RequestId::new_v4();
        self.recovery = if self.send_call(id, ClientCall::Open(self.resume())) {
            Recovery::Opening(id)
        } else {
            Recovery::Following
        };
    }

    /// The open that brings this thread's Session back.
    fn resume(&self) -> OpenParams {
        let id = self.session();
        let start = if self.has_no_log() {
            OpenStart::Empty { id }
        } else {
            OpenStart::Resume { id }
        };
        OpenParams {
            start,
            ..self.reach.open.clone()
        }
    }

    /// A root with no turns and no restorations has no log, so it cannot be resumed.
    fn has_no_log(&self) -> bool {
        let root = self.follow.replicas().root();
        root.is_root_without_turns() && root.pending_restorations().is_empty()
    }

    /// The connection dropped: starts the wait for the Daemon, which `reopened` ends. The changes
    /// of an option in flight are failed, for their replies are lost. A prompt stays open.
    pub(super) fn reconnect(&mut self) -> Result<(), Stop> {
        self.fail_changes(&Failure::Lost.to_string());
        self.recovery = Recovery::Following;
        self.restore.remember(self.follow.replicas().root());
        if matches!(self.providers, Read::Asked(_)) {
            self.providers = Read::Wanted;
        }
        let feed = self.feed.clone();
        let reopening = miso_client::reopen(
            self.reach.target.clone(),
            self.resume(),
            Patience::default(),
            move |outcome| {
                // A thread that is gone has its connection closed as this drops.
                if let Some(feed) = feed.upgrade() {
                    let _ = feed.send(Input::Reopened(Box::new(outcome)));
                }
            },
        )
        .map_err(|error| Failure::Reconnect(error.to_string()))?;
        let held = self.away.take().map(|away| away.held).unwrap_or_default();
        self.away = Some(Away {
            awaiting: Awaiting::Daemon {
                _reopening: reopening,
            },
            held,
        });
        Ok(())
    }

    /// The wait is over. The prompt stays open: the new Daemon continues its turn, and it ends with
    /// it, unless the Snapshot has no item of it or the root it loaded will not answer it
    /// (`RootLoop`). This Client sends no prompt again.
    pub(super) fn reopened(&mut self, outcome: Result<Seated, ConnectError>) -> Result<(), Stop> {
        let seated = outcome.map_err(|error| {
            if matches!(&error, ConnectError::Open(why) if predates_empty(why)) {
                tracing::warn!(%error, session = %self.id, "cannot reopen an empty session");
                Failure::NoTurns
            } else {
                Failure::Reconnect(error.to_string())
            }
        })?;
        let feed = self.feed.upgrade().ok_or(Stop::Quiet)?;
        let (sending, receiving) = seated.client.split();
        read_daemon(receiving, feed).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // Dropping the old outbox closes the old connection.
        self.outbox =
            write_daemon(sending).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // The Daemon may have only dropped the connection, and then the same loop runs on. That
        // cannot be told here, so `LoadedAgain` ends nothing while a reply is open or being sent.
        self.resnapshot(*seated.snapshot, RootLoop::LoadedAgain)?;
        self.follow.prompts().unreached(&Failure::Lost.to_string());
        // A Cancel goes ahead of all else: the continued work is what it stops.
        for (id, turn_id) in self.follow.resend_cancels() {
            self.send_cancel(id, turn_id);
        }
        if self.take_held_cancel() {
            self.cancel();
        }
        self.restore_mode(&seated.opened.catalogs.modes);
        self.restore_model();
        if self.restore.asked.is_empty() {
            self.release()?;
        } else if let Some(away) = &mut self.away {
            away.awaiting = Awaiting::Restore;
        }
        self.answer()
    }

    /// Asks for the Mode the thread showed before the drop, if the root is not in it. Only over
    /// what a reload gives: a Mode logged or picked since was set on purpose, and continued work
    /// keeps the one it was given.
    fn restore_mode(&mut self, modes: &[ModeCatalogEntry]) {
        let Some(shown) = &self.restore.mode else {
            return;
        };
        let root = self.follow.replicas().root();
        let given = root.live().mode();
        // A root whose loop has not yet said its Mode is about to open in the configured one.
        let reloaded = given.is_empty()
            || root
                .live()
                .config()
                .is_none_or(|config| given == config.saved.mode);
        let stands = !reloaded
            || root.logged_mode() != shown.logged.as_deref()
            || root.has_work_to_continue();
        let exists = modes.iter().any(|mode| mode.id == shown.id);
        if !stands && !exists {
            tracing::info!(mode = shown.id, session = %self.id, "the mode no longer exists");
        }
        if stands || !exists {
            self.restore.forget(Part::Mode);
            return;
        }
        let action = Action::SetMode(shown.id.clone());
        self.ask_to_restore(Part::Mode, action);
    }

    /// Asks for the Model the thread had before the drop, for a Session with no turns, which logs
    /// none. Only over the configured one, which is what a reload gives.
    fn restore_model(&mut self) {
        let Some(shown) = &self.restore.model else {
            return;
        };
        let root = self.follow.replicas().root();
        let reloaded = root.is_root_without_turns()
            && root.live().config().is_none_or(|config| {
                stored_model(root).is_some_and(|given| *given == config.effective_model())
            });
        if !reloaded {
            self.restore.forget(Part::Model);
            return;
        }
        let action = Action::SetModel(shown.clone());
        self.ask_to_restore(Part::Model, action);
    }

    fn ask_to_restore(&mut self, part: Part, action: Action) {
        let id = RequestId::new_v4();
        // A write that fails is followed by the drop, and it is asked again.
        if self.send(id, action) {
            self.restore.asked.insert(id, part);
        }
    }

    /// The Daemon answered request `id`, and `refusal` says why if it would not do it. Once all
    /// that restores is answered, the thread goes on.
    pub(super) fn restored(&mut self, id: RequestId, refusal: Option<String>) -> Result<(), Stop> {
        let Some(part) = self.restore.asked.remove(&id) else {
            return Ok(());
        };
        if let Some(why) = refusal {
            tracing::warn!(why, session = %self.id, "could not restore what the thread showed");
            self.restore.forget(part);
        }
        if self.restore.asked.is_empty() && self.restoring() {
            self.release()?;
        }
        Ok(())
    }

    fn restoring(&self) -> bool {
        matches!(
            &self.away,
            Some(Away {
                awaiting: Awaiting::Restore,
                ..
            })
        )
    }

    /// Deals with what the editor asked while the thread was away.
    fn release(&mut self) -> Result<(), Stop> {
        let Some(away) = self.away.take() else {
            return Ok(());
        };
        for input in away.held {
            self.editor_input(input)?;
        }
        Ok(())
    }

    /// Holds what the editor asks while the thread is away. A Cancel ends the prompts held before
    /// it, which were never sent. While the Daemon is gone it is held too, for the work it may
    /// still have; once it is back the Cancel goes at once and the wait for a restore is over,
    /// which is also the way out of one that is never answered.
    pub(super) fn hold(&mut self, input: Input) -> Result<(), Stop> {
        let restoring = self.restoring();
        let Some(away) = &mut self.away else {
            return Ok(());
        };
        if matches!(input, Input::Cancel) {
            let (prompts, rest): (Vec<_>, Vec<_>) = away
                .held
                .drain(..)
                .partition(|held| matches!(held, Input::Prompt { .. }));
            away.held = rest;
            for held in prompts {
                if let Input::Prompt { responder, .. } = held {
                    cancelled(responder)?;
                }
            }
            if restoring {
                self.cancel();
                return self.release();
            }
        }
        away.held.push(input);
        Ok(())
    }

    /// Takes the Cancel out of what is held; whether there was one.
    fn take_held_cancel(&mut self) -> bool {
        let Some(away) = &mut self.away else {
            return false;
        };
        let held = away.held.len();
        away.held.retain(|input| !matches!(input, Input::Cancel));
        away.held.len() < held
    }

    /// What was held, for a thread that ends while it is away.
    pub(super) fn take_held(&mut self) -> Vec<Input> {
        self.away.take().map(|away| away.held).unwrap_or_default()
    }

    /// Follows `snapshot` instead, and sends the editor what it lacks.
    fn resnapshot(&mut self, snapshot: Snapshot, root_loop: RootLoop) -> Result<(), Stop> {
        self.follow.resnapshot_of(snapshot, root_loop);
        self.recovery = Recovery::Following;
        self.restore.shown_by(self.follow.replicas().root());
        self.send_updates()?;
        self.acknowledge();
        self.sync_requests();
        self.read_providers();
        Ok(())
    }
}

/// Whether `why`, what an `open` was refused with, says the Daemon predates `OpenStart::Empty`.
fn predates_empty(why: &str) -> bool {
    why.contains("unknown variant `Empty`")
}

fn cancelled(responder: Responder<PromptResponse>) -> Result<(), Stop> {
    responder
        .respond(PromptResponse::new(StopReason::Cancelled))
        .map_err(|_| Stop::Quiet)
}

/// Feeds what the Daemon sends to `feed` from a thread of its own. It ends with the connection,
/// or when the owner is gone.
pub(super) fn read_daemon(
    mut receiving: Receiving,
    feed: mpsc::UnboundedSender<Input>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("miso-acp-reader".into())
        .spawn(move || {
            while let Some(inbound) = receiving.recv() {
                if feed.send(Input::Daemon(inbound)).is_err() {
                    break;
                }
            }
        })
        .map(drop)
}

/// Writes what the owner sends to the Daemon, in order, from a thread of its own. It ends when
/// the owner drops its end or a write fails, and the connection closes with it.
pub(super) fn write_daemon(
    sending: miso_client::Sending,
) -> io::Result<std_mpsc::Sender<ClientMessage>> {
    let (outbox, calls) = std_mpsc::channel::<ClientMessage>();
    thread::Builder::new()
        .name("miso-acp-writer".into())
        .spawn(move || {
            while let Ok(call) = calls.recv() {
                if let Err(error) = sending.send(&call) {
                    tracing::warn!(%error, "could not write to the daemon");
                    break;
                }
            }
        })
        .map(|_| outbox)
}
