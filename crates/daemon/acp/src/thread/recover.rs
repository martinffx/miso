//! Following the Daemon again. After a gap in the root's feed (a lag, a close, an update that does
//! not fold) the thread asks for a Snapshot: `attach`, or `open` and then `attach` when the Daemon
//! closed the root. When the connection drops it tries to connect again for a while
//! (`miso_client::reopen`), holding what the editor asks meanwhile, and resumes the same Session.
//! Either way the Snapshot replaces the Replicas and is compared with what the editor was sent.
//!
//! A Cancel the lost connection never answered is sent again first, under its own id. A reloaded
//! root opens in the configured Mode unless it has work to continue, so the thread also asks for
//! the Mode it was showing again, and holds the editor back until that is answered. A Session with
//! no turns has no log to resume: it is reopened as an empty one under its id, on the Model it
//! had. A Daemon that predates that refuses, and the thread ends and says to start a new thread. A
//! root closed on a live connection, as when its loop fails, is opened again with nothing restored.
//!
//! A held prompt is sent only once every restore or pick of a Mode or Model ahead of it is
//! accepted, and only into the Mode and Model the editor showed or picked. Otherwise it ends
//! unsent, up to the next held pick of the same one, which then decides what follows it. A Stop
//! gives up what was waited for: a prompt sent after it runs in what the thread then has.
//!
//! A Daemon the user stopped (`miso stop`) is not connected to again by itself. Its notice ends
//! everything the thread was running and all it held, also when it comes while the thread connects,
//! and leaves it away until the editor's next prompt, which wakes it: that prompt is held over a
//! connect like the one after a drop, with the same restores. A wake that fails ends what was held
//! and leaves the thread as it was, so that a later prompt tries again.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::thread;

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{PromptResponse, StopReason};
use tokio::sync::mpsc;

use super::{DAEMON_STOPPED, Input, Owner, STOPPED_HINT, Stop, Stopped, fail_inputs};
use crate::error::internal;
use miso_client::{
    Assembling, Assembly, Client as Daemon, ConnectError, Inbound, Patience, Receiving, Reopening,
    RpcError, Seated,
};
use miso_client::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, ServerMessage, ServerResult,
    Snapshot, TurnsReply, Update, goes_on_in,
};
use miso_client::{Gap, RootLoop, ShownSettings, Target};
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

/// A Daemon connection, and how to make another, and what this editor connection's threads last
/// heard of the Daemon: that it is stopping.
pub(crate) struct Link {
    pub(crate) client: Daemon,
    pub(crate) reach: Reach,
    pub(crate) stopped: Stopped,
}

/// A thread that is not yet back after its connection dropped or the user stopped the Daemon, and
/// what the editor asked meanwhile, which is dealt with in order once it is.
pub(super) struct Away {
    awaiting: Awaiting,
    held: Vec<Input>,
}

enum Awaiting {
    /// The editor's next prompt: the user stopped the Daemon, and nothing else starts it again.
    Editor,
    /// The wait for the Daemon; dropping it gives the wait up. `woken` when a prompt asked for it
    /// after a stop.
    Daemon { _reopening: Reopening, woken: bool },
    /// The replies to what restores the Mode and the Model. A prompt must not overtake them: it
    /// would run in the wrong Mode, and a switch of provider refuses it.
    Restore,
    /// The reply to a held pick of a Mode or Model, for the same reason.
    Pick(RequestId, Part),
}

/// What the thread showed before a drop or a stop and is still to be restored. Each is kept until
/// the root shows it again, so that a second drop before then does not take what a reload gave for
/// what the thread showed.
#[derive(Default)]
pub(super) struct Restore {
    pub(super) shown: ShownSettings,
    /// The requests sent to restore them that are not answered yet.
    asked: HashMap<RequestId, Part>,
}

/// What a prompt must not run without.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Mode,
    Model,
}

impl Part {
    /// The part `action` picks, if it picks one.
    fn picked_by(action: &Action) -> Option<Self> {
        match action {
            Action::SetMode(_) => Some(Self::Mode),
            Action::SetModel(_) => Some(Self::Model),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Mode => "Mode",
            Self::Model => "Model",
        }
    }
}

impl Restore {
    /// The connection dropped, or the user stopped the Daemon, while the thread showed `root`.
    /// What is already waiting to be restored stands.
    fn remember(&mut self, root: &Session) {
        self.asked.clear();
        self.shown = std::mem::take(&mut self.shown).or_of(&root.into());
    }

    /// Gives up restoring `part`; the value that was to be restored, if any.
    fn forget(&mut self, part: Part) -> Option<String> {
        match part {
            Part::Mode => self.shown.mode.take().map(|mode| mode.id),
            Part::Model => self.shown.model.take().map(|model| model.to_string()),
        }
    }
}

/// Whether the root's feed is followed. Updates that arrive while a Snapshot is awaited are older
/// than it, so they are dropped; those that arrive while its turns are (`Assembling`) go to the
/// `Assembly`. Until the root is whole again nothing is judged by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Following,
    /// `open` is out under this id; the `attach` follows its answer.
    Opening(RequestId),
    Attaching(RequestId, RootLoop),
    /// The Snapshot came and the root's turns are on the way (`Owner::assembly`).
    Assembling(RootLoop),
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

    /// An update that arrived while the root's turns are on the way.
    pub(super) fn assembling(
        &mut self,
        session_id: uuid::Uuid,
        update: Update,
    ) -> Result<(), Stop> {
        let Some(assembly) = &mut self.assembly else {
            return Ok(());
        };
        match assembly.apply(session_id, update) {
            Ok(()) => Ok(()),
            Err(gap) => self.gap(gap),
        }
    }

    /// The Daemon answered `turns` call `id`, about the root that is being put together or about
    /// a Subagent.
    pub(super) fn turns_answered(&mut self, id: RequestId, reply: TurnsReply) -> Result<(), Stop> {
        let Recovery::Assembling(root_loop) = self.recovery else {
            return self.subagent_answered(id, reply);
        };
        match self.assembly.as_mut().and_then(|a| a.answered(id, reply)) {
            Some(Assembling::Ask(call)) => {
                self.send_call(call.id, call.call);
            }
            Some(Assembling::Done { snapshot, later }) => {
                self.assembly = None;
                self.resnapshot(*snapshot, root_loop)?;
                for (session_id, update) in later {
                    self.session_update(session_id, update)?;
                }
            }
            None => {}
        }
        Ok(())
    }

    /// The Daemon refused call `id`; whether it was a `turns` call, which is then dealt with.
    pub(super) fn turns_refused(&mut self, id: RequestId, error: &RpcError) -> Result<bool, Stop> {
        let Recovery::Assembling(_) = self.recovery else {
            return Ok(self.subagent_refused(id, error));
        };
        let Some(assembly) = self.assembly.as_mut().filter(|a| a.asked() == id) else {
            return Ok(false);
        };
        match assembly.refused(error) {
            Some(call) => {
                self.send_call(call.id, call.call);
                Ok(true)
            }
            None => Err(Failure::Reopen(error.to_string()).into()),
        }
    }

    /// The Daemon refused call `id`: if recovery waited on it, the thread cannot recover.
    pub(super) fn recovery_refused(&self, id: RequestId, error: &RpcError) -> Result<(), Stop> {
        if !self.recovering(id) {
            return Ok(());
        }
        // A Daemon that predates the empty start cannot read the `open` of one.
        if matches!(error, RpcError::InvalidParams(_))
            && matches!(self.recovery, Recovery::Opening(_))
            && self.follow.replicas().root().has_no_log()
        {
            tracing::warn!(%error, session = %self.id, "the daemon cannot reopen an empty session");
            return Err(Failure::NoTurns.into());
        }
        Err(Failure::Reopen(error.to_string()).into())
    }

    /// The Daemon answered the call recovery waited on.
    pub(super) fn recovered(&mut self, result: ServerResult) -> Result<(), Stop> {
        match (self.recovery, result) {
            (Recovery::Opening(_), ServerResult::Opened(_)) => {
                self.attach(RootLoop::LoadedAgain);
                Ok(())
            }
            (Recovery::Attaching(_, root_loop), ServerResult::Snapshot(snapshot)) => {
                let (assembly, call) = Assembly::new(snapshot);
                self.assembly = Some(assembly);
                // A write that fails is followed by the drop, which reconnects.
                self.recovery = Recovery::Assembling(root_loop);
                self.send_call(call.id, call.call);
                Ok(())
            }
            (_, other) => {
                Err(Failure::Reopen(format!("it answered with {other:?} instead")).into())
            }
        }
    }

    /// Sends the editor what the Sessions it now follows hold for it: the updates, the
    /// acknowledgements, the prompts and the provider read.
    pub(super) fn settle_updates(&mut self) -> Result<(), Stop> {
        self.send_updates()?;
        self.acknowledge();
        self.sync_requests();
        self.read_providers();
        Ok(())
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
        let mut open = self.reach.open.clone();
        if self.follow.replicas().root().has_no_log() {
            open.start = OpenStart::Empty { id };
        } else {
            open.start = OpenStart::Resume { id };
            open.cwd = self.workspace_root.clone();
        }
        open
    }

    /// The connection dropped: starts the wait for the Daemon, which `reopened` ends. The changes
    /// of an option in flight are failed, for their replies are lost. A prompt stays open.
    pub(super) fn reconnect(&mut self) -> Result<(), Stop> {
        self.fail_changes(&Failure::Lost.to_string());
        if let Some(&Awaiting::Pick(_, part)) = self.awaiting() {
            self.not_picked(part)?;
        }
        self.recovery = Recovery::Following;
        self.requests.forget_answered();
        self.restore.remember(self.follow.replicas().root());
        self.read_providers_again();
        let held = self.take_held();
        self.connect_again(false, held)
    }

    /// Starts the wait for the Daemon, holding `held`. `woken` says the editor's prompt asked for
    /// it, after a stop, and not a drop.
    fn connect_again(&mut self, woken: bool, held: Vec<Input>) -> Result<(), Stop> {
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
        self.away = Some(Away {
            awaiting: Awaiting::Daemon {
                _reopening: reopening,
                woken,
            },
            held,
        });
        Ok(())
    }

    /// The Daemon said it is stopping (`miso stop`): the thread stays disconnected until the
    /// editor sends its next prompt. All it was running or held ends with `reason`, and every
    /// request the editor was asked is withdrawn.
    pub(super) fn stopped(&mut self, reason: &str) {
        self.stopped.heard();
        self.recovery = Recovery::Following;
        self.restore.remember(self.follow.replicas().root());
        // A thread still loading has Subagents on the way that will not come, so the call that
        // opened it fails too: the editor can make it again.
        if let Some(answering) = self.answering.take() {
            let _ = answering(Err(internal(reason)));
        }
        self.fail_running(reason);
        fail_inputs(self.take_held(), reason);
        self.requests.withdraw_all();
        self.read_providers_again();
        self.stay_stopped();
    }

    fn stay_stopped(&mut self) {
        self.away = Some(Away {
            awaiting: Awaiting::Editor,
            held: Vec::new(),
        });
    }

    /// What the editor asks of a thread whose Daemon the user stopped. Only a prompt wakes it.
    fn while_stopped(&mut self, input: Input) -> Result<(), Stop> {
        match input {
            Input::Prompt { .. } => return self.connect_again(true, vec![input]),
            Input::Change { responder, .. } => {
                let _ = responder.respond_with_error(internal(STOPPED_HINT));
            }
            _ => tracing::info!(session = %self.id, "nothing to do while the daemon is stopped"),
        }
        Ok(())
    }

    /// The wait is over. The prompt stays open: the new Daemon continues its turn, and it ends with
    /// it, unless the Snapshot has no item of it or the root it loaded will not answer it
    /// (`RootLoop`). This Client sends no prompt again.
    pub(super) fn reopened(&mut self, outcome: Result<Seated, ConnectError>) -> Result<(), Stop> {
        let seated = match outcome {
            Ok(seated) => seated,
            // The user stopped the Daemon that was connected to.
            Err(ConnectError::Stopped) => {
                self.stopped(DAEMON_STOPPED);
                return Ok(());
            }
            Err(error) => {
                tracing::warn!(%error, session = %self.id, "could not connect to the daemon again");
                let failure = match error {
                    ConnectError::EmptyUnsupported => Failure::NoTurns,
                    error => Failure::Reconnect(error.to_string()),
                };
                if !matches!(self.awaiting(), Some(Awaiting::Daemon { woken: true, .. })) {
                    return Err(failure.into());
                }
                fail_inputs(self.take_held(), &failure.to_string());
                self.stay_stopped();
                return Ok(());
            }
        };
        self.stopped.ended();
        let feed = self.feed.upgrade().ok_or(Stop::Quiet)?;
        self.workspace_root = seated.opened.origin.workspace_root().to_path_buf();
        let (sending, receiving) = seated.client.split();
        read_daemon(receiving, feed).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // Dropping the old outbox closes the old connection.
        self.outbox =
            write_daemon(sending).map_err(|error| Failure::Reconnect(error.to_string()))?;
        // The Model the thread last showed, which the Snapshot may replace.
        let model = (self.restore.shown.model.clone())
            .or_else(|| stored_model(self.follow.replicas().root()).cloned());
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
        self.restore_mode(&seated.opened.catalogs.modes)?;
        self.restore_model(model)?;
        if self.restore.asked.is_empty() {
            self.release()?;
        } else if let Some(away) = &mut self.away {
            away.awaiting = Awaiting::Restore;
        }
        self.answer()
    }

    /// Asks for the Mode the thread showed before the drop or the stop, if the root is not in it.
    /// Only over what a reload gives: a Mode logged or picked since was set on purpose, and
    /// continued work keeps the one it was given. One that is left so, or that the Daemon no longer
    /// has, is not restored, and the held prompts end.
    fn restore_mode(&mut self, modes: &[ModeCatalogEntry]) -> Result<(), Stop> {
        let Some(shown) = self.restore.shown.mode.as_ref().map(|mode| mode.id.clone()) else {
            return Ok(());
        };
        if !modes.iter().any(|mode| mode.id == shown) {
            tracing::info!(mode = shown, session = %self.id, "the mode no longer exists");
            self.restore.forget(Part::Mode);
            return self.not_restored(Part::Mode, &shown);
        }
        let replicas = self.follow.replicas();
        let (root, open) = (replicas.root(), !replicas.unfinished().is_empty());
        if goes_on_in(&root.into(), &shown, open) {
            return Ok(());
        }
        match self.restore.shown.ask_mode(&root.into(), open) {
            Some(action) => self.ask_to_restore(Part::Mode, action),
            None => self.not_restored(Part::Mode, &shown)?,
        }
        Ok(())
    }

    /// Asks for the Model the thread had before the drop or the stop, for a Session with no turns,
    /// which logs none. Only over the configured one, which is what a reload gives. When nothing is
    /// asked for and the root has another Model than `shown`, the held prompts end.
    fn restore_model(&mut self, shown: Option<ModelId>) -> Result<(), Stop> {
        let root = self.follow.replicas().root();
        if let Some(action) = self.restore.shown.ask_model(&root.into()) {
            self.ask_to_restore(Part::Model, action);
        } else if let Some(shown) = shown
            && stored_model(root).is_some_and(|given| *given != shown)
        {
            self.not_restored(Part::Model, &shown.to_string())?;
        }
        Ok(())
    }

    /// `value` of `part`, which the thread showed, cannot be restored.
    fn not_restored(&mut self, part: Part, value: &str) -> Result<(), Stop> {
        self.end_prompts(part, &format!("'{value}' could not be restored"))
    }

    /// A held pick of `part` was refused, or its reply was lost.
    fn not_picked(&mut self, part: Part) -> Result<(), Stop> {
        self.end_prompts(part, "could not be changed")
    }

    /// Ends the held prompts, saying `what` happened to `part`: they would run in another than the
    /// user chose. One behind a held pick of `part` runs in what that picks, and is kept.
    fn end_prompts(&mut self, part: Part, what: &str) -> Result<(), Stop> {
        let Some(away) = &mut self.away else {
            return Ok(());
        };
        let name = part.name();
        let why = format!(
            "{name} {what}, so this prompt was not sent; check the thread's {name} and send it \
             again"
        );
        let mut picked = false;
        for input in std::mem::take(&mut away.held) {
            match input {
                Input::Prompt { responder, .. } if !picked => responder
                    .respond_with_error(internal(&why))
                    .map_err(|_| Stop::Quiet)?,
                input => {
                    if let Input::Change { action, .. } = &input {
                        picked |= Part::picked_by(action) == Some(part);
                    }
                    away.held.push(input);
                }
            }
        }
        Ok(())
    }

    fn ask_to_restore(&mut self, part: Part, action: Action) {
        let id = RequestId::new_v4();
        // A write that fails is followed by the drop, and it is asked again.
        if self.send(id, action) {
            self.restore.asked.insert(id, part);
        }
    }

    /// The Daemon answered request `id`, and `refusal` says why if it would not do it. Once
    /// what the thread waits on is answered, it goes on.
    pub(super) fn answered_while_away(
        &mut self,
        id: RequestId,
        refusal: Option<String>,
    ) -> Result<(), Stop> {
        if let Some(&Awaiting::Pick(asked, part)) = self.awaiting()
            && asked == id
        {
            if refusal.is_some() {
                self.not_picked(part)?;
            }
            return self.release();
        }
        let Some(part) = self.restore.asked.remove(&id) else {
            return Ok(());
        };
        // After a Stop this is waited for no longer, and its refusal ends no prompt.
        let restoring = matches!(self.awaiting(), Some(Awaiting::Restore));
        if let Some(why) = refusal {
            tracing::warn!(why, session = %self.id, "could not restore what the thread showed");
            if let Some(value) = self.restore.forget(part)
                && restoring
            {
                self.not_restored(part, &value)?;
            }
        }
        if self.restore.asked.is_empty() && restoring {
            self.release()?;
        }
        Ok(())
    }

    fn awaiting(&self) -> Option<&Awaiting> {
        self.away.as_ref().map(|away| &away.awaiting)
    }

    /// Whether the Daemon may be switching provider for this thread, which a Cancel abandons.
    pub(super) fn switching(&self) -> bool {
        matches!(self.awaiting(), Some(Awaiting::Pick(_, Part::Model)))
            || (self.restore.asked.values()).any(|part| *part == Part::Model)
    }

    /// Deals with what the editor asked while the thread was away, up to a pick of a Mode or
    /// Model: what follows it waits for its reply.
    fn release(&mut self) -> Result<(), Stop> {
        let Some(away) = self.away.take() else {
            return Ok(());
        };
        let mut held = away.held.into_iter();
        while let Some(input) = held.next() {
            match input {
                Input::Change { action, responder } => {
                    let part = Part::picked_by(&action);
                    self.restore.shown.overridden_by(&action);
                    if let Some(id) = self.change(action, responder)
                        && let Some(part) = part
                    {
                        self.away = Some(Away {
                            awaiting: Awaiting::Pick(id, part),
                            held: held.collect(),
                        });
                        break;
                    }
                }
                input => self.editor_input(input)?,
            }
        }
        Ok(())
    }

    /// Holds what the editor asks while the thread is away. A Cancel ends the prompts held before
    /// it, which were never sent. While the Daemon is gone it is held too, for the work it may
    /// still have; once it is back the Cancel goes at once and the wait for a reply is over,
    /// which is also the way out of one that is never answered.
    pub(super) fn hold(&mut self, input: Input) -> Result<(), Stop> {
        if matches!(self.awaiting(), Some(Awaiting::Editor)) {
            return self.while_stopped(input);
        }
        let back = !matches!(self.awaiting(), Some(Awaiting::Daemon { .. }));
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
            if back {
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

    /// Follows `snapshot` instead, asks for the Subagents it lists, and sends the editor what it
    /// lacks.
    fn resnapshot(&mut self, snapshot: Snapshot, root_loop: RootLoop) -> Result<(), Stop> {
        self.follow.resnapshot_of(snapshot, root_loop);
        self.recovery = Recovery::Following;
        self.assembly = None;
        self.restore
            .shown
            .shown_by(&self.follow.replicas().root().into());
        self.load_listed();
        self.settle_updates()
    }
}

fn cancelled(responder: Responder<PromptResponse>) -> Result<(), Stop> {
    responder
        .respond(PromptResponse::new(StopReason::Cancelled))
        .map_err(|_| Stop::Quiet)
}

/// Feeds what the Daemon sends to `feed` from a thread of its own. It ends with the connection,
/// or when the owner is gone. The notice that the Daemon is stopping is the last thing it
/// forwards: the connection is closing, and what it ended with must not reach the owner as a
/// disconnect after the owner has followed another connection.
pub(super) fn read_daemon(
    mut receiving: Receiving,
    feed: mpsc::UnboundedSender<Input>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("miso-acp-reader".into())
        .spawn(move || {
            while let Some(inbound) = receiving.recv() {
                let stopped = matches!(&inbound, Inbound::Message(ServerMessage::DaemonStopped));
                if feed.send(Input::Daemon(inbound)).is_err() || stopped {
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
