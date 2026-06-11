use crate::agent::types::{EntryContent, EntryStatus, Role, Session};
use crate::ui::realm::text::sanitize_terminal_text;
use ratatui::text::Line;

pub(crate) struct SnapshotProjection {
    pub(crate) history: Vec<Line<'static>>,
    pub(crate) live_text: String,
    pub(crate) next_committed_count: usize,
}

pub(crate) fn project_session_snapshot(
    session: &Session,
    committed_count: usize,
) -> SnapshotProjection {
    let committed_count = if committed_count > session.log.len() {
        0
    } else {
        committed_count
    };

    let mut history = Vec::new();
    let mut next_committed_count = committed_count;
    let mut live_text = String::new();

    while let Some(entry) = session.log.get(next_committed_count) {
        if entry.status == EntryStatus::Streaming {
            if entry.role == Role::Assistant {
                let EntryContent::Text(text) = &entry.content;
                live_text = sanitize_terminal_text(text);
            }
            break;
        }

        if entry.role == Role::Assistant {
            let EntryContent::Text(text) = &entry.content;
            let text = sanitize_terminal_text(text);
            if !text.is_empty() {
                history.extend(text.split('\n').map(|line| Line::from(line.to_string())));
            }
        }

        next_committed_count += 1;
    }

    SnapshotProjection {
        history,
        live_text,
        next_committed_count,
    }
}

pub(crate) fn uncommitted_history_text(session: &Session, committed_count: usize) -> String {
    let committed_count = if committed_count > session.log.len() {
        0
    } else {
        committed_count
    };
    let mut lines = Vec::new();

    for entry in session.log.iter().skip(committed_count) {
        if entry.status == EntryStatus::Streaming {
            break;
        }

        if entry.role == Role::Assistant {
            let EntryContent::Text(text) = &entry.content;
            let text = sanitize_terminal_text(text);
            if !text.is_empty() {
                lines.extend(text.split('\n').map(str::to_string));
            }
        }
    }

    lines.join("\n")
}
