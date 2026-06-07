use crate::ui::components::{Badge, Button, Panel, Spinner};
use crate::ui::state::{State, StatusMode, Turn};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::widgets::Paragraph;

pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();

    // Layout: status line at bottom, composer above it, remaining for stream
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),    // stream / approval content
            Constraint::Length(1), // status line
            Constraint::Length(3), // composer
        ])
        .split(area);

    // Stream / approval area
    match &state.turn {
        Turn::AwaitingApproval { call, .. } => {
            let approval_area = chunks[0];
            let text = format!(
                "Tool call proposed: {}\nArguments: {}",
                call.name, call.arguments
            );
            let content = Paragraph::new(text);
            let panel = Panel {
                title: Some("Approval Required"),
                content,
            };
            frame.render_widget(panel, approval_area);

            // Render Yes/No buttons at the bottom of the approval area
            let approval_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(approval_area);
            let button_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(10), Constraint::Length(10)])
                .split(approval_chunks[1]);

            let yes_button = Button::new("Yes").selected(true).shortcut("y");
            let no_button = Button::new("No").shortcut("n");
            frame.render_widget(yes_button, button_chunks[0]);
            frame.render_widget(no_button, button_chunks[1]);
        }
        _ => {
            let stream_text = if let Some(ref stream) = state.stream {
                &stream.raw[stream.committed_len..]
            } else {
                ""
            };
            let stream_widget = Paragraph::new(stream_text);
            frame.render_widget(stream_widget, chunks[0]);
        }
    }

    // Status line
    match state.status.mode {
        StatusMode::Idle => {
            if let Some(message) = state.status.message.as_deref() {
                let badge = Badge::idle(message);
                frame.render_widget(badge, chunks[1]);
            }
        }
        StatusMode::InFlight => {
            let spinner = Spinner::new(
                state.status.message.as_deref().unwrap_or("streaming..."),
                state.tick_count / 10,
            );
            frame.render_widget(spinner, chunks[1]);
        }
        StatusMode::Error => {
            let badge = Badge::error(state.status.message.as_deref().unwrap_or("error"));
            frame.render_widget(badge, chunks[1]);
        }
    }

    // Composer
    // Blink the fake cursor every ~500ms (tick_count at ~60Hz)
    let show_cursor = (state.tick_count / 30) % 2 == 0;
    let composer_text = if show_cursor {
        format!("{}|", state.composer.buffer)
    } else {
        format!("{} ", state.composer.buffer)
    };
    let composer_panel = Panel {
        title: None,
        content: Paragraph::new(composer_text),
    };
    frame.render_widget(composer_panel, chunks[2]);
}
