use crate::msg::Msg;
use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, poll, read};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::trace;

pub fn input_task(
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    msg_tx: mpsc::UnboundedSender<Msg>,
) {
    loop {
        if !running.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }

        match poll(Duration::from_millis(100)) {
            Ok(true) => {
                if let Ok(event) = read() {
                    match event {
                        Event::Key(key) => {
                            // Filter for Press events only to avoid double-firing
                            if key.kind != KeyEventKind::Press {
                                continue;
                            }

                            let msg = key_to_msg(key);
                            if let Some(msg) = &msg {
                                trace!(
                                    key_code = ?key.code,
                                    modifiers = ?key.modifiers,
                                    msg = ?msg,
                                    "input event"
                                );
                                if msg_tx.send(msg.clone()).is_err() {
                                    break;
                                }
                            }
                        }
                        Event::Resize(w, h) => {
                            trace!(width = w, height = h, "resize event");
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

fn key_to_msg(key: ratatui::crossterm::event::KeyEvent) -> Option<Msg> {
    match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Msg::Interrupt),
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                Some(Msg::ComposerNewline)
            } else if key.modifiers.contains(KeyModifiers::CONTROL) {
                Some(Msg::ComposerNewline)
            } else if key.modifiers.contains(KeyModifiers::ALT) {
                Some(Msg::ComposerNewline)
            } else {
                Some(Msg::Submit)
            }
        }
        _ => Some(Msg::ComposerKey(key)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

    #[test]
    fn ctrl_c_returns_interrupt() {
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(key_to_msg(key), Some(Msg::Interrupt));
    }

    #[test]
    fn plain_enter_returns_submit() {
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());
        assert_eq!(key_to_msg(key), Some(Msg::Submit));
    }

    #[test]
    fn shift_enter_returns_newline() {
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(key_to_msg(key), Some(Msg::ComposerNewline));
    }

    #[test]
    fn ctrl_enter_returns_newline() {
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
        assert_eq!(key_to_msg(key), Some(Msg::ComposerNewline));
    }

    #[test]
    fn alt_enter_returns_newline() {
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
        assert_eq!(key_to_msg(key), Some(Msg::ComposerNewline));
    }

    #[test]
    fn regular_char_returns_composer_key() {
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty());
        let msg = key_to_msg(key);
        assert!(matches!(msg, Some(Msg::ComposerKey(k)) if k.code == KeyCode::Char('a')));
    }
}
