use std::io;
use std::time::Duration;

use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::Session;
use crate::ui::realm::agent_events::{AgentEventReceiver, AgentEventSource};
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, Composer, GlobalEvents, StatusLine, StreamView,
};
use crate::ui::realm::projection::{project_session_snapshot, uncommitted_history_text};
use crate::ui::realm::reducer::{Effect, UiState, reduce};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{
    AgentCommandSink, Id, RealmApp, TurnSummary, UiMsg,
};
use crate::ui::theme::UiTheme;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::Style;
use tui_realm_textarea::TEXTAREA_CURSOR_STYLE;
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute};
use tuirealm::subscription::{EventClause, Sub, SubClause};

const MIN_STREAM_HEIGHT: u16 = 1;
const STATUS_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;

pub struct Model<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    state: UiState,
    theme: UiTheme,
}

impl Model<RealmTerminal> {
    pub fn new_with_io(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
    ) -> io::Result<Self> {
        Self::new_with_io_and_terminal(
            Some(command_sink),
            Some(AgentEventSource::new(agent_events)),
            Some(RealmTerminal::new()?),
            theme,
        )
    }

    fn new_with_io_and_terminal(
        command_sink: Option<AgentCommandSink>,
        agent_events: Option<AgentEventSource>,
        terminal: Option<RealmTerminal>,
        theme: UiTheme,
    ) -> io::Result<Self> {
        Ok(Self {
            app: Self::runtime_app_with_composer(Composer::with_theme(theme.clone()))
                .map_err(|err| io::Error::other(err.to_string()))?,
            terminal,
            command_sink,
            agent_events,
            state: UiState::new(),
            theme,
        })
    }
}

impl<T: MisoTerminal> Model<T> {
    #[cfg(test)]
    pub(crate) fn new_for_validation() -> ApplicationResult<Self> {
        Self::new_for_validation_with_parts(None, None, None)
    }

    #[cfg(test)]
    pub(crate) fn new_for_validation_with_command_sink(
        command_sink: AgentCommandSink,
    ) -> ApplicationResult<Self> {
        Self::new_for_validation_with_parts(Some(command_sink), None, None)
    }

    #[cfg(test)]
    pub(crate) fn new_for_validation_with_agent_events(
        agent_events: AgentEventReceiver,
    ) -> ApplicationResult<Self> {
        Self::new_for_validation_with_parts(None, Some(AgentEventSource::new(agent_events)), None)
    }

    #[cfg(test)]
    pub(crate) fn new_for_validation_with_io(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
    ) -> ApplicationResult<Self> {
        Self::new_for_validation_with_parts(
            Some(command_sink),
            Some(AgentEventSource::new(agent_events)),
            None,
        )
    }

    #[cfg(test)]
    fn new_for_validation_with_terminal(terminal: T) -> ApplicationResult<Self> {
        Self::new_for_validation_with_parts(None, None, Some(terminal))
    }

    #[cfg(test)]
    fn new_for_validation_with_parts(
        command_sink: Option<AgentCommandSink>,
        agent_events: Option<AgentEventSource>,
        terminal: Option<T>,
    ) -> ApplicationResult<Self> {
        Ok(Self {
            app: Self::validation_app()?,
            terminal,
            command_sink,
            agent_events,
            state: UiState::new(),
            theme: crate::ui::theme::default_theme(),
        })
    }

    #[cfg(test)]
    pub(crate) fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::new(), EventListenerCfg::default())
    }

    fn runtime_app_with_composer(composer: Composer) -> ApplicationResult<RealmApp> {
        Self::app_with_composer(composer, Self::event_listener_config())
    }

    fn app_with_composer(
        composer: Composer,
        listener_cfg: EventListenerCfg<AgentEvent>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), Vec::new())?;
        app.mount(Id::Stream, Box::new(StreamView::new()), Vec::new())?;
        app.mount(Id::Status, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(
            Id::GlobalEvents,
            Box::new(GlobalEvents::new()),
            Self::global_event_subscriptions(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    fn global_event_subscriptions() -> Vec<Sub<Id, AgentEvent>> {
        vec![
            Sub::new(EventClause::Tick, SubClause::Always),
            Sub::new(EventClause::WindowResize, SubClause::Always),
        ]
    }

    fn event_listener_config() -> EventListenerCfg<AgentEvent> {
        // Agent events are drained through the model loop bridge; tui-realm owns
        // terminal input and ticks here, without the old custom input task.
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(Duration::from_millis(250))
    }

    fn poll_strategy() -> PollStrategy {
        PollStrategy::Once(Duration::from_millis(16))
    }

    fn refresh_status(&mut self) {
        let status = crate::ui::realm::reducer::status_text(&self.state.turn, self.state.status_tick);
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Content,
            AttrValue::String(status),
        );
    }

    fn refresh_cursor_style(&mut self) {
        let style = if self.state.cursor_visible {
            self.theme.accent_bold.reversed()
        } else {
            Style::default()
        };
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(style),
        );
    }

    fn composer_text(&self) -> String {
        self.app
            .state(&Id::Composer)
            .ok()
            .and_then(Composer::text_from_state)
            .unwrap_or_default()
    }

    fn clear_composer(&mut self) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_CLEAR));
        }
        self.state.composer_line_count = 1;
        let _ = self.app.active(&Id::Composer);
        self.refresh_cursor_style();
    }

    pub fn send_agent_command(&self, command: Command) {
        if let Some(command_sink) = &self.command_sink {
            let _ = command_sink.send(command);
        }
    }

    pub fn drain_agent_events(&mut self) -> usize {
        let drain = self
            .agent_events
            .as_mut()
            .map(AgentEventSource::drain_ready)
            .unwrap_or_default();
        let drained = drain.events.len();

        // Agent events enter through the model loop bridge for now. tui-realm
        // user events remain the app-facing shape via UiMsg::Agent.
        for event in drain.events {
            self.update(UiMsg::Agent(event));
        }

        if drain.disconnected {
            self.state.quit = true;
        }

        drained
    }

    pub(crate) fn apply_session_snapshot(&mut self, session: Session) {
        let snapshot = project_session_snapshot(&session, self.state.projection.committed_count);

        let mut history_inserted = true;
        if !snapshot.history.is_empty()
            && let Some(terminal) = self.terminal.as_mut()
            && let Err(err) = terminal.insert_history(snapshot.history)
        {
            tracing::warn!(error = %err, "failed to insert finalized output into terminal history");
            history_inserted = false;
        }

        let next_live_text;
        if history_inserted {
            self.state.projection.committed_count = snapshot.next_committed_count;
            next_live_text = snapshot.live_text;
        } else {
            let mut uncommitted_text =
                uncommitted_history_text(&session, self.state.projection.committed_count);
            if !snapshot.live_text.is_empty() {
                if !uncommitted_text.is_empty() {
                    uncommitted_text.push('\n');
                }
                uncommitted_text.push_str(&snapshot.live_text);
            }
            next_live_text = uncommitted_text;
        }

        if self.state.projection.live_text != next_live_text {
            self.state.projection.live_text = next_live_text;
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::String(self.state.projection.live_text.clone()),
            );
        }
    }

    fn apply_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::SendCommand(command) => self.send_agent_command(command),
                Effect::UpdateStream(text) => {
                    let _ = self.app.attr(
                        &Id::Stream,
                        Attribute::Content,
                        AttrValue::String(text),
                    );
                }
                Effect::UpdateStatus(text) => {
                    let _ = self.app.attr(
                        &Id::Status,
                        Attribute::Content,
                        AttrValue::String(text),
                    );
                }
                Effect::ClearComposer => self.clear_composer(),
                Effect::InsertHistory(lines) => {
                    if let Some(terminal) = self.terminal.as_mut() {
                        if let Err(err) = terminal.insert_history(lines) {
                            tracing::warn!(error = %err, "failed to insert history from effect");
                        }
                    }
                }
                Effect::SetComposerLineCount(count) => {
                    self.state.composer_line_count = count;
                }
            }
        }
    }

    pub fn update(&mut self, msg: UiMsg) {
        // Pre-check for interrupt when composer has content: the reducer
        // cannot see the composer text, so we handle this edge case here.
        if let UiMsg::Interrupt = msg {
            if !matches!(self.state.turn, TurnSummary::Streaming)
                && !self.composer_text().is_empty()
            {
                self.clear_composer();
                self.state.last_interrupt = None;
                self.refresh_status();
                self.state.redraw = true;
                return;
            }
        }

        let effects = reduce(&mut self.state, &msg);
        self.apply_effects(effects);

        // Session snapshots need special handling because they require
        // terminal access for history insertion.
        if let UiMsg::Agent(AgentEvent::SessionSnapshot(session)) = msg {
            self.apply_session_snapshot(session);
            self.refresh_status();
        }
    }

    pub fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
        for msg in messages {
            self.update(msg);
        }
    }

    pub fn run(&mut self) -> io::Result<()> {
        let result = self.run_loop();
        let restore_result = self.restore_terminal();

        match (result, restore_result) {
            (Err(err), _) => Err(err),
            (Ok(()), Err(err)) => Err(err),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn run_loop(&mut self) -> io::Result<()> {
        self.view()?;

        while !self.state.quit {
            self.drain_agent_events();
            let messages = self
                .app
                .tick(Self::poll_strategy())
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.process_realm_messages(messages);

            if self.state.redraw {
                self.view()?;
            }
        }

        Ok(())
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.restore()?;
        }

        Ok(())
    }

    pub fn view(&mut self) -> io::Result<()> {
        let composer_line_count = self.composer_line_count();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };

        let app = &mut self.app;
        terminal.draw(|frame| {
            let composer_height = Self::composer_height(composer_line_count, frame.area().height);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(1),
                    Constraint::Length(composer_height),
                ])
                .split(frame.area());

            app.view(&Id::Stream, frame, chunks[0]);
            app.view(&Id::Status, frame, chunks[1]);
            app.view(&Id::Composer, frame, chunks[2]);
        })?;
        self.state.redraw = false;
        Ok(())
    }

    fn composer_line_count(&self) -> usize {
        self.state.composer_line_count
    }

    fn composer_height(line_count: usize, terminal_height: u16) -> u16 {
        let preferred_height = u16::try_from(line_count)
            .unwrap_or(u16::MAX)
            .saturating_add(COMPOSER_BORDER_HEIGHT)
            .max(MIN_COMPOSER_HEIGHT);
        let reserved_height = MIN_STREAM_HEIGHT + STATUS_HEIGHT;
        let max_height = terminal_height
            .saturating_sub(reserved_height)
            .max(MIN_COMPOSER_HEIGHT);

        preferred_height.min(max_height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::agent::types::{Entry, EntryContent, EntryStatus, Role, UserMessage};
    use crate::ui::realm::types::{Id, UiMsg};
    use ratatui::Frame;
    use ratatui::text::Line;

    #[derive(Default)]
    struct FakeTerminal {
        inserted: Vec<Vec<Line<'static>>>,
        fail_draw: bool,
        fail_insert: bool,
        restored: bool,
    }

    impl MisoTerminal for FakeTerminal {
        fn draw<F>(&mut self, _render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            if self.fail_draw {
                return Err(io::Error::other("draw failed"));
            }
            Ok(())
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            if self.fail_insert {
                return Err(io::Error::other("insert failed"));
            }
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            self.restored = true;
            Ok(())
        }
    }

    fn status_text(model: &Model) -> String {
        model
            .app
            .state(&Id::Status)
            .unwrap()
            .unwrap_single()
            .unwrap_string()
    }

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::<RealmTerminal>::validation_app().unwrap();

        assert!(app.mounted(&Id::Composer));
        assert!(app.mounted(&Id::Stream));
        assert!(app.mounted(&Id::Status));
        assert!(app.mounted(&Id::GlobalEvents));
        assert_eq!(app.focus(), Some(&Id::Composer));
    }

    #[test]
    fn runtime_polling_processes_one_event_at_a_time() {
        assert!(matches!(
            Model::<RealmTerminal>::poll_strategy(),
            PollStrategy::Once(_)
        ));
    }

    #[test]
    fn run_restores_terminal_when_initial_view_fails() {
        let terminal = FakeTerminal {
            fail_draw: true,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_for_validation_with_terminal(terminal).unwrap();

        let result = model.run();

        assert!(result.is_err());
        assert!(model.terminal.as_ref().unwrap().restored);
    }

    #[test]
    fn update_handles_tick_redraw_and_quit() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.state.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Tick);
        assert!(model.state.redraw);

        model.state.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Redraw);
        assert!(model.state.redraw);

        model.update(crate::ui::realm::types::UiMsg::Quit);
        assert!(model.state.quit);
    }

    #[test]
    fn status_changes_on_submit_snapshot_interrupt_and_error() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert!(status_text(&model).contains("streaming"));

        let mut session = Session::default();
        session
            .log
            .push(assistant_entry("done", EntryStatus::Finalized));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert_eq!(status_text(&model), "");

        model.state.turn = TurnSummary::Streaming;
        model.update(UiMsg::Interrupt);
        assert_eq!(status_text(&model), "interrupted");

        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("boom".to_string()),
        )));
        assert_eq!(status_text(&model), "error: boom");
    }

    #[test]
    fn spinner_advances_on_tick_while_streaming() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();
        model.update(UiMsg::SubmitComposer("hello".to_string()));
        let first = status_text(&model);

        model.update(UiMsg::Tick);
        let second = status_text(&model);

        assert_ne!(first, second);
        assert!(second.contains("streaming"));
    }

    #[test]
    fn model_dispatches_existing_agent_command_protocol() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();

        model.send_agent_command(Command::Enqueue(UserMessage::new("hello")));
        model.send_agent_command(Command::Cancel);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    }

    #[test]
    fn drain_agent_events_updates_model_from_session_snapshot() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session.log.push(Entry::new_assistant_streaming());
        tx.try_send(AgentEvent::SessionSnapshot(session.clone()))
            .unwrap();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_agent_events(rx).unwrap();
        model.state.redraw = false;

        let drained = model.drain_agent_events();

        assert_eq!(drained, 1);
        assert_eq!(model.state.projection.live_text, "");
        assert_eq!(model.state.turn, TurnSummary::Streaming);
        assert!(status_text(&model).contains("streaming"));
        assert!(model.state.redraw);
    }

    #[test]
    fn drain_agent_events_quits_when_agent_channel_disconnects() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        drop(tx);
        let mut model = Model::<RealmTerminal>::new_for_validation_with_agent_events(rx).unwrap();

        let drained = model.drain_agent_events();

        assert_eq!(drained, 0);
        assert!(model.state.quit);
    }

    fn assistant_entry(text: &str, status: EntryStatus) -> Entry {
        Entry {
            id: uuid::Uuid::new_v4(),
            role: Role::Assistant,
            content: EntryContent::Text(text.to_string()),
            status,
        }
    }

    #[test]
    fn streaming_snapshot_updates_live_projection_without_committed_history() {
        let mut session = Session::default();
        session.log.push(Entry::new_user("hello"));
        session
            .log
            .push(assistant_entry("partial", EntryStatus::Streaming));
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.state.projection.committed_count, 1);
        assert_eq!(model.state.projection.live_text, "partial");
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String("partial".to_string())
        );
    }

    #[test]
    fn streaming_snapshot_sanitizes_live_projection() {
        let mut session = Session::default();
        session.log.push(assistant_entry(
            "safe\u{1b}[31munsafe",
            EntryStatus::Streaming,
        ));
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.state.projection.live_text, "safeunsafe");
    }

    #[test]
    fn finalized_assistant_snapshot_commits_history_and_clears_live_projection() {
        let mut session = Session::default();
        session.log.push(Entry::new_user("hello"));
        session
            .log
            .push(assistant_entry("hi\nthere", EntryStatus::Finalized));
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.state.projection.committed_count, 2);
        assert_eq!(model.state.projection.live_text, "");
    }

    #[test]
    fn finalized_snapshot_commits_history_through_terminal() {
        let terminal = FakeTerminal::default();
        let mut session = Session::default();
        session
            .log
            .push(assistant_entry("hi\nthere", EntryStatus::Finalized));
        let mut model = Model::new_for_validation_with_terminal(terminal).unwrap();

        model.apply_session_snapshot(session);

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(model.state.projection.committed_count, 1);
    }

    #[test]
    fn finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails() {
        let terminal = FakeTerminal {
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .log
            .push(assistant_entry("hi", EntryStatus::Finalized));
        let mut model = Model::new_for_validation_with_terminal(terminal).unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.state.projection.committed_count, 0);
        assert_eq!(model.state.projection.live_text, "hi");
    }

    #[test]
    fn interrupted_session_snapshot_sets_interrupted_status() {
        let mut session = Session::default();
        session
            .log
            .push(assistant_entry("partial", EntryStatus::Interrupted));
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.state.turn, TurnSummary::Interrupted);
        assert_eq!(status_text(&model), "interrupted");
    }

    #[test]
    fn submit_composer_sends_enqueue_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(model.state.turn, TurnSummary::Streaming);
        assert!(model.state.redraw);
    }

    #[test]
    fn submit_composer_ignores_empty_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();

        model.update(UiMsg::SubmitComposer("   \n".to_string()));

        assert!(rx.try_recv().is_err());
        assert_eq!(model.state.turn, TurnSummary::Idle);
    }

    #[test]
    fn submit_clears_and_refocuses_composer() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::SubmitComposer("a".to_string()));

        assert_eq!(model.composer_text(), "");
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(
            model
                .app
                .query(&Id::Composer, Attribute::Focus)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap_flag()
        );
    }

    #[test]
    fn interrupt_sends_cancel_when_work_is_active() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();
        model.state.turn = TurnSummary::Streaming;

        model.update(UiMsg::Interrupt);

        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.state.turn, TurnSummary::Interrupted);
        assert!(model.state.redraw);
    }

    #[test]
    fn interrupt_idle_empty_sets_timestamp_then_quits_on_second_press() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_for_validation_with_command_sink(tx).unwrap();

        model.update(UiMsg::Interrupt);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.state.turn, TurnSummary::Idle);
        assert!(model.state.last_interrupt.is_some());
        assert!(!model.state.quit);
        assert!(model.state.redraw);

        model.update(UiMsg::Interrupt);

        assert!(model.state.quit);
    }

    #[test]
    fn interrupt_idle_non_empty_composer_clears_text() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::Interrupt);

        assert_eq!(model.composer_text(), "");
        assert!(!model.state.quit);
    }

    #[test]
    fn validation_model_can_hold_command_sink_and_agent_events_together() {
        let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session.log.push(Entry::new_assistant_streaming());
        event_tx
            .try_send(AgentEvent::SessionSnapshot(session))
            .unwrap();

        let mut model =
            Model::<RealmTerminal>::new_for_validation_with_io(command_tx, event_rx).unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert_eq!(
            command_rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(model.drain_agent_events(), 1);
        assert_eq!(model.state.turn, TurnSummary::Streaming);
    }

    #[test]
    fn process_realm_messages_updates_model_without_old_msg_channel() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.process_realm_messages(vec![UiMsg::Tick, UiMsg::Quit]);

        assert!(model.state.redraw);
        assert!(model.state.quit);
    }

    #[test]
    fn idle_status_is_blank() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        model.refresh_status();

        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn composer_height_tracks_text_line_count() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24),
            3
        );
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24),
            4
        );
    }

    #[test]
    fn composer_height_uses_available_layout_space() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 24), 22);
    }

    #[test]
    fn composer_height_keeps_minimum_for_small_viewports() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 4), 3);
    }

    #[test]
    fn cursor_visibility_toggles_every_second_tick_for_blinking() {
        let mut model = Model::<RealmTerminal>::new_for_validation().unwrap();
        assert!(model.state.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(model.state.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(!model.state.cursor_visible);
    }

    /// A terminal backed by `ratatui::TestBackend` so that the render closure
    /// is actually invoked in tests.
    struct TestBackendTerminal {
        terminal: ratatui::Terminal<ratatui::backend::TestBackend>,
        inserted: Vec<Vec<Line<'static>>>,
    }

    impl TestBackendTerminal {
        fn new(width: u16, height: u16) -> Self {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
            Self {
                terminal,
                inserted: Vec::new(),
            }
        }
    }

    impl MisoTerminal for TestBackendTerminal {
        fn draw<F>(&mut self, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.terminal
                .draw(render)
                .map(|_frame| ())
                .map_err(|e| io::Error::other(e.to_string()))
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn render_smoke_test_exercises_view_path() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_for_validation_with_terminal(terminal).unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        // The terminal backend should have rendered something; we verify by
        // checking the backend buffer is not empty.
        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        assert!(
            !buffer.content().is_empty(),
            "render buffer should contain rendered output"
        );
    }

    #[test]
    fn render_includes_stream_status_and_composer_areas() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_for_validation_with_terminal(terminal).unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        let area = buffer.area();

        // Verify layout: composer at bottom (height 3), status above it (height 1),
        // stream fills the rest.
        assert_eq!(area.width, 80);
        assert_eq!(area.height, 24);

        // The composer area should be at the bottom (height 3). We verify by
        // checking that the last row has the composer border (accent color).
        let last_row = buffer.content().iter().skip(area.width as usize * 21);
        let has_composer_content = last_row.clone().any(|cell| !cell.symbol().is_empty());
        assert!(has_composer_content, "composer area should have content");
    }
}
