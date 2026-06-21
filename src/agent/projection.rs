use crate::agent::types::{Session, Turn, TurnId, TurnStatus};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptTurn {
    User { content: String },
    Assistant { content: String },
}

pub fn prompt_turns_for_pending_call(
    session: &Session,
    pending_turn_ids: &[TurnId],
) -> Vec<PromptTurn> {
    let current_pending: HashSet<TurnId> = session.pending_user_turn_ids.iter().copied().collect();
    let selected_pending: HashSet<TurnId> = pending_turn_ids.iter().copied().collect();
    let mut prompt = Vec::new();

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if current_pending.contains(&user.id) && !selected_pending.contains(&user.id) {
                    continue;
                }

                let content = user.text();
                if !content.is_empty() {
                    prompt.push(PromptTurn::User { content });
                }
            }
            Turn::Assistant(assistant) if assistant.status != TurnStatus::Streaming => {
                let content = assistant.response_text();
                if !content.is_empty() {
                    prompt.push(PromptTurn::Assistant { content });
                }
            }
            Turn::Assistant(_) | Turn::Summary(_) => {}
        }
    }

    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, ContentBlock, Item, ResponseItem, Session, SummaryTurn, ThinkingItem,
        ToolItem, ToolItemStatus, Turn, TurnStatus, UserTurn,
    };
    use chrono::{DateTime, Utc};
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

    fn response_item(text: &str) -> Item {
        Item::Response(ResponseItem {
            id: Uuid::new_v4(),
            text: text.to_string(),
        })
    }

    fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
            items,
            status,
        })
    }

    #[test]
    fn processed_user_turns_become_prompt_user_turns() {
        let session = Session {
            turns: vec![user_turn(Uuid::new_v4(), "hello")],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session, &[]),
            vec![PromptTurn::User {
                content: "hello".to_string(),
            }]
        );
    }

    #[test]
    fn finalized_and_interrupted_assistant_turns_become_prompt_assistant_turns() {
        let session = Session {
            turns: vec![
                assistant_turn(TurnStatus::Finalized, vec![response_item("done")]),
                assistant_turn(TurnStatus::Interrupted, vec![response_item("partial")]),
            ],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session, &[]),
            vec![
                PromptTurn::Assistant {
                    content: "done".to_string(),
                },
                PromptTurn::Assistant {
                    content: "partial".to_string(),
                },
            ]
        );
    }

    #[test]
    fn streaming_assistant_turns_are_excluded() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![response_item("live")],
            )],
            ..Session::default()
        };

        assert!(prompt_turns_for_pending_call(&session, &[]).is_empty());
    }

    #[test]
    fn selected_pending_user_turns_appear_as_distinct_prompt_turns_in_order() {
        let processed = Uuid::new_v4();
        let selected_first = Uuid::new_v4();
        let selected_second = Uuid::new_v4();
        let excluded_pending = Uuid::new_v4();
        let session = Session {
            turns: vec![
                user_turn(processed, "processed"),
                assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
                user_turn(selected_first, "queued one"),
                user_turn(selected_second, "queued two"),
                user_turn(excluded_pending, "future"),
            ],
            pending_user_turn_ids: vec![excluded_pending],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session, &[selected_first, selected_second]),
            vec![
                PromptTurn::User {
                    content: "processed".to_string(),
                },
                PromptTurn::Assistant {
                    content: "reply".to_string(),
                },
                PromptTurn::User {
                    content: "queued one".to_string(),
                },
                PromptTurn::User {
                    content: "queued two".to_string(),
                },
            ]
        );
    }

    #[test]
    fn multiple_response_items_concatenate_without_inserted_separator() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![response_item("hello"), response_item(" world")],
            )],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session, &[]),
            vec![PromptTurn::Assistant {
                content: "hello world".to_string(),
            }]
        );
    }

    #[test]
    fn summary_thinking_and_tool_placeholders_are_excluded() {
        let session = Session {
            turns: vec![
                Turn::Summary(SummaryTurn {
                    id: Uuid::new_v4(),
                    started_at: timestamp(),
                    ended_at: timestamp(),
                    summary: "summary".to_string(),
                }),
                assistant_turn(
                    TurnStatus::Finalized,
                    vec![
                        Item::Thinking(ThinkingItem::new(
                            "hidden",
                            crate::agent::types::ThinkingItemStatus::Completed,
                        )),
                        Item::Tool(ToolItem {
                            id: Uuid::new_v4(),
                            name: "bash".to_string(),
                            status: ToolItemStatus::Completed,
                            input: "pwd".to_string(),
                            output: Some("/tmp".to_string()),
                        }),
                    ],
                ),
            ],
            ..Session::default()
        };

        assert!(prompt_turns_for_pending_call(&session, &[]).is_empty());
    }
}
