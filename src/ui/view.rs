use crate::ui::components::{Badge, Button, Panel, Spinner};
use crate::ui::state::{State, StatusMode, Turn};
use crate::ui::theme::use_theme;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tracing::trace;
use unicode_segmentation::UnicodeSegmentation;

pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();

    // Calculate dynamic composer height: line count + borders, capped at 80% of screen
    let total_height = area.height;
    let max_composer_height = (total_height as f32 * 0.8) as u16;
    let line_count = state.composer.buffer.split('\n').count() as u16;
    let composer_height = (line_count + 2).min(max_composer_height).max(3); // +2 for borders, min 3 rows

    // Layout: status line at bottom, composer above it, remaining for stream
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),                     // stream / approval content
            Constraint::Length(1),                  // status line
            Constraint::Length(composer_height),    // composer (dynamic)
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
    let hint = if state.kbd_enhanced {
        "Shift+Enter newline"
    } else {
        "Alt+Enter newline"
    };
    
    match state.status.mode {
        StatusMode::Idle => {
            if let Some(message) = state.status.message.as_deref() {
                let badge = Badge::idle(message);
                frame.render_widget(badge, chunks[1]);
            } else {
                let badge = Badge::idle(hint);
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

    // Composer — render flashing block cursor using styled spans (no text shifting)
    let cursor_line = state.composer.cursor.0;
    let cursor_col = state.composer.cursor.1;
    let show_cursor = (state.tick_count / 30) % 2 == 0;
    let theme = use_theme();

    let lines: Vec<&str> = state.composer.buffer.split('\n').collect();
    let visible_lines = (chunks[2].height as usize).saturating_sub(2); // subtract 2 for borders
    let total_lines = lines.len().max(cursor_line + 1);
    
    // Calculate scroll offset to keep cursor visible
    let scroll_offset = if total_lines <= visible_lines {
        0
    } else if cursor_line >= total_lines.saturating_sub(visible_lines / 2) {
        // Cursor in bottom half: scroll to show cursor at bottom
        total_lines.saturating_sub(visible_lines)
    } else if cursor_line > visible_lines / 2 {
        // Cursor in middle: center it
        cursor_line.saturating_sub(visible_lines / 2)
    } else {
        // Cursor near top: show from beginning
        0
    };
    
    trace!(
        line_count = lines.len(),
        cursor_line = cursor_line,
        cursor_col = cursor_col,
        composer_height = chunks[2].height,
        visible_lines = visible_lines,
        scroll_offset = scroll_offset,
        show_cursor = show_cursor,
        "view composer"
    );

    let mut composer_lines: Vec<Line> = Vec::new();
    let start_line = scroll_offset;
    let end_line = (scroll_offset + visible_lines).min(total_lines);

    for line_idx in start_line..end_line {
        let line_text = lines.get(line_idx).unwrap_or(&"");
        let graphemes: Vec<&str> = line_text.graphemes(true).collect();
        let line_len = graphemes.len();

        if line_idx != cursor_line {
            // Not the cursor line — render as plain text
            composer_lines.push(Line::from(line_text.to_string()));
        } else if cursor_col > line_len {
            // Cursor past end of line — render trailing block cursor or plain space
            let mut spans = vec![Span::from(line_text.to_string())];
            if show_cursor {
            spans.push(Span::styled(" ", Style::default().bg(theme.accent)));
            } else {
            spans.push(Span::from(" "));
            }
            composer_lines.push(Line::from(spans));
        } else if line_len == 0 {
            // Empty line with cursor at start — render block cursor or plain space
            if show_cursor {
                composer_lines.push(Line::from(vec![
                    Span::styled(" ", Style::default().bg(theme.accent)),
                ]));
            } else {
                composer_lines.push(Line::from(" "));
            }
        } else {
            // Cursor on a character — style that character
            let mut spans = Vec::new();

            // Text before cursor
            if cursor_col > 0 {
                let before: String = graphemes[..cursor_col].concat();
                spans.push(Span::from(before));
            }

            // Character at cursor — render with block style or plain
            if cursor_col < line_len {
                let cursor_char = graphemes[cursor_col];
                if show_cursor {
                    spans.push(Span::styled(cursor_char, Style::default().reversed()));
                } else {
                    spans.push(Span::from(cursor_char));
                }
            } else {
                // Past end of line — render block cursor or plain space
                if show_cursor {
                    spans.push(Span::styled(" ", Style::default().bg(theme.accent)));
                } else {
                    spans.push(Span::from(" "));
                }
            }

            // Text after cursor
            if cursor_col + 1 < line_len {
                let after: String = graphemes[cursor_col + 1..].concat();
                spans.push(Span::from(after));
            }

            composer_lines.push(Line::from(spans));
        }
    }

    let composer_panel = Panel {
        title: None,
        content: Paragraph::new(composer_lines),
    };
    frame.render_widget(composer_panel, chunks[2]);
}
