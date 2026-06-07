use crate::agent::protocol::{AgentEvent, Command};
use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::State;
use crate::ui::update::update;
use crate::ui::view::view;
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::supports_keyboard_enhancement;
use ratatui::crossterm::terminal::{self};
use ratatui::text::Text;
use ratatui::widgets::{Paragraph, Widget};
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::io;
use tokio::sync::mpsc;
use tracing::trace;

pub struct App {
    terminal: Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: State,
    msg_rx: mpsc::UnboundedReceiver<Msg>,
    agent_event_rx: mpsc::Receiver<AgentEvent>,
    agent_cmd_tx: mpsc::UnboundedSender<Command>,
}

impl App {
    fn dispatch_cmd(&mut self, cmd: Cmd) -> io::Result<()> {
        match cmd {
            Cmd::InsertHistory(lines) => {
                let height = lines.len() as u16;
                self.terminal.insert_before(height, |buffer| {
                    let text = Text::from(lines);
                    let paragraph = Paragraph::new(text);
                    paragraph.render(buffer.area, buffer);
                })?;
            }
            Cmd::SendAgentCommand(command) => {
                let _ = self.agent_cmd_tx.send(command);
            }
            _ => {
                // Legacy commands (CallLlm, KillLlm, etc.) — no-op in new architecture
            }
        }
        Ok(())
    }

    pub fn new(
        msg_rx: mpsc::UnboundedReceiver<Msg>,
        agent_event_rx: mpsc::Receiver<AgentEvent>,
        agent_cmd_tx: mpsc::UnboundedSender<Command>,
    ) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut stdout = io::stdout();

        let kbd_enhanced = supports_keyboard_enhancement().unwrap_or(false);
        if kbd_enhanced {
            let _ = ratatui::crossterm::execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }

        let backend = ratatui::backend::CrosstermBackend::new(stdout);
        let options = TerminalOptions {
            viewport: Viewport::Inline(8),
        };
        let terminal = Terminal::with_options(backend, options)?;

        let state = State {
            kbd_enhanced,
            ..Default::default()
        };

        Ok(App {
            terminal,
            state,
            msg_rx,
            agent_event_rx,
            agent_cmd_tx,
        })
    }

    fn handle_cmd(&mut self, cmd: Cmd) -> io::Result<bool> {
        if let Cmd::Quit = cmd {
            return Ok(true);
        }
        self.dispatch_cmd(cmd)?;
        Ok(false)
    }

    pub async fn run(&mut self) -> io::Result<()> {
        let mut tick = tokio::time::interval(tokio::time::Duration::from_millis(16));

        // Draw initial frame so the viewport appears immediately
        self.terminal.draw(|f| view(&self.state, f))?;

        loop {
            tokio::select! {
                Some(msg) = self.msg_rx.recv() => {
                    trace!(msg = ?msg, "event_loop msg_rx");
                    let cmds = update(&mut self.state, msg);
                    trace!(cmd_count = cmds.len(), "msg processed");
                    for cmd in cmds {
                        if self.handle_cmd(cmd)? {
                            return Ok(());
                        }
                    }
                }
                Some(agent_event) = self.agent_event_rx.recv() => {
                    match &agent_event {
                        AgentEvent::SessionSnapshot(session) => {
                            trace!(
                                event = "session_snapshot",
                                log_len = session.log.len(),
                                queue_len = session.queue.len(),
                                in_flight = session.is_in_flight(),
                                "event_loop agent_event_rx"
                            );
                        }
                        AgentEvent::Error(err) => {
                            trace!(event = "error", error = %err, "event_loop agent_event_rx");
                        }
                    }
                    let cmds = update(&mut self.state, Msg::AgentEvent(agent_event));
                    trace!(cmd_count = cmds.len(), "agent event processed");
                    for cmd in cmds {
                        if self.handle_cmd(cmd)? {
                            return Ok(());
                        }
                    }
                }
                _ = tick.tick() => {
                    trace!(tick_count = self.state.tick_count, "event_loop tick");
                    let cmds = update(&mut self.state, Msg::Tick);
                    for cmd in cmds {
                        if self.handle_cmd(cmd)? {
                            return Ok(());
                        }
                    }
                    self.terminal.draw(|f| view(&self.state, f))?;
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Pop keyboard enhancement flags if they were pushed
        if self.state.kbd_enhanced {
            let _ = ratatui::crossterm::execute!(
                self.terminal.backend_mut(),
                PopKeyboardEnhancementFlags
            );
        }

        // Move cursor below viewport and push viewport into scrollback
        let frame = self.terminal.get_frame();
        let viewport_area = frame.area();
        let _ = ratatui::crossterm::execute!(
            self.terminal.backend_mut(),
            MoveTo(0, viewport_area.bottom()),
            Print("\n"),
        );

        // Restore terminal state
        let _ = terminal::disable_raw_mode();
        let _ = self.terminal.show_cursor();
    }
}
