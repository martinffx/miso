use crate::ui::state::{State, StatusMode};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();

    // Layout: status line at bottom, composer above it, remaining for stream
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),      // stream content
            Constraint::Length(1),   // status line
            Constraint::Length(3),   // composer
        ])
        .split(area);

    // Stream / tail area
    let stream_text = if let Some(ref stream) = state.stream {
        &stream.raw[stream.committed_len..]
    } else {
        ""
    };
    let stream_widget = Paragraph::new(stream_text)
        .block(Block::default().borders(Borders::NONE));
    frame.render_widget(stream_widget, chunks[0]);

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
