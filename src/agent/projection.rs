use crate::agent::types::{
    AssistantTurn, Item, Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserTurn,
    UserTurnStatus,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptTurn {
    User { content: String },
    Assistant { content: String },
}

pub fn prompt_turns_for_pending_call(session: &Session) -> Vec<PromptTurn> {
    let mut prompt = Vec::new();

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if user.status() == UserTurnStatus::Pending {
                    continue;
                }

                let content = prompt_user_turn_text(user);
                if !content.is_empty() {
                    prompt.push(PromptTurn::User { content });
                }
            }
            Turn::Assistant(assistant) if assistant.status != TurnStatus::Streaming => {
                let content = prompt_assistant_turn_text(assistant);
                if !content.is_empty() {
                    prompt.push(PromptTurn::Assistant { content });
                }
            }
            Turn::Assistant(_) | Turn::Summary(_) => {}
        }
    }

    prompt
}

fn prompt_user_turn_text(user: &UserTurn) -> String {
    user.items
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn prompt_assistant_turn_text(assistant: &AssistantTurn) -> String {
    assistant_item_texts(&assistant.items).join("\n\n")
}

fn assistant_item_texts(items: &[Item]) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut response = String::new();

    for item in items {
        match item {
            Item::Response(chunk) => response.push_str(&chunk.text),
            Item::Thinking(_) => {}
            Item::Tool(tool) => {
                if !response.is_empty() {
                    blocks.push(std::mem::take(&mut response));
                }
                if let Some(block) = prompt_tool_item_text(tool) {
                    blocks.push(block);
                }
            }
        }
    }

    if !response.is_empty() {
        blocks.push(response);
    }

    blocks
}

fn prompt_tool_item_text(tool: &ToolItem) -> Option<String> {
    match tool.status {
        ToolItemStatus::Completed => Some(format!(
            "[tool: {}]\ninput: {}\noutput: {}",
            tool.name,
            tool.input,
            tool.output.as_deref().unwrap_or("")
        )),
        ToolItemStatus::Failed => Some(format!(
            "[tool: {}]\ninput: {}\nerror: {}",
            tool.name,
            tool.input,
            tool.output.as_deref().unwrap_or("failed")
        )),
        ToolItemStatus::Cancelled => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: cancelled",
            tool.name, tool.input
        )),
        ToolItemStatus::Pending | ToolItemStatus::Running => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, Session, SummaryTurn, ThinkingItem, ToolItem,
        ToolItemStatus, Turn, TurnStatus, UserItem, UserTurn, UserTurnStatus,
    };
    use chrono::{DateTime, Utc};
    use uuid::Uuid;

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn user_turn(text: &str, status: UserTurnStatus) -> Turn {
        Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: timestamp(),
            items: vec![UserItem {
                text: text.to_string(),
            }],
            status,
        })
    }

    fn user_turn_with_items(items: &[&str], status: UserTurnStatus) -> Turn {
        Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: timestamp(),
            items: items
                .iter()
                .map(|text| UserItem {
                    text: (*text).to_string(),
                })
                .collect(),
            status,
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
            ended_at: matches!(status, TurnStatus::Finalized | TurnStatus::Interrupted)
                .then_some(timestamp()),
            items,
            status,
        })
    }

    #[test]
    fn processed_user_turns_become_prompt_user_turns() {
        let session = Session {
            turns: vec![user_turn("hello", UserTurnStatus::Done)],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![PromptTurn::User {
                content: "hello".to_string(),
            }]
        );
    }

    #[test]
    fn multi_item_user_turns_join_with_blank_lines() {
        let session = Session {
            turns: vec![user_turn_with_items(
                &["first", "second", "third"],
                UserTurnStatus::Done,
            )],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![PromptTurn::User {
                content: "first\n\nsecond\n\nthird".to_string(),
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
            prompt_turns_for_pending_call(&session),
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

        assert!(prompt_turns_for_pending_call(&session).is_empty());
    }

    #[test]
    fn pending_user_turns_are_excluded_from_current_prompt() {
        let session = Session {
            turns: vec![
                user_turn("processed", UserTurnStatus::Done),
                assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
                user_turn("submitting one", UserTurnStatus::Submitting),
                user_turn("future", UserTurnStatus::Pending),
            ],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![
                PromptTurn::User {
                    content: "processed".to_string(),
                },
                PromptTurn::Assistant {
                    content: "reply".to_string(),
                },
                PromptTurn::User {
                    content: "submitting one".to_string(),
                },
            ]
        );
    }

    #[test]
    fn interrupted_assistant_history_stays_visible_before_promoted_steering_turn() {
        let session = Session {
            turns: vec![
                user_turn("processed", UserTurnStatus::Done),
                assistant_turn(
                    TurnStatus::Interrupted,
                    vec![
                        response_item("assistant asks: "),
                        Item::Tool(ToolItem {
                            id: Uuid::new_v4(),
                            name: "approval".to_string(),
                            status: ToolItemStatus::Completed,
                            input: "Need approval?".to_string(),
                            output: Some("approved".to_string()),
                        }),
                    ],
                ),
                user_turn_with_items(&["follow up", "with detail"], UserTurnStatus::Submitting),
                user_turn("future", UserTurnStatus::Pending),
            ],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![
                PromptTurn::User {
                    content: "processed".to_string(),
                },
                PromptTurn::Assistant {
                    content: "assistant asks: \n\n[tool: approval]\ninput: Need approval?\noutput: approved".to_string(),
                },
                PromptTurn::User {
                    content: "follow up\n\nwith detail".to_string(),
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
            prompt_turns_for_pending_call(&session),
            vec![PromptTurn::Assistant {
                content: "hello world".to_string(),
            }]
        );
    }

    #[test]
    fn summary_and_non_terminal_tool_placeholders_are_excluded() {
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
                            status: ToolItemStatus::Running,
                            input: "pwd".to_string(),
                            output: None,
                        }),
                    ],
                ),
            ],
            ..Session::default()
        };

        assert!(prompt_turns_for_pending_call(&session).is_empty());
    }
}
