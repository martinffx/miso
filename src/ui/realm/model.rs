use std::io;

use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::UserMessage;
use crate::agent::types::{EntryContent, EntryStatus, Role, Session};
use crate::ui::realm::agent_events::{AgentEventReceiver, AgentEventSource};
use crate::ui::realm::components::{Composer, StatusPlaceholder, StreamView};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{
    AgentCommandSink, Id, RealmApp, RenderProjection, TurnSummary, UiMsg,
};
use crate::ui::theme::use_theme;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::text::Line;
use tuirealm::application::{Application, ApplicationResult};
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute};

pub struct Model {
    pub app: RealmApp,
    pub terminal: Option<RealmTerminal>,
    pub command_sink: Option<AgentCommandSink>,
    pub agent_events: Option<AgentEventSource>,
    pub projection: RenderProjection,
    pub turn: TurnSummary,
    pub quit: bool,
    pub redraw: bool,
}

impl Model {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            app: Self::app_with_composer(Composer::with_theme(use_theme().clone()))
                .map_err(|err| io::Error::other(err.to_string()))?,
            terminal: Some(RealmTerminal::new()?),
            command_sink: None,
            agent_events: None,
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            quit: false,
            redraw: true,
        })
    }

    pub fn new_for_validation() -> ApplicationResult<Self> {
        Ok(Self {
            app: Self::validation_app()?,
            terminal: None,
            command_sink: None,
            agent_events: None,
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            quit: false,
            redraw: true,
        })
    }

    pub fn new_for_validation_with_command_sink(
        command_sink: AgentCommandSink,
    ) -> ApplicationResult<Self> {
        Ok(Self {
            app: Self::validation_app()?,
            terminal: None,
            command_sink: Some(command_sink),
            agent_events: None,
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            quit: false,
            redraw: true,
        })
    }

    pub fn new_for_validation_with_agent_events(
        agent_events: AgentEventReceiver,
    ) -> ApplicationResult<Self> {
        Ok(Self {
            app: Self::validation_app()?,
            terminal: None,
            command_sink: None,
            agent_events: Some(AgentEventSource::new(agent_events)),
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            quit: false,
            redraw: true,
        })
    }

    pub fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::new())
    }

    fn app_with_composer(composer: Composer) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(EventListenerCfg::default());
        app.mount(Id::Composer, Box::new(composer), Vec::new())?;
        app.mount(Id::Stream, Box::new(StreamView::new()), Vec::new())?;
        // Reserved for future agent protocol-v2 approval requests. This stays
        // inert until the agent protocol owns approval decision commands.
        app.mount(
            Id::Approval,
            Box::new(StatusPlaceholder::new("approval reserved")),
            Vec::new(),
        )?;
        app.mount(
            Id::Status,
            Box::new(StatusPlaceholder::new("idle")),
            Vec::new(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    pub fn send_agent_command(&self, command: Command) {
        if let Some(command_sink) = &self.command_sink {
            let _ = command_sink.send(command);
        }
    }

    pub fn drain_agent_events(&mut self) -> usize {
        let events = self
            .agent_events
            .as_mut()
            .map(AgentEventSource::drain_ready)
            .unwrap_or_default();
        let drained = events.len();

        // Agent events enter through the model loop bridge for now. tui-realm
        // user events remain the app-facing shape via UiMsg::Agent.
        for event in events {
            self.update(UiMsg::Agent(event));
        }

        drained
    }

    pub fn apply_session_snapshot(&mut self, session: Session) -> Vec<Line<'static>> {
        if self.projection.committed_count > session.log.len() {
            self.projection.committed_count = 0;
        }

        let mut history = Vec::new();
        let mut next_committed_count = self.projection.committed_count;
        self.projection.live_text.clear();
        self.projection.live_status = None;

        while let Some(entry) = session.log.get(next_committed_count) {
            if entry.status == EntryStatus::Streaming {
                if entry.role == Role::Assistant {
                    let EntryContent::Text(text) = &entry.content;
                    self.projection.live_text = text.clone();
                    self.projection.live_status = Some(entry.status);
                }
                break;
            }

            if entry.role == Role::Assistant {
                let EntryContent::Text(text) = &entry.content;
                if !text.is_empty() {
                    history.extend(text.split('\n').map(|line| Line::from(line.to_string())));
                }
            }

            next_committed_count += 1;
        }

        let mut history_inserted = true;
        if !history.is_empty() {
            if let Some(terminal) = self.terminal.as_mut() {
                history_inserted = terminal.insert_history(history.clone()).is_ok();
            }
        }

        if history_inserted {
            self.projection.committed_count = next_committed_count;
        }

        let _ = self.app.attr(
            &Id::Stream,
            Attribute::Content,
            AttrValue::String(self.projection.live_text.clone()),
        );

        history
    }

    pub fn update(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::SubmitComposer(text) => {
                self.send_agent_command(Command::Enqueue(UserMessage::new(text)));
                self.turn = TurnSummary::Streaming;
                self.redraw = true;
            }
            UiMsg::ComposerChanged | UiMsg::Tick | UiMsg::Redraw => {
                self.redraw = true;
            }
            UiMsg::Interrupt => {
                if matches!(self.turn, TurnSummary::Streaming) {
                    self.send_agent_command(Command::Cancel);
                }
                self.turn = TurnSummary::Idle;
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
                self.turn = if session.is_in_flight() {
                    TurnSummary::Streaming
                } else {
                    TurnSummary::Idle
                };
                let _ = self.apply_session_snapshot(session);
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::Error(err)) => {
                self.turn = TurnSummary::Error(err.to_string());
                self.redraw = true;
            }
            UiMsg::Quit => {
                self.quit = true;
            }
        }
    }

    pub fn view(&mut self) -> io::Result<()> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };

        let app = &mut self.app;
        terminal.draw(|frame| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(1),
                    Constraint::Length(3),
                ])
                .split(frame.area());

            app.view(&Id::Stream, frame, chunks[0]);
            app.view(&Id::Status, frame, chunks[1]);
            app.view(&Id::Composer, frame, chunks[2]);
        })?;
        self.redraw = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::agent::types::{Entry, EntryContent, EntryStatus, Role, UserMessage};
    use crate::ui::realm::types::{Id, UiMsg};

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::validation_app().unwrap();

        assert!(app.mounted(&Id::Composer));
        assert!(app.mounted(&Id::Stream));
        assert!(app.mounted(&Id::Approval));
        assert!(app.mounted(&Id::Status));
        assert_eq!(app.focus(), Some(&Id::Composer));
    }

    #[test]
    fn update_handles_tick_redraw_and_quit() {
        let mut model = Model::new_for_validation().unwrap();

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Tick);
        assert!(model.redraw);

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Redraw);
        assert!(model.redraw);

        model.update(crate::ui::realm::types::UiMsg::Quit);
        assert!(model.quit);
    }

    #[test]
    fn model_dispatches_existing_agent_command_protocol() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let model = Model::new_for_validation_with_command_sink(tx).unwrap();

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
        let mut model = Model::new_for_validation_with_agent_events(rx).unwrap();
        model.redraw = false;

        let drained = model.drain_agent_events();

        assert_eq!(drained, 1);
        assert_eq!(model.projection.live_text, "");
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert!(model.redraw);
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
        let mut model = Model::new_for_validation().unwrap();

        let history = model.apply_session_snapshot(session);

        assert!(history.is_empty());
        assert_eq!(model.projection.committed_count, 1);
        assert_eq!(model.projection.live_text, "partial");
        assert_eq!(model.projection.live_status, Some(EntryStatus::Streaming));
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String("partial".to_string())
        );
    }

    #[test]
    fn finalized_assistant_snapshot_returns_history_and_clears_live_projection() {
        let mut session = Session::default();
        session.log.push(Entry::new_user("hello"));
        session
            .log
            .push(assistant_entry("hi\nthere", EntryStatus::Finalized));
        let mut model = Model::new_for_validation().unwrap();

        let history = model.apply_session_snapshot(session);

        assert_eq!(history.len(), 2);
        assert_eq!(model.projection.committed_count, 2);
        assert_eq!(model.projection.live_text, "");
        assert_eq!(model.projection.live_status, None);
    }

    #[test]
    fn submit_composer_sends_enqueue_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_for_validation_with_command_sink(tx).unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert!(model.redraw);
    }

    #[test]
    fn interrupt_sends_cancel_when_work_is_active() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_for_validation_with_command_sink(tx).unwrap();
        model.turn = TurnSummary::Streaming;

        model.update(UiMsg::Interrupt);

        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.turn, TurnSummary::Idle);
        assert!(model.redraw);
    }

    #[test]
    fn interrupt_does_not_send_cancel_when_idle() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_for_validation_with_command_sink(tx).unwrap();

        model.update(UiMsg::Interrupt);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.turn, TurnSummary::Idle);
        assert!(model.redraw);
    }
}
