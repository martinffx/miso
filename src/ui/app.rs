use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::State;
use crate::ui::update::update;
use crate::ui::view::view;
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{self};
use ratatui::{Terminal, TerminalOptions, Viewport};
use ratatui::text::Text;
use ratatui::widgets::{Paragraph, Widget};
use std::io;
use tokio::sync::mpsc;

pub struct App {
    terminal: Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: State,
    msg_rx: mpsc::UnboundedReceiver<Msg>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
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
            _ => {
                let _ = self.cmd_tx.send(cmd);
            }
        }
        Ok(())
    }

    pub fn new(
        msg_rx: mpsc::UnboundedReceiver<Msg>,
        cmd_tx: mpsc::UnboundedSender<Cmd>,
    ) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let stdout = io::stdout();

        let backend = ratatui::backend::CrosstermBackend::new(stdout);
        let options = TerminalOptions {
            viewport: Viewport::Inline(8),
        };
        let terminal = Terminal::with_options(backend, options)?;

        Ok(App {
            terminal,
            state: State::default(),
            msg_rx,
            cmd_tx,
        })
    }

    pub async fn run(&mut self) -> io::Result<()> {
        let mut tick = tokio::time::interval(tokio::time::Duration::from_millis(16));

        // Draw initial frame so the viewport appears immediately
        self.terminal.draw(|f| view(&self.state, f))?;

        loop {
            tokio::select! {
                Some(msg) = self.msg_rx.recv() => {
                    let cmds = update(&mut self.state, msg);
                    for cmd in cmds {
                        if let Cmd::Quit = cmd {
                            return Ok(());
                        }
                        self.dispatch_cmd(cmd)?;
                    }
                }
                _ = tick.tick() => {
                    let cmds = update(&mut self.state, Msg::Tick);
                    for cmd in cmds {
                        if let Cmd::Quit = cmd {
                            return Ok(());
                        }
                        self.dispatch_cmd(cmd)?;
                    }
                    self.terminal.draw(|f| view(&self.state, f))?;
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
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
