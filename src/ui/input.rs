use crate::msg::Msg;
use ratatui::crossterm::event::{poll, read, Event, KeyCode};
use std::time::Duration;
use tokio::sync::mpsc;

pub fn input_task(running: std::sync::Arc<std::sync::atomic::AtomicBool>, msg_tx: mpsc::UnboundedSender<Msg>) {
    loop {
        if !running.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        
        match poll(Duration::from_millis(100)) {
            Ok(true) => {
                if let Ok(event) = read() {
                    match event {
                        Event::Key(key) => match key.code {
                            KeyCode::Char('c')
                                if key
                                    .modifiers
                                    .contains(ratatui::crossterm::event::KeyModifiers::CONTROL) =>
                            {
                                if msg_tx.send(Msg::Interrupt).is_err() {
                                    break;
                                }
                            }
                            KeyCode::Enter => {
                                if msg_tx.send(Msg::Submit).is_err() {
                                    break;
                                }
                            }
                            _ => {
                                if msg_tx.send(Msg::ComposerKey(key)).is_err() {
                                    break;
                                }
                            }
                        },
                        Event::Resize(w, h) => {
                            if msg_tx.send(Msg::Resize(w, h)).is_err() {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(false) => continue,
            Err(_) => break,
        }
    }
}
