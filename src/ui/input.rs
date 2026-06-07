use crate::msg::Msg;
use ratatui::crossterm::event::{poll, read, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::trace;

pub fn input_task(running: std::sync::Arc<std::sync::atomic::AtomicBool>, msg_tx: mpsc::UnboundedSender<Msg>) {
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
                            
                            let msg = match key.code {
                                KeyCode::Char('c')
                                    if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    Msg::Interrupt
                                }
                                KeyCode::Enter => {
                                    // Enhanced mode: Shift+Enter or Ctrl+Enter = newline
                                    // Fallback: Alt+Enter = newline
                                    // Plain Enter = submit
                                    if key.modifiers.contains(KeyModifiers::SHIFT) {
                                        Msg::ComposerNewline
                                    } else if key.modifiers.contains(KeyModifiers::CONTROL) {
                                        Msg::ComposerNewline
                                    } else if key.modifiers.contains(KeyModifiers::ALT) {
                                        Msg::ComposerNewline
                                    } else {
                                        Msg::Submit
                                    }
                                }
                                _ => Msg::ComposerKey(key),
                            };
                            trace!(
                                key_code = ?key.code,
                                modifiers = ?key.modifiers,
                                msg = ?msg,
                                "input event"
                            );
                            if msg_tx.send(msg).is_err() {
                                break;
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
