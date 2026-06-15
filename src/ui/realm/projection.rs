use crate::agent::types::{AssistantTurn, ContentBlock, Session, Turn, TurnStatus, UserTurn};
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
    let mut stable_prefix_open = true;

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                let text = sanitize_terminal_text(&user_turn_text(user));
                if text.is_empty() {
                    continue;
                }
                push_visible_lines(&mut rendered, &text, stable_prefix_open);
            }
            Turn::Assistant(assistant) => {
                let text = sanitize_terminal_text(&assistant.response_text());
                match assistant.status {
                    TurnStatus::Finalized | TurnStatus::Interrupted => {
                        if text.is_empty() {
                            continue;
                        }
                        push_visible_lines(&mut rendered, &text, stable_prefix_open);
                    }
                    TurnStatus::Streaming => {
                        if text.is_empty() {
                            stable_prefix_open = false;
                            continue;
                        }
                        let has_unstable_tail = push_streaming_lines(
                            &mut rendered,
                            assistant,
                            &text,
                            stable_prefix_open,
                        );
                        if has_unstable_tail {
                            stable_prefix_open = false;
                        }
                    }
                }
            }
            Turn::Summary(_) => {}
        }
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

fn user_turn_text(user: &UserTurn) -> String {
    user.content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.as_str(),
        })
        .collect()
}

fn push_visible_lines(rendered: &mut RenderedSession, text: &str, count_as_stable: bool) {
    let start_len = rendered.lines.len();
    for line in text.split('\n') {
        rendered.lines.push(Line::from(line.to_string()));
    }
    if count_as_stable {
        rendered.stable_line_count += rendered.lines.len() - start_len;
    }
}

fn push_streaming_lines(
    rendered: &mut RenderedSession,
    _assistant: &AssistantTurn,
    text: &str,
    count_as_stable: bool,
) -> bool {
    let start_len = rendered.lines.len();
    for line in text.split('\n') {
        rendered.lines.push(Line::from(line.to_string()));
    }

    let stable_prefix = text.matches('\n').count();
    let added = rendered.lines.len() - start_len;
    if count_as_stable {
        rendered.stable_line_count += stable_prefix.min(added);
    }

    stable_prefix < added
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use crate::agent::types::{AssistantTurn, Item, ResponseItem, TurnId};
    use uuid::Uuid;

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn user_turn(id: TurnId, text: &str) -> Turn {
        Turn::User(UserTurn {
            id,
            started_at: timestamp(),
            ended_at: timestamp(),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        })
    }

    fn assistant_turn(status: TurnStatus, chunks: &[&str]) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
            items: chunks
                .iter()
                .map(|text| {
                    Item::Response(ResponseItem {
                        id: Uuid::new_v4(),
                        text: (*text).to_string(),
                    })
                })
                .collect(),
            status,
        })
    }

    fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn finalized_user_and_assistant_turns_render_as_stable_lines() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "hello"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["hello", "hi", "there"]);
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn streaming_assistant_trailing_partial_line_is_not_stable() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Streaming,
            &["complete one\ncomplete two\npartial"],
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
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["safe\u{1b}[31munsafe"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["safeunsafe"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn commit_plan_keeps_newest_tail_visible_and_commits_stable_overflow() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["one\ntwo\nthree\nfour"],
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
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["one\ntwo"]));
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
    fn interrupted_assistant_turns_are_stable() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["cut off"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["first", "stable", "partial", "follow up"]
        );
        assert_eq!(rendered.stable_line_count, 2);
    }

    #[test]
    fn pending_user_turns_after_empty_streaming_assistant_remain_uncommitted() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &[""]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["first", "follow up"]);
        assert_eq!(rendered.stable_line_count, 1);

        let plan = plan_line_commit(&rendered, 0, 1);
        assert_eq!(line_texts(&plan.newly_committed), ["first"]);
        assert_eq!(line_texts(&plan.visible_tail), ["follow up"]);
    }

    #[test]
    fn later_assistant_deltas_stay_above_later_pending_user_turns() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);
        assert_eq!(
            line_texts(&rendered.lines),
            ["first", "stable", "partial", "follow up"]
        );

        let Turn::Assistant(assistant) = &mut session.turns[1] else {
            panic!("expected assistant turn");
        };
        let Item::Response(response) = &mut assistant.items[0] else {
            panic!("expected response item");
        };
        response.text.push_str(" more");

        let rendered = render_session_lines(&session);
        assert_eq!(
            line_texts(&rendered.lines),
            ["first", "stable", "partial more", "follow up"]
        );
    }

    #[test]
    fn multiple_response_items_concatenate_without_separator() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hello", " world"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["hello world"]);
        assert_eq!(rendered.stable_line_count, 1);
    }
}
