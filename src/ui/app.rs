use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::State;
use crate::ui::update::update;
use crate::ui::view::view;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::terminal::{self};
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::io;
use tokio::sync::mpsc;

pub struct App {
    terminal: Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: State,
    msg_rx: mpsc::UnboundedReceiver<Msg>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
}

impl App {
    pub fn new(msg_rx: mpsc::UnboundedReceiver<Msg>, cmd_tx: mpsc::UnboundedSender<Cmd>) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut stdout = io::stdout();
        ratatui::crossterm::execute!(stdout, EnableMouseCapture)?;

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

        loop {
            tokio::select! {
                Some(msg) = self.msg_rx.recv() => {
                    let cmds = update(&mut self.state, msg);
                    for cmd in cmds {
                        if let Cmd::Quit = cmd {
                            return Ok(());
                        }
                        let _ = self.cmd_tx.send(cmd);
                    }
                }
                _ = tick.tick() => {
                    let cmds = update(&mut self.state, Msg::Tick);
                    for cmd in cmds {
                        if let Cmd::Quit = cmd {
                            return Ok(());
                        }
                        let _ = self.cmd_tx.send(cmd);
                    }
                    self.terminal.draw(|f| view(&self.state, f))?;
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = ratatui::crossterm::execute!(
            self.terminal.backend_mut(),
            DisableMouseCapture
        );
        let _ = self.terminal.show_cursor();
    }
}
