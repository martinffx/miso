use crate::ui::state::{State, StatusMode, Turn};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();

    // Layout: status line at bottom, composer above it, remaining for stream
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),    // stream content
            Constraint::Length(1), // status line
            Constraint::Length(3), // composer
        ])
        .split(area);

    // Stream / approval area
    match &state.turn {
        Turn::AwaitingApproval { call, .. } => {
            let approval_text = format!(
                "Tool call proposed: {}\nArguments: {}\n\nApprove? (y/n)",
                call.name, call.arguments
            );
            let approval_widget = Paragraph::new(approval_text)
                .block(Block::default().borders(Borders::ALL).title("Approval Required"))
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(Color::Yellow));
            frame.render_widget(approval_widget, chunks[0]);
        }
        _ => {
            let stream_text = if let Some(ref stream) = state.stream {
                &stream.raw[stream.committed_len..]
            } else {
                ""
            };
            let stream_widget = Paragraph::new(stream_text).block(Block::default().borders(Borders::NONE));
            frame.render_widget(stream_widget, chunks[0]);
        }
    }

    // Status line
    let status_text = match state.status.mode {
        StatusMode::Idle => state.status.message.as_deref().unwrap_or("idle"),
        StatusMode::InFlight => state.status.message.as_deref().unwrap_or("..."),
        StatusMode::Error => state.status.message.as_deref().unwrap_or("error"),
    };
    let status_widget = Paragraph::new(status_text);
    frame.render_widget(status_widget, chunks[1]);

    // Composer
    let composer_widget = Paragraph::new(state.composer.buffer.as_str())
        .block(Block::default().borders(Borders::ALL).title("Composer"));
    frame.render_widget(composer_widget, chunks[2]);
}
