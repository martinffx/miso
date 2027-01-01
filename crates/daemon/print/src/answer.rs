//! The answer of a run.

use miso_core::types::{Item, ResponseItem, Session};

/// The text after the last tool call of the final Assistant Turn, exactly as the model wrote it;
/// `None` when that is blank.
pub(crate) fn answer(session: &Session) -> Option<String> {
    let mut text = String::new();
    for response in answer_items(session) {
        response.append_text_to(&mut text);
    }
    (!text.trim().is_empty()).then_some(text)
}

/// The items `answer` is made of.
pub(crate) fn answer_items(session: &Session) -> impl Iterator<Item = &ResponseItem> {
    let turn = session
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant());
    turn.into_iter().flat_map(|turn| {
        let start = turn
            .items()
            .iter()
            .rposition(|item| matches!(&**item, Item::External(_) | Item::Tool(_)))
            .map_or(0, |last| last + 1);
        turn.items()
            .iter()
            .skip(start)
            .filter_map(|item| match &**item {
                Item::Response(response) => Some(response),
                Item::External(_) | Item::Tool(_) | Item::Reasoning(_) => None,
            })
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use miso_core::types::{
        AssistantTurn, ResponseItem, ToolItem, ToolItemStatus, Turn, TurnStatus,
    };

    use super::*;

    fn text(text: &str) -> Item {
        Item::Response(ResponseItem::for_test(text))
    }

    fn call() -> Item {
        Item::Tool(ToolItem::fixture(
            "shell",
            "{}",
            ToolItemStatus::Running,
            None,
        ))
    }

    fn session(turns: Vec<Vec<Item>>) -> Session {
        let turn = |items| {
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Finalized,
                Utc::now(),
                items,
            ))
        };
        Session::with_turns_for_test(turns.into_iter().map(turn).collect())
    }

    #[test]
    fn the_answer_is_only_the_text_after_the_last_tool_call() {
        let session = session(vec![
            vec![text("an older answer")],
            vec![
                text("looking"),
                call(),
                text("again"),
                call(),
                text("a\n"),
                text("\tb"),
            ],
        ]);
        assert_eq!(answer(&session).as_deref(), Some("a\n\tb"));
    }

    #[test]
    fn a_turn_without_tool_calls_is_all_answer() {
        let session = session(vec![vec![text("3.14")]]);
        assert_eq!(answer(&session).as_deref(), Some("3.14"));
    }

    #[test]
    fn no_text_after_the_last_tool_call_gives_no_answer() {
        for last in [
            vec![],
            vec![text("looking"), call()],
            vec![text("looking"), call(), text(" \n")],
        ] {
            let session = session(vec![vec![text("an older answer")], last]);
            assert_eq!(answer(&session), None);
        }
        assert_eq!(answer(&Session::new()), None);
    }
}
