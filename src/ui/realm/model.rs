use std::io;

use crate::agent::protocol::{AgentEvent, Command};
use crate::ui::realm::components::{StatusPlaceholder, StreamPlaceholder};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{AgentCommandSink, Id, RealmApp, RenderProjection, TurnSummary, UiMsg};
use ratatui::layout::{Constraint, Direction, Layout};
use tuirealm::application::{Application, ApplicationResult};
use tuirealm::listener::EventListenerCfg;

pub struct Model {
    pub app: RealmApp,
    pub terminal: Option<RealmTerminal>,
    pub command_sink: Option<AgentCommandSink>,
    pub projection: RenderProjection,
    pub turn: TurnSummary,
    pub quit: bool,
    pub redraw: bool,
}

impl Model {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            app: Self::validation_app().map_err(|err| io::Error::other(err.to_string()))?,
            terminal: Some(RealmTerminal::new()?),
            command_sink: None,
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
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            quit: false,
            redraw: true,
        })
    }

    pub fn validation_app() -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(EventListenerCfg::default());
        app.mount(
            Id::Composer,
            Box::new(StatusPlaceholder::new("composer")),
            Vec::new(),
        )?;
        app.mount(Id::Stream, Box::new(StreamPlaceholder), Vec::new())?;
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

    pub fn update(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::SubmitComposer(_) => {
                self.turn = TurnSummary::Streaming;
                self.redraw = true;
            }
            UiMsg::ComposerChanged | UiMsg::Tick | UiMsg::Redraw => {
                self.redraw = true;
            }
            UiMsg::Interrupt => {
                self.turn = TurnSummary::Idle;
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
                self.turn = if session.is_in_flight() {
                    TurnSummary::Streaming
                } else {
                    TurnSummary::Idle
                };
                self.projection.latest_session = Some(session);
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
    use crate::agent::types::UserMessage;
    use crate::ui::realm::types::Id;

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::validation_app().unwrap();

        assert!(app.mounted(&Id::Composer));
        assert!(app.mounted(&Id::Stream));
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
}
