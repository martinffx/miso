use crate::agent::types::{EntryContent, EntryStatus, Role, Session};
use crate::ui::realm::text::{SafeText, sanitize_terminal_text};
use ratatui::text::Line;

fn normalize_committed_count(session: &Session, committed_count: usize) -> usize {
    if committed_count > session.log.len() {
        0
    } else {
        committed_count
    }
}

fn assistant_lines(
    session: &Session,
    committed_count: usize,
    mut on_line: impl FnMut(&str),
    mut on_live: impl FnMut(&str),
) -> usize {
    let mut next_committed_count = committed_count;

    while let Some(entry) = session.log.get(next_committed_count) {
        if entry.status == EntryStatus::Streaming {
            if entry.role == Role::Assistant {
                let EntryContent::Text(text) = &entry.content;
                on_live(text);
            }
            break;
        }

        if entry.role == Role::Assistant {
            let EntryContent::Text(text) = &entry.content;
            let text = sanitize_terminal_text(text);
            if !text.is_empty() {
                for line in text.split('\n') {
                    on_line(line);
                }
            }
        }

        next_committed_count += 1;
    }

    next_committed_count
}

pub(crate) struct SnapshotProjection {
    pub(crate) history: Vec<Line<'static>>,
    pub(crate) live_text: SafeText,
    pub(crate) next_committed_count: usize,
}

pub(crate) fn project_session_snapshot(
    session: &Session,
    committed_count: usize,
) -> SnapshotProjection {
    let committed_count = normalize_committed_count(session, committed_count);
    let mut history = Vec::new();
    let mut live_text = SafeText::default();

    let next_committed_count = assistant_lines(
        session,
        committed_count,
        |line| history.push(Line::from(line.to_string())),
        |text| live_text = SafeText::from_raw(text),
    );

    SnapshotProjection {
        history,
        live_text,
        next_committed_count,
    }
}

pub(crate) fn uncommitted_history_text(session: &Session, committed_count: usize) -> String {
    let committed_count = normalize_committed_count(session, committed_count);
    let mut lines = Vec::new();

    assistant_lines(
        session,
        committed_count,
        |line| lines.push(line.to_string()),
        |_text| {},
    );

    lines.join("\n")
}
