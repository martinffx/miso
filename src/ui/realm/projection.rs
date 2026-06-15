use crate::agent::types::{EntryContent, EntryStatus, Role, Session};
use crate::ui::realm::text::sanitize_terminal_text;
use ratatui::text::Line;

pub(crate) type RenderedLine = Line<'static>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RenderedSession {
    pub(crate) lines: Vec<RenderedLine>,
    pub(crate) stable_line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LineCommitPlan {
    pub(crate) newly_committed: Vec<Line<'static>>,
    pub(crate) next_committed_line_count: usize,
    pub(crate) visible_tail: Vec<Line<'static>>,
}

pub(crate) fn render_session_lines(session: &Session) -> RenderedSession {
    let mut rendered = RenderedSession::default();

    for entry in session.log() {
        let EntryContent::Text(text) = entry.content();
        let text = sanitize_terminal_text(text);
        if text.is_empty() {
            continue;
        }

        match entry.status() {
            EntryStatus::Finalized | EntryStatus::Interrupted => {
                push_stable_lines(&mut rendered, &text);
            }
            EntryStatus::Streaming => {
                push_streaming_lines(&mut rendered, entry.role(), &text);
            }
        }
    }

    for message in session.queue() {
        let text = sanitize_terminal_text(&message.content);
        if text.is_empty() {
            continue;
        }
        push_pending_lines(&mut rendered, &text);
    }

    rendered
}

pub(crate) fn plan_line_commit(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> LineCommitPlan {
    let stream_height = usize::from(stream_height);
    let target_visible_start = rendered.lines.len().saturating_sub(stream_height);
    let commit_until = rendered.stable_line_count.min(target_visible_start);
    let next_committed_line_count = committed_line_count.max(commit_until);

    let newly_committed_start = committed_line_count.min(rendered.lines.len());
    let newly_committed_end = next_committed_line_count.min(rendered.lines.len());
    let newly_committed = if newly_committed_start < newly_committed_end {
        rendered.lines[newly_committed_start..newly_committed_end].to_vec()
    } else {
        Vec::new()
    };

    let visible_start = next_committed_line_count.min(rendered.lines.len());
    let mut visible_tail = rendered.lines[visible_start..].to_vec();
    if visible_tail.len() > stream_height {
        let start = visible_tail.len() - stream_height;
        let omitted_until = visible_start + start;
        if omitted_until <= rendered.stable_line_count {
            visible_tail = visible_tail[start..].to_vec();
        }
    }

    LineCommitPlan {
        newly_committed,
        next_committed_line_count,
        visible_tail,
    }
}

fn push_stable_lines(rendered: &mut RenderedSession, text: &str) {
    let start_len = rendered.lines.len();
    for line in text.split('\n') {
        rendered.lines.push(Line::from(line.to_string()));
    }
    rendered.stable_line_count += rendered.lines.len() - start_len;
}

fn push_streaming_lines(rendered: &mut RenderedSession, role: Role, text: &str) {
    if role != Role::Assistant {
        return;
    }

    let start_len = rendered.lines.len();
    for line in text.split('\n') {
        rendered.lines.push(Line::from(line.to_string()));
    }
    let stable_prefix = text.matches('\n').count();
    rendered.stable_line_count += stable_prefix.min(rendered.lines.len() - start_len);
}

fn push_pending_lines(rendered: &mut RenderedSession, text: &str) {
    for line in text.split('\n') {
        rendered.lines.push(Line::from(line.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::Entry;

    fn entry(role: Role, text: &str, status: EntryStatus) -> Entry {
        Entry::new_text(role, text, status)
    }

    fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn finalized_user_and_assistant_entries_render_as_stable_lines() {
        let mut session = Session::default();
        session.push_entry(entry(Role::User, "hello", EntryStatus::Finalized));
        session.push_entry(entry(Role::Assistant, "hi\nthere", EntryStatus::Finalized));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["hello", "hi", "there"]);
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn streaming_assistant_trailing_partial_line_is_not_stable() {
        let mut session = Session::default();
        session.push_entry(entry(
            Role::Assistant,
            "complete one\ncomplete two\npartial",
            EntryStatus::Streaming,
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["complete one", "complete two", "partial"]
        );
        assert_eq!(rendered.stable_line_count, 2);
    }

    #[test]
    fn rendered_lines_are_sanitized() {
        let mut session = Session::default();
        session.push_entry(entry(
            Role::Assistant,
            "safe\u{1b}[31munsafe",
            EntryStatus::Finalized,
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["safeunsafe"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn commit_plan_keeps_newest_tail_visible_and_commits_stable_overflow() {
        let mut session = Session::default();
        session.push_entry(entry(
            Role::Assistant,
            "one\ntwo\nthree\nfour",
            EntryStatus::Finalized,
        ));
        let rendered = render_session_lines(&session);

        let plan = plan_line_commit(&rendered, 0, 2);

        assert_eq!(line_texts(&plan.newly_committed), ["one", "two"]);
        assert_eq!(plan.next_committed_line_count, 2);
        assert_eq!(line_texts(&plan.visible_tail), ["three", "four"]);
    }

    #[test]
    fn commit_plan_never_moves_cursor_backward() {
        let mut session = Session::default();
        session.push_entry(entry(Role::Assistant, "one\ntwo", EntryStatus::Finalized));
        let rendered = render_session_lines(&session);

        let plan = plan_line_commit(&rendered, 2, 10);

        assert!(plan.newly_committed.is_empty());
        assert_eq!(plan.next_committed_line_count, 2);
    }

    #[test]
    fn commit_plan_does_not_drop_uncommitted_unstable_lines() {
        let rendered = RenderedSession {
            lines: [
                "stable one",
                "stable two",
                "unstable one",
                "unstable two",
                "partial",
            ]
            .into_iter()
            .map(|line| Line::from(line.to_string()))
            .collect(),
            stable_line_count: 2,
        };

        let plan = plan_line_commit(&rendered, 0, 1);

        assert_eq!(
            line_texts(&plan.newly_committed),
            ["stable one", "stable two"]
        );
        assert_eq!(plan.next_committed_line_count, 2);
        assert_eq!(
            line_texts(&plan.visible_tail),
            ["unstable one", "unstable two", "partial"]
        );
    }

    #[test]
    fn interrupted_assistant_entries_are_stable() {
        let mut session = Session::default();
        session.push_entry(entry(Role::Assistant, "cut off", EntryStatus::Interrupted));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["cut off"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn queued_messages_render_as_unstable_tail_lines() {
        let mut session = Session::default();
        session.push_entry(entry(Role::Assistant, "partial", EntryStatus::Streaming));
        session.enqueue(crate::agent::types::UserMessage::new("follow up"));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["partial", "follow up"]);
        assert_eq!(rendered.stable_line_count, 0);
    }
}
