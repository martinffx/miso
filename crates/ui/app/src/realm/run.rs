//! The Runtime: owns the terminal, the tuirealm Application, the store handles, the clock, the
//! previous root Session, the git probe schedule and the Daemon connection, and runs the frame
//! loop, at 120 Hz unless the screen rests. It holds no UI state: what the UI knows lives in the
//! stores and the Views.

mod build;
mod git;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::app;
use super::clipboard;
use super::steps;
use crate::realm::frame_clock::FrameBusy;
use crate::realm::git_probe::ProbeSchedule;
use crate::realm::herdr_status::{self, ProgramStatus};
use crate::realm::stream_section::StreamPlanner;
use crate::realm::terminal::{MisoTerminal, RealmTerminal};
use miso_client::{SandboxBackend, SandboxStatus};
use miso_core::config::ThemeName;
use miso_core::types::Session;
#[cfg(test)]
use miso_ui_components::ActivityProps;
use miso_ui_components::banner::{self, BannerWarning, SandboxNotice};
use miso_ui_components::exit_summary::ResumableSession;
use miso_ui_store::agent::{any_child, waits_on_user};
use miso_ui_store::screen::{AgentList, Base, Keys, Screen};
use miso_ui_store::turn::{SessionTurnMemo, ShownTurn, TurnAction, selected_turn, write_notice};
#[cfg(test)]
use miso_ui_store::turn::{TurnSummary, write_turn};
use miso_ui_store::ui::{
    DisplayMode, UiAction, active_theme, display_mode, inspected, list_cursor, quit, terminal_size,
};
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};
use miso_ui_views::Composer;
use miso_ui_views::ConfigPrompt;
use miso_ui_views::ModeLine;
#[cfg(test)]
use miso_ui_views::PermissionsOverview;
use miso_ui_views::PermissionsPanel;
use miso_ui_views::Picker;
use miso_ui_views::SharedClipboard;
use miso_ui_views::StatusBar;
use miso_ui_views::Transcript;
#[cfg(test)]
use miso_ui_views::activity_props;
use miso_ui_views::{Clock, WallClock};
use miso_ui_views::{Id, RealmApp, UiMsg};
use miso_ui_views::{LoadWarning, StartupSelectionMetadata};
use miso_ui_views::{TrustPrompt, asks_at_startup, trust_standing};
use tuirealm::application::PollStrategy;

/// The frame clock: the Tick that draws.
const FRAME_INTERVAL: Duration = Duration::from_nanos(8_333_333);
/// How long one animation phase lasts: one spinner frame, one half of the thinking title pulse.
const PHASE_PERIOD: Duration = Duration::from_millis(250);

pub(crate) struct Runtime<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    /// The seam to the Agent: the Session it publishes (the root Session comes from here,
    /// never from events) and the Commands sent to it.
    agent: Shared<AgentStore>,
    /// Shared UI facts; the terminal size is read into it once per frame.
    ui: Shared<UiStore>,
    /// The Stream Section, committed each frame in Scrollback Mode and drawn by the Stream View.
    stream: Shared<StreamPlanner>,
    #[cfg(test)]
    publisher: Option<miso_ui_store::test_support::LiveFixture>,
    /// The root the last `observe_session` applied: what each named step compares the new root
    /// with (`steps`). It is the only step memory the Runtime keeps; the rest is in the UI Store.
    observed: Option<Session>,
    /// The last Program Status sent to the terminal, so only a change is reported.
    reported: Option<ProgramStatus>,
    /// The draft, its cursor and Composer History; the Composer edits it and the frame steps write
    /// it for restorations and the pickers.
    composer_store: Shared<ComposerStore>,
    /// What the Session says about the turn, scanned once per root and shared with the Activity
    /// Row. The turn summary itself is derived (`store::turn`); its history lives in the UI Store.
    session_turn: Shared<SessionTurnMemo>,
    /// When the animation phase counts from; see `read_phase`.
    animation_start: Instant,
    git_schedule: ProbeSchedule,
    /// Fullscreen Mode's clipboard: Scrollback Mode leaves copying to the terminal and has none.
    clipboard: SharedClipboard,
    clock: Clock,
    /// The wall clock each frame's `now` is read from.
    wall_clock: WallClock,
    /// When the last frame Tick finished drawing, so Ticks that stacked up behind a slow frame
    /// are merged into it instead of each drawing again.
    last_tick_frame: Option<Instant>,
    /// Tells the frame clock not to rest.
    frame_busy: FrameBusy,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    selection_metadata: StartupSelectionMetadata,
    startup_banner_inserted: bool,
}

impl<T: MisoTerminal> Runtime<T> {
    /// Makes the run loop quit once `flag` is set, discarding any unsent draft.
    pub(crate) fn set_external_quit(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.external_quit = Some(flag);
    }

    pub(crate) fn set_agent_catalog(&mut self, catalog: Arc<miso_core::definitions::AgentCatalog>) {
        if let Some(picker) = self.component_mut::<Picker>(Id::Picker) {
            picker.set_agent_catalog(catalog);
        }
    }

    /// The loop takes one event per tick, so each key is routed after the effects of the one
    /// before it, with the keys re-derived in between. The wait is bounded so that the loop sees
    /// `external_quit` when the listener sends nothing: crossterm reads a closed terminal forever.
    const POLL_STRATEGY: PollStrategy = PollStrategy::Once(Duration::from_millis(250));

    /// The turn summary and whether a user turn is materializing, derived from the Agent Store's
    /// root and the UI Store's turn state.
    fn shown_turn(&self) -> ShownTurn {
        selected_turn(&self.agent, &self.ui, &self.session_turn)
    }

    /// The turn summary: what the Activity Row shows, less the Agent being gone.
    #[cfg(test)]
    fn turn_summary(&self) -> TurnSummary {
        self.shown_turn().summary
    }

    fn dispatch_turn(&self, action: TurnAction) {
        self.ui.borrow_mut().dispatch(UiAction::Turn(action));
    }

    /// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
    /// until the Session moves on.
    #[cfg(test)]
    fn write_turn(&mut self, summary: TurnSummary) {
        write_turn(&self.agent, &self.ui, summary);
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }

    fn quit(&self) -> bool {
        self.ui.borrow().select(quit)
    }

    fn request_quit(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::Quit(true));
    }

    /// The Activity Row's props as the Row selects them.
    #[cfg(test)]
    fn activity_row_props(&self) -> ActivityProps {
        activity_props(&self.agent, &self.ui, &self.session_turn)
    }

    /// The root Session the Agent Store pinned this frame.
    fn root(&self) -> Option<Session> {
        self.agent.borrow().root().cloned()
    }

    /// The draft the user is writing.
    #[cfg(test)]
    fn composer_text(&self) -> String {
        self.composer_store.borrow().draft().to_string()
    }

    /// The steps of a frame before its draw, in order: the terminal size, the copies that ended,
    /// what the Daemon sent, then `observe_agent` (the published
    /// Session, whether the Agent is gone, then focus). Nothing wakes the UI for these; the
    /// frame Tick reads them. Events handled between frames see the previous frame's Session.
    fn begin_frame(&mut self) {
        let phase = self.read_phase();
        let now = (self.wall_clock)();
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Phase { phase, now });
        self.read_terminal_size();
        let ended = self.now();
        clipboard::deliver(&self.clipboard, self.terminal.as_mut(), &self.ui, ended);
        // What the Daemon sent since the last frame, folded in before the frame observes the Agent.
        self.agent.borrow_mut().drain_inbound();
        let reloaded = self.agent.borrow_mut().take_reloaded();
        if let Some(reloaded) = reloaded {
            self.apply_reload(reloaded);
        }
        let notice = self.agent.borrow_mut().take_notice();
        if let Some(notice) = notice {
            write_notice(&self.agent, &self.ui, notice);
        }
        self.take_daemon_git();
        self.observe_agent();
    }

    /// Applies a successful `/reload`: the Client config and the root's fresh catalogs to the
    /// Runtime and the components that hold startup metadata.
    fn apply_reload(&mut self, reloaded: miso_ui_store::agent::remote::Reloaded) {
        let miso_ui_store::agent::remote::Reloaded {
            catalogs,
            config,
            model_names,
        } = reloaded;
        let config = config.config;
        let theme_name = if config.theme.trim().is_empty() {
            "default".to_string()
        } else {
            config.theme.clone()
        };
        let load_warnings = LoadWarning::collect(&catalogs.mode_diagnostics, &catalogs.agents);
        let agent_catalog = Arc::new(catalogs.agents.clone());
        let old = &self.selection_metadata;
        let metadata = StartupSelectionMetadata {
            display_mode: old.display_mode,
            verbosity: old.verbosity,
            cursor: config.cursor,
            skills: Arc::new(catalogs.skills),
            provider_table: config.providers.clone(),
            model_names,
            recent_models: old.recent_models.clone(),
            provider_profile: config.model.provider().to_string(),
            current_model: miso_ui_views::picker_model_name(&config.model),
            current_theme: theme_name.clone(),
            current_working_directory: old.current_working_directory.clone(),
            modes: catalogs.modes,
            current_mode: config.mode.clone(),
            permissions: catalogs.permissions,
            load_warnings,
            sandbox: catalogs.sandbox,
            spinner_verbs: config.spinner_verbs.clone(),
            keymap: Arc::new(config.keymap.clone()),
            workspace_root: old.workspace_root.clone(),
            home: old.home.clone(),
        };
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Theme(ThemeName::parse(&theme_name)));
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Cursor(metadata.cursor));
        self.ui
            .borrow_mut()
            .dispatch(UiAction::SpinnerVerbs(metadata.spinner_verbs.clone()));
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Keymap(metadata.keymap.clone()));
        self.ui.borrow_mut().dispatch(UiAction::ProviderModels {
            provider_table: metadata.provider_table.clone(),
            model_names: metadata.model_names.clone(),
        });
        self.composer_store
            .borrow_mut()
            .set_skills(metadata.skills.clone());
        if let Some(picker) = self.component_mut::<Picker>(Id::Picker) {
            picker.reload(metadata.skills.clone(), metadata.clone(), agent_catalog);
        }
        if let Some(composer) = self.component_mut::<Composer>(Id::Composer) {
            composer.reload_modes(metadata.modes.clone(), metadata.current_mode.clone());
        }
        if let Some(prompt) = self.component_mut::<ConfigPrompt>(Id::Config) {
            prompt.reload_modes(metadata.modes.clone());
        }
        if let Some(bar) = self.component_mut::<StatusBar>(Id::StatusBar) {
            bar.set_startup_model(metadata.current_model.clone());
        }
        if let Some(line) = self.component_mut::<ModeLine>(Id::ModeLine) {
            line.set_startup_mode(metadata.current_mode.clone());
        }
        if let Some(trust) = self.component_mut::<TrustPrompt>(Id::Trust) {
            trust.reload_sandbox(&metadata.sandbox);
        }
        self.selection_metadata = metadata;
        let sources = self.permissions_sources();
        if let Some(permissions) = self.component_mut::<PermissionsPanel>(Id::Permissions) {
            permissions.reload_sources(sources);
        }
    }

    /// The frame steps that read the Agent. Whether it is gone (`is_closed`, the Remote has lost
    /// its connection) is read before the Session is observed. The Remote changes only in
    /// `drain_inbound`, so the reading cannot move between the check and the observation.
    fn observe_agent(&mut self) {
        let closed = self.agent.borrow().is_closed();
        self.observe_session();
        self.follow_sandbox();
        steps::trust_answered(&self.agent, &self.ui);
        if closed {
            self.on_agent_closed();
        }
        self.probe_when_work_ends();
        self.focus_keys(false);
    }

    /// Follows the Sandbox of a root just attached, as after `/clear`. When it has turned
    /// active, asks about the folder by the rule of startup. Runs after the root is pinned, whose
    /// config holds the folder's decision.
    fn follow_sandbox(&mut self) {
        let Some(sandbox) = self.agent.borrow_mut().take_sandbox() else {
            return;
        };
        if sandbox == self.selection_metadata.sandbox {
            return;
        }
        let was_active = miso_ui_views::sandbox_active(&self.selection_metadata.sandbox);
        if let Some(trust) = self.component_mut::<TrustPrompt>(Id::Trust) {
            trust.reload_sandbox(&sandbox);
        }
        let metadata = &self.selection_metadata;
        let standing = trust_standing(
            &self.agent.borrow(),
            &metadata.workspace_root,
            metadata.home.as_deref(),
        );
        if !was_active && asks_at_startup(&standing, &sandbox) {
            self.ui.borrow_mut().dispatch(UiAction::OpenTrust);
        }
        self.selection_metadata.sandbox = sandbox;
    }

    /// The Agent is gone: quit if nothing is left to send, else show the channel-closed error.
    /// Idempotent, so a later frame that sees the Agent still gone does nothing. What is left to
    /// send is every agent's draft, the Viewed Agent's and each parked one.
    fn on_agent_closed(&mut self) {
        steps::agent_closed(
            &self.agent,
            &self.ui,
            &self.composer_store,
            &self.session_turn,
        );
    }

    /// Applies the published Session when it is new or changed. An unchanged Session (a frame with
    /// no publish) is ignored; otherwise each step acts only on the slice it reads when that slice
    /// moved (the pending-model reconcile also runs on every new root), so a publish that moves
    /// one slice repeats none of the others.
    /// The turn summary is not a step: it is derived (`store::turn`), and a summary the UI wrote
    /// (Ctrl-C) lapses when the turn inputs change.
    fn observe_session(&mut self) {
        let steps::Observed {
            refocus,
            new_session,
        } = steps::observe(
            &mut self.observed,
            &self.agent,
            &self.ui,
            &self.composer_store,
        );
        if new_session {
            self.probe_new_root();
        }
        if refocus {
            self.focus_keys(true);
        }
    }

    /// Whether finished lines go to Native Scrollback. Fullscreen Mode has none: the Transcript
    /// shows the whole Session.
    fn writes_scrollback(&self) -> bool {
        self.ui.borrow().select(display_mode) == DisplayMode::Scrollback
    }

    /// The post-observe phase: prepares everything `view()` reads. Each frame runs it after
    /// `begin_frame` and before the draw. While a Subagent is viewed the root
    /// Stream Section is left alone.
    fn prepare_frame(&mut self) {
        if !self.writes_scrollback() || matches!(self.screen().base, Base::Subagent(_)) {
            return;
        }
        self.commit_stream_section();
    }

    /// Prepares the views and draws once. A component's draw clamps its own state, so what it
    /// shows needs no second draw.
    fn draw_frame(&mut self) -> io::Result<()> {
        self.begin_frame();
        self.prepare_frame();
        self.report_status();
        self.view()
    }

    /// Tells the hosting terminal the Program Status when it changed. Main's turn ends while its
    /// Subagents run, so they, and a result on its way to the model, are work too.
    fn report_status(&mut self) {
        let turn = self.shown_turn();
        let (waits, children_run) = {
            let agent = self.agent.borrow();
            let state = agent.state();
            (
                waits_on_user(state),
                any_child(state, |child| child.outcome().is_none()),
            )
        };
        let active = turn.summary.is_active() || turn.delivering_results || children_run;
        let status = herdr_status::derive(waits, active);
        self.send_status(status);
    }

    fn send_status(&mut self, status: ProgramStatus) {
        if self.reported == Some(status) {
            return;
        }
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        if let Err(error) = terminal.report_status(status) {
            tracing::warn!(%error, "failed to report program status");
        }
        self.reported = Some(status);
    }

    /// Plans the Stream Section and commits newly stable lines to scrollback. Each frame runs it
    /// once, after `begin_frame` and before `view()`. It is memoised on what shapes the plan, so
    /// repeating it replans nothing, and it runs outside `observe_session` because the width, the
    /// Viewed Agent and the animation phase change without a publish.
    fn commit_stream_section(&mut self) {
        let Some(root) = self.root() else {
            return;
        };
        let session = &root;
        // Events can arrive between Esc and the next draw. Restore the root
        // screen before any newly stable lines enter native scrollback.
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.set_inspection(false)
        {
            tracing::warn!(%error, "failed to leave the subagent view");
            return;
        }
        let terminal = self.terminal.as_mut();
        self.stream
            .borrow_mut()
            .commit(session, |lines| match terminal {
                Some(terminal) => terminal.insert_history(lines),
                None => Ok(()),
            });
    }

    /// The Screen for the published Session and the state the Runtime owns.
    fn screen(&self) -> Screen {
        self.ui
            .borrow()
            .select(|ui| miso_ui_store::screen::current(&self.agent.borrow(), ui))
    }

    /// Runs the shown-prompt step, derives who has the keys and gives them the keyboard if they
    /// do not have it already. The one place the keyboard moves. `reassert` gives it again even
    /// then. It also has the Composer show the draft of the Viewed Agent the Screen names, so
    /// that every event and frame leaves the Composer, the Mode Line and the pickers on one draft.
    /// The Agent List's keys go to the Composer, which gives them to the list.
    fn focus_keys(&mut self, reassert: bool) {
        let reassert = steps::shown_prompt(&self.agent, &self.ui) || reassert;
        let screen = self.screen();
        // A list that is hidden gives up the keys it asked for, so it does not take them back
        // when it shows again.
        if screen.agent_list == AgentList::Hidden && self.ui.borrow().select(list_cursor).is_some()
        {
            self.ui.borrow_mut().dispatch(UiAction::BlurList);
        }
        // A Subagent the root no longer lists is not viewed: the keys act on main, so main shows.
        // Scrollback Mode, which is frozen, shows main without this.
        if screen.base == Base::Root
            && !self.writes_scrollback()
            && self.ui.borrow().select(inspected).is_some()
        {
            self.ui.borrow_mut().dispatch(UiAction::Inspect(None));
        }
        self.composer_store.borrow_mut().view(screen.viewed());
        let target = match screen.keys {
            Keys::Prompt(kind) => app::prompt_id(kind),
            Keys::Picker => Id::Picker,
            Keys::Permissions => Id::Permissions,
            Keys::Composer | Keys::AgentList | Keys::Transcript => Id::Composer,
        };
        if reassert || self.app.focus() != Some(&target) {
            let _ = self.app.active(&target);
        }
    }

    /// The mounted Component with this `id`, as its concrete type.
    fn component_mut<C: 'static>(&mut self, id: Id) -> Option<&mut C> {
        app::component_mut(&mut self.app, id)
    }

    fn read_phase(&self) -> usize {
        let elapsed = self.now().saturating_duration_since(self.animation_start);
        (elapsed.as_millis() / PHASE_PERIOD.as_millis()) as usize
    }

    /// One polled event: its messages, then the probe and the keyboard once. A key may have
    /// written a summary (Ctrl-C) without sending a message, and a no-message event may still
    /// have moved the Screen.
    fn handle_event(&mut self, _messages: Vec<UiMsg>) {
        self.probe_when_work_ends();
        self.focus_keys(false);
    }

    pub(crate) fn run(&mut self) -> io::Result<()> {
        let result = self.run_loop();
        let restore_result = self.restore_terminal();
        // With the shell given back, a finished copy gets its moment to reach the system.
        drop(self.clipboard.borrow_mut().take());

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

    /// The root Session `miso --resume` can reopen: None while it has no turns, as it then has
    /// no Session Log.
    pub(crate) fn resumable_session(&mut self) -> Option<ResumableSession> {
        let mut agent = self.agent.borrow_mut();
        agent.pin_root();
        agent.root().and_then(ResumableSession::of)
    }

    /// The banner's header with the selection in force at quit, for the exit summary, fitted to the
    /// terminal as it is then.
    pub(crate) fn exit_header(&mut self) -> Vec<ratatui::text::Line<'static>> {
        self.read_terminal_size();
        self.agent.borrow_mut().pin_root();
        let metadata = &self.selection_metadata;
        let (provider, model) = match self.root() {
            Some(root) => {
                let model = &root.settings().model;
                let name = miso_ui_views::picker_model_name(model);
                (model.provider().to_string(), name)
            }
            None => (
                metadata.provider_profile.clone(),
                metadata.current_model.clone(),
            ),
        };
        let ui = self.ui.borrow();
        banner::header(
            &provider,
            &model,
            &metadata.current_working_directory,
            ui.select(active_theme).as_str(),
            &sandbox_notice(&metadata.sandbox),
            &ui.select(miso_ui_views::theme),
            ui.select(terminal_size).0,
        )
    }

    /// What quitting prints ahead of the exit summary: with `flush_on_exit` on, main's whole
    /// transcript as Fullscreen Mode lays it out. Empty otherwise, and for a root with no turns,
    /// which leaves nothing behind.
    pub(crate) fn exit_transcript(&mut self) -> Vec<ratatui::text::Line<'static>> {
        if self.writes_scrollback() {
            return Vec::new();
        }
        self.read_terminal_size();
        self.agent.borrow_mut().pin_root();
        let flushes = self.root().is_some_and(|root| {
            let config = root.live().config();
            !root.is_root_without_turns() && config.is_some_and(|config| config.saved.flush_on_exit)
        });
        if !flushes {
            return Vec::new();
        }
        self.component_mut::<Transcript>(Id::Transcript)
            .map(Transcript::exit_rows)
            .unwrap_or_default()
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

    /// One event's messages: draw if one is the frame Tick, else apply them. Every event
    /// queued before the Tick is handled first, so a burst costs one draw, not one per event.
    ///
    /// The frame clock sends a Tick every `FRAME_INTERVAL` whether or not the last was consumed,
    /// so frames slower than that leave Ticks queued, interleaved with keys. A Tick dispatched
    /// less than a sixteenth of the interval (0.5 ms) after the last Tick's frame finished is
    /// merged into that frame: a backlog then drains at dispatch speed and the keys queued in it
    /// are handled promptly, while a draw of up to 7.8 ms still leaves the next Tick to draw.
    fn frame_or_wake(&mut self, messages: Vec<UiMsg>) -> io::Result<()> {
        let frame = messages.contains(&UiMsg::Tick) && self.tick_frame_due();
        if frame {
            // The frame does what `handle_event` would, after it reads the Agent.
            self.draw_frame()?;
            // Read after the draw, so the Ticks that queued while it ran are merged into it.
            self.last_tick_frame = Some(self.now());
            self.keep_awake();
        } else {
            self.handle_event(messages);
        }
        Ok(())
    }

    /// Keeps the frame clock at full rate after a frame that changed the screen, or with a search
    /// that runs on each Tick whether or not the screen shows it.
    fn keep_awake(&mut self) {
        let changed = self
            .terminal
            .as_mut()
            .is_some_and(MisoTerminal::take_screen_changed);
        let searching = self
            .component_mut::<Transcript>(Id::Transcript)
            .is_some_and(|transcript| transcript.is_searching());
        if changed || searching {
            self.frame_busy.mark();
        }
    }

    /// Whether a frame Tick draws: the first always, later ones unless they queued behind the last.
    fn tick_frame_due(&self) -> bool {
        self.last_tick_frame
            .is_none_or(|last| self.now().saturating_duration_since(last) >= FRAME_INTERVAL / 16)
    }

    /// Puts the startup banner first: in scrollback, or over main's Transcript.
    fn insert_startup_banner_once(&mut self) {
        if std::mem::replace(&mut self.startup_banner_inserted, true) {
            return;
        }

        let lines = self.startup_banner();
        if !self.writes_scrollback() {
            if let Some(transcript) = self.component_mut::<Transcript>(Id::Transcript) {
                transcript.set_banner(lines);
            }
        } else if let Some(terminal) = self.terminal.as_mut()
            && let Err(err) = terminal.insert_history(lines)
        {
            tracing::warn!(error = %err, "failed to insert startup banner into terminal history");
        }
    }

    fn startup_banner(&self) -> Vec<ratatui::text::Line<'static>> {
        // Fullscreen Mode clips the rows to the width of each draw.
        let width = if self.writes_scrollback() {
            self.ui.borrow().select(terminal_size).0
        } else {
            u16::MAX
        };
        let metadata = &self.selection_metadata;
        let warnings: Vec<BannerWarning<'_>> = metadata
            .load_warnings
            .iter()
            .map(|warning| BannerWarning {
                kind: warning.kind,
                path: &warning.path,
                message: &warning.message,
            })
            .collect();
        banner::lines(
            &metadata.provider_profile,
            &metadata.current_model,
            &metadata.current_working_directory,
            &metadata.current_theme,
            &metadata.skills,
            &banner::BannerProps {
                warnings: &warnings,
                sandbox: sandbox_notice(&metadata.sandbox),
                untrustable: metadata.root_is_untrustable(),
                width,
            },
            &self.ui.borrow().select(miso_ui_views::theme),
        )
    }

    /// Every step runs, whatever an earlier one did; the first error is returned.
    fn restore_terminal(&mut self) -> io::Result<()> {
        self.ui.borrow_mut().dispatch(UiAction::Inspect(None));
        let inspection = match self.terminal.as_mut() {
            Some(terminal) => terminal.set_inspection(false),
            None => Ok(()),
        };
        self.flush_stable_uncommitted_lines();
        if self.reported.is_some() {
            self.send_status(ProgramStatus::Clear);
        }
        let restored = match self.terminal.as_mut() {
            Some(terminal) => terminal.restore(),
            None => Ok(()),
        };

        inspection.and(restored)
    }

    fn flush_stable_uncommitted_lines(&mut self) {
        if !self.writes_scrollback() {
            return;
        }
        let Some(session) = self.root() else {
            return;
        };

        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        self.stream
            .borrow_mut()
            .flush_stable(&session, |lines| terminal.insert_history(lines));
    }

    /// Draws one frame; it changes nothing on the Runtime, only a component's own state (a clamped
    /// scroll).
    fn view(&mut self) -> io::Result<()> {
        let screen = self.screen();
        let size = self.ui.borrow().select(terminal_size);
        let mode = self.ui.borrow().select(display_mode);
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        app::view(&mut self.app, terminal, &screen, size, mode)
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
}

/// The Sandbox state as the banner draws it.
fn sandbox_notice(status: &SandboxStatus) -> SandboxNotice<'_> {
    match status {
        SandboxStatus::On(SandboxBackend::Seatbelt) => SandboxNotice::On("seatbelt"),
        SandboxStatus::On(SandboxBackend::Bubblewrap) => SandboxNotice::On("bubblewrap"),
        SandboxStatus::Unavailable(reason) => SandboxNotice::Unavailable(reason),
        SandboxStatus::Off => SandboxNotice::Off,
    }
}

#[cfg(test)]
mod tests;
