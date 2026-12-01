//! The Runtime: owns the terminal, the tuirealm Application, the store handles, the clock, the
//! previous root Session, the git probe schedule and the background channel, and runs the 16 ms
//! frame loop. It holds no UI state: what the UI knows lives in the stores and the components.

mod build;
mod startup;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use self::startup::{PermissionsOverview, StartupSelectionMetadata};
use super::app;
use super::steps;
use crate::agent::protocol::QuestionId;
use crate::agent::types::Session;
use crate::identity::Same;
use crate::ui::realm::components::activity::activity_props;
use crate::ui::realm::components::config_prompt::ConfigPrompt;
use crate::ui::realm::components::permission_prompt::PermissionPrompt;
use crate::ui::realm::components::picker::Picker;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::components::question_prompt::QuestionPrompt;
use crate::ui::realm::git_probe::{self, GitProbeFn, ProbeSchedule};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{Id, RealmApp, UiMsg};
use crate::ui::store::agent::AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
use crate::ui::store::screen::{Base, Keys, PromptKind, Screen};
use crate::ui::store::turn::TurnSummary;
use crate::ui::store::turn::{SessionTurnMemo, ShownTurn, TurnAction, shown_turn};
use crate::ui::store::ui::{UiAction, quit, terminal_size};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::views::ActivityProps;
use crate::ui::views::banner;
use crate::ui::views::footer::GitSnapshot;
use tuirealm::application::PollStrategy;

/// The frame clock: the Tick that draws.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long one animation phase lasts: one spinner frame, one half of the inspector title pulse.
const PHASE_PERIOD: Duration = Duration::from_millis(250);

pub struct Runtime<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    /// The seam to the Agent: the Session it publishes (the root Session comes from here,
    /// never from events) and the Commands sent to it.
    agent: Shared<AgentStore>,
    /// Shared UI facts; the terminal size is read into it once per frame.
    ui: Shared<UiStore>,
    #[cfg(test)]
    publisher: Option<crate::ui::store::test_support::LiveFixture>,
    /// The root the last `observe_session` applied: what each named step compares the new root
    /// with (`steps`).
    observed: Option<Session>,
    /// The approval, question and Config prompts, shared with their mounted components so the
    /// layout can ask each for its rows.
    permission_prompt: Shared<PermissionPrompt>,
    question_prompt: Shared<QuestionPrompt>,
    config_prompt: Shared<ConfigPrompt>,
    /// What the steps remember between frames: the prompt on screen and the failures reported.
    cursors: steps::Cursors,
    /// The draft, its cursor and Composer History; the Composer edits it and the Runtime writes it
    /// for the pickers and restorations.
    composer_store: Shared<ComposerStore>,
    /// What the Session says about the turn, scanned once per root and shared with the Activity
    /// Row. The turn summary itself is derived (`store::turn`); its history lives in the UI Store.
    session_turn: Shared<SessionTurnMemo>,
    /// When the animation phase counts from; see `read_phase`.
    animation_start: Instant,
    git_probe: Option<GitProbeFn>,
    git_schedule: ProbeSchedule,
    clock: Clock,
    /// When the last frame Tick finished drawing, so Ticks that stacked up behind a slow frame
    /// are merged into it instead of each drawing again.
    last_tick_frame: Option<Instant>,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    selection_metadata: StartupSelectionMetadata,
    background_tx: tokio::sync::mpsc::UnboundedSender<UiMsg>,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    startup_banner_inserted: bool,
}

impl<T: MisoTerminal> Runtime<T> {
    /// Makes the run loop quit once `flag` is set, discarding any unsent draft.
    pub fn set_external_quit(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.external_quit = Some(flag);
    }

    pub fn set_agent_catalog(&mut self, catalog: Arc<crate::agent::definitions::AgentCatalog>) {
        if let Some(picker) = self.component_mut::<Picker>(Id::Picker) {
            picker.set_agent_catalog(catalog);
        }
    }

    /// The loop takes one event per tick, so each key is routed after the effects of the one
    /// before it, with the keys re-derived in between.
    const POLL_STRATEGY: PollStrategy = PollStrategy::BlockCollectUpTo(1);

    /// The turn summary and whether a user turn is materializing, derived from the Agent Store's
    /// root and the UI Store's turn state.
    fn shown_turn(&self) -> ShownTurn {
        self.ui.borrow().select(|state| {
            shown_turn(
                &self.agent.borrow(),
                &state.turn,
                &mut self.session_turn.borrow_mut(),
            )
        })
    }

    /// The turn summary: what the Activity Row shows, less the Agent being gone.
    fn turn_summary(&self) -> TurnSummary {
        self.shown_turn().summary
    }

    fn dispatch_turn(&self, action: TurnAction) {
        self.ui.borrow_mut().dispatch(UiAction::Turn(action));
    }

    /// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
    /// until the Session moves on.
    fn write_turn(&mut self, summary: TurnSummary) {
        steps::write_turn(&self.agent, &self.ui, summary);
    }

    /// Asks for a fresh Git Snapshot, once, when work ended: the summary shown went from active
    /// to settled, or the Session's own summary did while no interruption is held. The second
    /// covers work that ends under an error shown over it. The cursors are `last_shown` and
    /// `last_own`; an interruption was probed when it was shown, so the cancelled run draining
    /// afterwards probes nothing more.
    fn probe_when_work_ends(&mut self) {
        let ShownTurn { summary, own, .. } = self.shown_turn();
        let (last_shown, last_own, held) = self.ui.borrow().select(|state| {
            (
                state.turn.last_shown.clone(),
                state.turn.last_own.clone(),
                state.turn.hold.is_some(),
            )
        });
        if last_shown == summary && last_own == own {
            return;
        }
        let drained = held || last_shown == TurnSummary::Interrupted;
        let ended = last_shown.ends_work_when_replaced_by(&summary)
            || (!drained && last_own.ends_work_when_replaced_by(&own));
        self.dispatch_turn(TurnAction::Seen {
            shown: summary,
            own,
        });
        if ended {
            self.request_git_probe();
        }
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }

    /// Ask for a fresh Git Snapshot. At most one probe runs; requests made while
    /// it runs collapse into a single rerun.
    fn request_git_probe(&mut self) {
        let Some(probe) = self.git_probe.clone() else {
            return;
        };
        if self.git_schedule.request() {
            self.spawn_git_probe(probe);
        }
    }

    fn spawn_git_probe(&self, probe: GitProbeFn) {
        let root = PathBuf::from(&self.selection_metadata.current_working_directory);
        let timeout = Duration::from_millis(self.selection_metadata.file_reference_git_timeout_ms);
        git_probe::spawn(probe, root, timeout, self.background_tx.clone());
    }

    fn git_probe_finished(&mut self, snapshot: Option<GitSnapshot>) {
        // A failed or timed-out probe keeps the last snapshot on screen.
        if let Some(snapshot) = snapshot {
            self.ui.borrow_mut().dispatch(UiAction::Git(snapshot));
        }
        if self.git_schedule.finished()
            && let Some(probe) = self.git_probe.clone()
        {
            self.spawn_git_probe(probe);
        }
    }

    fn quit(&self) -> bool {
        self.ui.borrow().select(quit)
    }

    fn request_quit(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::Quit(true));
    }

    /// The Activity Row's props as the Row selects them.
    fn activity_row_props(&self) -> ActivityProps {
        activity_props(&self.agent, &self.ui, &self.session_turn)
    }

    /// The root Session the Agent Store pinned this frame; none before the first frame.
    fn root(&self) -> Option<Session> {
        self.agent.borrow().root().cloned()
    }

    /// The draft the user is writing.
    fn composer_text(&self) -> String {
        self.composer_store.borrow().draft().to_string()
    }

    /// The steps of a frame before its draw, in order: the terminal size, the background results,
    /// then `observe_agent` (the published Session, whether the Agent is gone, then focus).
    /// Nothing wakes the UI for these; the frame Tick reads them. Events handled between frames
    /// see the previous frame's Session.
    fn begin_frame(&mut self) {
        let phase = self.read_phase();
        self.ui.borrow_mut().dispatch(UiAction::Phase(phase));
        self.read_terminal_size();
        self.drain_background_messages();
        self.observe_agent();
    }

    /// The frame steps that read the Agent. Whether it is gone is read before the Session is
    /// pinned: the closed flag and the Session version share one atomic, so a pin taken after
    /// seeing the close sees every publish made before it, and an outcome published just before
    /// the Agent closed still settles its submission. Acting on the earlier reading means a
    /// publish between the pin and the check cannot be failed by the close.
    fn observe_agent(&mut self) {
        let closed = self.agent.borrow().is_closed();
        self.observe_session();
        if closed {
            self.on_agent_closed();
        }
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    /// The Agent is gone: quit if nothing is left to send, else show the channel-closed error.
    /// Idempotent, so a later frame that sees the Agent still gone does nothing.
    fn on_agent_closed(&mut self) {
        if !self.agent.borrow().is_closed() || !self.agent.borrow_mut().mark_closed() {
            return;
        }
        self.agent.borrow_mut().abandon_awaiting();
        steps::flush_restorations(&self.agent, &self.composer_store);
        // Unlocks the shown question: a reply sent but never answered would stay locked.
        if let Some(id) = self.shown_question_id() {
            let error = AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
            self.agent.borrow_mut().fail_question(id, error);
        }
        if (self.composer_text().is_empty()
            || crate::command::registry::is_quit(&self.composer_text()))
            && steps::waiting_prompt_kind(&self.agent) != Some(PromptKind::Question)
        {
            self.request_quit();
        } else if !matches!(self.turn_summary(), TurnSummary::Error(_)) {
            self.write_turn(TurnSummary::Error(
                AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into(),
            ));
        }
    }

    /// Applies the published Session when it is new or changed. An unchanged Session (a frame with
    /// no publish) is ignored; otherwise each step acts only on the slice it reads when that slice
    /// moved (the pending-model reconcile also runs on every new root), so a publish that moves
    /// one slice repeats none of the others.
    /// The turn summary is not a step: it is derived (`store::turn`), and a summary the UI wrote
    /// (Ctrl-C) lapses when the turn inputs change.
    fn observe_session(&mut self) {
        self.agent.borrow_mut().pin_root();
        let Some(session) = self.agent.borrow().select(Session::clone) else {
            return;
        };
        if self
            .observed
            .as_ref()
            .is_some_and(|observed| observed.same(&session))
        {
            return;
        }
        let previous = self.observed.replace(session.clone());
        let refocus = steps::apply(
            previous.as_ref(),
            &session,
            &self.agent,
            &self.ui,
            &self.composer_store,
            &mut self.cursors,
        );
        if refocus {
            self.sync_focus(true);
        }
    }

    /// The post-observe phase: prepares everything `view()` reads. Each frame runs it after
    /// `begin_frame` and before the draw. While an Agent Inspector is open the
    /// root transcript is left alone.
    fn prepare_frame(&mut self) {
        if matches!(self.screen().base, Base::Inspector(_)) {
            return;
        }
        self.commit_transcript();
    }

    /// Prepares the views and draws once. A component's draw clamps its own state, so what it
    /// shows needs no second draw.
    fn draw_frame(&mut self) -> io::Result<()> {
        self.begin_frame();
        self.prepare_frame();
        self.view()
    }

    /// Plans the Stream Section and commits newly stable lines to scrollback. Each frame runs it
    /// once, after `begin_frame` and before `view()`. It is memoised on what shapes the plan, so
    /// repeating it replans nothing, and it runs outside `observe_session` because the width, the
    /// inspector and the animation phase change without a publish.
    fn commit_transcript(&mut self) {
        let Some(root) = self.root() else {
            return;
        };
        let session = &root;
        // Events can arrive between Esc and the next draw. Restore the root
        // screen before any newly stable lines enter native scrollback.
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.set_inspection(false)
        {
            tracing::warn!(%error, "failed to leave agent inspector");
            return;
        }
        let terminal = self.terminal.as_mut();
        self.ui
            .borrow_mut()
            .commit(session, |lines| match terminal {
                Some(terminal) => terminal.insert_history(lines),
                None => Ok(()),
            });
    }

    /// Handles one message, then re-derives who has the keys, so the next event is routed to
    /// whoever has them now.
    fn update(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::Tick => {}
            UiMsg::GitProbeFinished(snapshot) => self.git_probe_finished(snapshot),
        }
        // A summary the event wrote (Ctrl-C) ends work now, whatever the next publish says.
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    /// The Screen for the published Session and the state the Runtime owns.
    fn screen(&self) -> Screen {
        self.ui
            .borrow()
            .select(|ui| crate::ui::store::screen::current(&self.agent.borrow(), ui))
    }

    /// The question on screen.
    fn shown_question_id(&self) -> Option<QuestionId> {
        steps::shown_question_id(&self.agent)
    }

    /// Runs the shown-prompt step, derives who has the keys and gives them the keyboard if they
    /// do not have it already. The one place the keyboard moves. `reassert` gives it again even then.
    fn sync_focus(&mut self, reassert: bool) {
        let reassert = steps::shown_prompt(&mut self.cursors, &self.agent, &self.ui) || reassert;
        let target = match self.screen().keys {
            Keys::Prompt(PromptKind::Question) => Id::Question,
            Keys::Prompt(PromptKind::Approval) => Id::Approval,
            Keys::Prompt(PromptKind::Config) => Id::Config,
            Keys::Picker => Id::Picker,
            Keys::Permissions => Id::Permissions,
            Keys::Inspector => Id::AgentInspector,
            Keys::Composer => Id::Composer,
        };
        if reassert || self.app.focus() != Some(&target) {
            let _ = self.app.active(&target);
        }
    }

    /// The mounted Component with this `id`, as its concrete type.
    fn component_mut<C: 'static>(&mut self, id: Id) -> Option<&mut C> {
        self.app
            .get_component_mut(&id)
            .and_then(|component| component.as_any_mut().downcast_mut::<C>())
    }

    fn read_phase(&self) -> usize {
        let elapsed = self.now().saturating_duration_since(self.animation_start);
        (elapsed.as_millis() / PHASE_PERIOD.as_millis()) as usize
    }

    fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
        for msg in messages {
            self.update(msg);
        }
        // A key may have written a summary (Ctrl-C) without sending a message.
        self.probe_when_work_ends();
    }

    fn drain_background_messages(&mut self) -> usize {
        let mut drained = 0;
        while let Ok(msg) = self.background_rx.try_recv() {
            self.update(msg);
            drained += 1;
        }
        drained
    }

    pub fn run(&mut self) -> io::Result<()> {
        let result = self.run_loop();
        let restore_result = self.restore_terminal();

        match (result, restore_result) {
            (Err(err), Err(restore_err)) => {
                tracing::error!(error = %restore_err, "terminal restore failed after run loop error");
                Err(err)
            }
            (Err(err), Ok(())) => Err(err),
            (Ok(()), Err(err)) => Err(err),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn run_loop(&mut self) -> io::Result<()> {
        self.insert_startup_banner_once();
        self.request_git_probe();
        self.draw_frame()?;

        while !self.quit() {
            if self
                .external_quit
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                self.request_quit();
                break;
            }
            let messages = self
                .app
                .tick(Self::POLL_STRATEGY)
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.frame_or_wake(messages)?;
        }

        Ok(())
    }

    /// One event's messages: apply them, and draw only if one is the frame Tick. Every event
    /// queued before the Tick is handled first, so a burst costs one draw, not one per event.
    ///
    /// The listener sends a Tick every `FRAME_INTERVAL` whether or not the last was consumed, so
    /// frames slower than that leave Ticks queued, interleaved with keys. A Tick that comes less
    /// than a quarter interval after the last Tick's frame finished is merged into that frame: a
    /// backlog then drains at dispatch speed and the keys queued in it are handled promptly,
    /// while a frame that fits in the interval still leaves the next Tick room to draw.
    fn frame_or_wake(&mut self, messages: Vec<UiMsg>) -> io::Result<()> {
        let frame = messages.contains(&UiMsg::Tick) && self.tick_frame_due();
        self.process_realm_messages(messages);
        self.sync_focus(false); // a no-message event may still have moved the Screen
        if frame {
            self.draw_frame()?;
            // Read after the draw, so the Ticks that queued while it ran are merged into it.
            self.last_tick_frame = Some(self.now());
        }
        Ok(())
    }

    /// Whether a frame Tick draws: the first always, later ones a quarter interval after the last.
    fn tick_frame_due(&self) -> bool {
        self.last_tick_frame
            .is_none_or(|last| self.now().saturating_duration_since(last) >= FRAME_INTERVAL / 4)
    }

    fn insert_startup_banner_once(&mut self) {
        if self.startup_banner_inserted {
            return;
        }

        let Some(terminal) = self.terminal.as_mut() else {
            self.startup_banner_inserted = true;
            return;
        };

        let metadata = &self.selection_metadata;
        let lines = banner::lines(
            &metadata.provider_profile,
            &metadata.current_model,
            &metadata.current_working_directory,
            &metadata.current_theme,
            &metadata.skills,
        );
        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to insert startup banner into terminal history");
        }

        self.startup_banner_inserted = true;
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        self.ui.borrow_mut().dispatch(UiAction::Inspect(None));
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_inspection(false)?;
        }
        self.flush_stable_uncommitted_lines();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.restore()?;
        }

        Ok(())
    }

    fn flush_stable_uncommitted_lines(&mut self) {
        let Some(session) = self.root() else {
            return;
        };

        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        self.ui
            .borrow_mut()
            .flush_stable(&session, |lines| terminal.insert_history(lines));
    }

    /// Draws one frame from the props `prepare_frame` handed over; it changes nothing on the Runtime, only a component's own state (a clamped scroll).
    fn view(&mut self) -> io::Result<()> {
        let screen = self.screen();
        let size = self.ui.borrow().select(terminal_size);
        let activity_visible = self.activity_visible();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        app::view(&mut self.app, terminal, &screen, size, activity_visible)
    }
    /// Reads the terminal's size, the one read of it, and dispatches `Resized`. A terminal that
    /// cannot be read leaves the size as it was.
    fn read_terminal_size(&mut self) {
        if let Some(terminal) = self.terminal.as_ref()
            && let Ok((width, height)) = terminal.size()
        {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::Resized(width, height));
        }
    }

    fn activity_visible(&self) -> bool {
        self.activity_row_props().visible()
    }
}

#[cfg(test)]
mod tests;
