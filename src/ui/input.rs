use crate::msg::Msg;
use ratatui::crossterm::event::{Event, KeyCode, read};
use tokio::sync::mpsc;

pub async fn input_task(msg_tx: mpsc::UnboundedSender<Msg>) {
    loop {
        match read() {
            Ok(Event::Key(key)) => match key.code {
                KeyCode::Char('c')
                    if key
                        .modifiers
                        .contains(ratatui::crossterm::event::KeyModifiers::CONTROL) =>
                {
                    let _ = msg_tx.send(Msg::Interrupt);
                }
                KeyCode::Enter => {
                    let _ = msg_tx.send(Msg::Submit);
                }
                _ => {
                    let _ = msg_tx.send(Msg::ComposerKey(key));
                }
            },
            Ok(Event::Resize(w, h)) => {
                let _ = msg_tx.send(Msg::Resize(w, h));
            }
            _ => {}
        }
    }
}
