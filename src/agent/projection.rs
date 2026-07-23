use crate::agent::types::{
    AssistantTurn, Item, Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserTurnStatus,
};
use crate::instructions::InstructionSet;
use crate::prompt::{PLAN_MODE_ID, PromptMode, SystemContext};

const MAX_TOOL_INPUT_CHARS: usize = 8_000;
const MAX_TOOL_OUTPUT_CHARS: usize = 24_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptTurn {
    User {
        content: String,
    },
    Assistant {
        content: String,
    },
    Reasoning {
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolOutput {
        call_id: String,
        output: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptProjection {
    system_context: SystemContext,
    turns: Vec<PromptTurn>,
    tool_names: Vec<String>,
}

impl PromptProjection {
    pub fn new(system_context: SystemContext, turns: Vec<PromptTurn>) -> Self {
        Self {
            system_context,
            turns,
            tool_names: all_tool_names(),
        }
    }

    pub fn with_tool_names(mut self, tool_names: Vec<String>) -> Self {
        self.tool_names = tool_names;
        self
    }

    pub fn system_context(&self) -> &SystemContext {
        &self.system_context
    }

    pub fn turns(&self) -> &[PromptTurn] {
        &self.turns
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tool_names.clone()
    }

    pub(crate) fn has_tool(&self, name: &str) -> bool {
        self.tool_names.iter().any(|tool_name| tool_name == name)
    }
}

pub fn prompt_projection_for_pending_call_with_instructions(
    mode: &PromptMode,
    instructions: &InstructionSet,
    session: &Session,
) -> PromptProjection {
    let system_context =
        SystemContext::from_prompt_body_and_instructions(mode.prompt(), instructions);
    PromptProjection::new(system_context, prompt_turns_for_pending_call(session))
        .with_tool_names(tool_names_for_mode(mode))
}

fn tool_names_for_mode(mode: &PromptMode) -> Vec<String> {
    if mode.id() == PLAN_MODE_ID {
        vec!["read".to_string()]
    } else {
        all_tool_names()
    }
}

fn all_tool_names() -> Vec<String> {
    vec![
        "read".to_string(),
        "write".to_string(),
        "edit".to_string(),
        "shell".to_string(),
    ]
}

pub fn prompt_turns_for_pending_call(session: &Session) -> Vec<PromptTurn> {
    let mut prompt = Vec::new();

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if user.status() == UserTurnStatus::Pending {
                    continue;
                }

                let content = user.text();
                if !content.is_empty() {
                    prompt.push(PromptTurn::User { content });
                }
            }
            Turn::Assistant(assistant) if assistant.status != TurnStatus::Streaming => {
                prompt.extend(prompt_assistant_turns(assistant));
            }
            Turn::Assistant(_) | Turn::Summary(_) => {}
        }
    }

    prompt
}

fn prompt_assistant_turns(assistant: &AssistantTurn) -> Vec<PromptTurn> {
    let mut turns = Vec::new();
    let mut blocks = Vec::new();
    let mut response = String::new();

    let flush_text =
        |turns: &mut Vec<PromptTurn>, blocks: &mut Vec<String>, response: &mut String| {
            if !response.is_empty() {
                blocks.push(std::mem::take(response));
            }
            if !blocks.is_empty() {
                turns.push(PromptTurn::Assistant {
                    content: std::mem::take(blocks).join("\n\n"),
                });
            }
        };

    for item in &assistant.items {
        match item {
            Item::Response(chunk) => response.push_str(&chunk.text),
            Item::Reasoning(reasoning) => {
                flush_text(&mut turns, &mut blocks, &mut response);
                if reasoning.status == crate::agent::types::ReasoningItemStatus::Completed {
                    turns.push(PromptTurn::Reasoning {
                        provider_id: reasoning.provider_id().map(str::to_string),
                        summaries: reasoning.summaries(),
                        content: reasoning.content().to_vec(),
                        encrypted_content: reasoning.encrypted_content().map(str::to_string),
                    });
                }
            }
            Item::Tool(tool) => {
                if let Some((call, result)) = prompt_tool_item_call_and_result(tool) {
                    flush_text(&mut turns, &mut blocks, &mut response);
                    turns.push(call);
                    turns.push(result);
                } else {
                    if !response.is_empty() {
                        blocks.push(std::mem::take(&mut response));
                    }
                    if let Some(block) = prompt_tool_item_text(tool) {
                        blocks.push(block);
                    }
                }
            }
        }
    }

    flush_text(&mut turns, &mut blocks, &mut response);
    turns
}

fn prompt_tool_item_call_and_result(tool: &ToolItem) -> Option<(PromptTurn, PromptTurn)> {
    let call_id = tool.call_id.as_ref()?;
    let output = tool.output.as_ref()?;
    match tool.status {
        ToolItemStatus::Completed | ToolItemStatus::Denied | ToolItemStatus::Failed => Some((
            PromptTurn::ToolCall {
                call_id: call_id.clone(),
                name: tool.name.clone(),
                arguments: tool.input.clone(),
            },
            PromptTurn::ToolOutput {
                call_id: call_id.clone(),
                output: output.clone(),
            },
        )),
        ToolItemStatus::Pending
        | ToolItemStatus::AwaitingApproval
        | ToolItemStatus::Approved
        | ToolItemStatus::Running
        | ToolItemStatus::Cancelled
        | ToolItemStatus::Interrupted => None,
    }
}

fn prompt_tool_item_text(tool: &ToolItem) -> Option<String> {
    if tool.call_id.is_some() {
        return None;
    }

    match tool.status {
        ToolItemStatus::Completed => Some(format!(
            "[tool: {}]\ninput: {}\noutput: {}",
            tool.name,
            bounded_tool_text(&tool.input, MAX_TOOL_INPUT_CHARS),
            bounded_tool_text(tool.output.as_deref().unwrap_or(""), MAX_TOOL_OUTPUT_CHARS)
        )),
        ToolItemStatus::Failed => Some(format!(
            "[tool: {}]\ninput: {}\nerror: {}",
            tool.name,
            bounded_tool_text(&tool.input, MAX_TOOL_INPUT_CHARS),
            bounded_tool_text(
                tool.output.as_deref().unwrap_or("failed"),
                MAX_TOOL_OUTPUT_CHARS
            )
        )),
        ToolItemStatus::Cancelled => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: cancelled",
            tool.name,
            bounded_tool_text(&tool.input, MAX_TOOL_INPUT_CHARS)
        )),
        ToolItemStatus::Denied => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: denied",
            tool.name,
            bounded_tool_text(&tool.input, MAX_TOOL_INPUT_CHARS)
        )),
        ToolItemStatus::Pending
        | ToolItemStatus::AwaitingApproval
        | ToolItemStatus::Approved
        | ToolItemStatus::Running
        | ToolItemStatus::Interrupted => None,
    }
}

fn bounded_tool_text(text: &str, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }

    let visible = text.chars().take(max_chars).collect::<String>();
    format!(
        "{visible}\n... [truncated, {} chars omitted]",
        total_chars - max_chars
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Session,
        SummaryTurn, ToolItem, ToolItemStatus, Turn, TurnStatus, UserItem, UserTurn,
        UserTurnStatus,
    };
    use crate::prompt::PromptMode;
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

    fn reasoning_item(summary: &str, encrypted_content: Option<&str>) -> Item {
        let mut item = ReasoningItem::new(summary, ReasoningItemStatus::Completed);
        item.provider_id = Some("rs_1".to_string());
        item.encrypted_content = encrypted_content.map(str::to_string);
        Item::Reasoning(item)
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
                            provider_item_id: None,
                            call_id: None,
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
                        reasoning_item("hidden", Some("encrypted")),
                        Item::Tool(ToolItem {
                            id: Uuid::new_v4(),
                            provider_item_id: None,
                            call_id: None,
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

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![PromptTurn::Reasoning {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["hidden".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }]
        );
    }

    #[test]
    fn denied_tool_items_project_their_denial_status() {
        let tool = ToolItem {
            id: Uuid::nil(),
            provider_item_id: None,
            call_id: None,
            name: "shell".to_string(),
            status: ToolItemStatus::Denied,
            input: "pwd".to_string(),
            output: Some("denied by user".to_string()),
        };

        assert_eq!(
            prompt_tool_item_text(&tool),
            Some("[tool: shell]\ninput: pwd\nstatus: denied".to_string())
        );
    }

    #[test]
    fn correlated_settled_tool_items_project_native_call_and_result_pairs() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: None,
                        call_id: Some("call_completed".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Completed,
                        input: r#"{"command":"pwd"}"#.to_string(),
                        output: Some(r#"{"status":"completed"}"#.to_string()),
                    }),
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: None,
                        call_id: Some("call_denied".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Denied,
                        input: r#"{"command":"rm -rf /"}"#.to_string(),
                        output: Some(
                            r#"{"status":"denied","message":"denied by user"}"#.to_string(),
                        ),
                    }),
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: None,
                        call_id: Some("call_failed".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Failed,
                        input: "invalid json".to_string(),
                        output: Some(r#"{"status":"error"}"#.to_string()),
                    }),
                ],
            )],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![
                PromptTurn::ToolCall {
                    call_id: "call_completed".to_string(),
                    name: "shell".to_string(),
                    arguments: r#"{"command":"pwd"}"#.to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_completed".to_string(),
                    output: r#"{"status":"completed"}"#.to_string(),
                },
                PromptTurn::ToolCall {
                    call_id: "call_denied".to_string(),
                    name: "shell".to_string(),
                    arguments: r#"{"command":"rm -rf /"}"#.to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_denied".to_string(),
                    output: r#"{"status":"denied","message":"denied by user"}"#.to_string(),
                },
                PromptTurn::ToolCall {
                    call_id: "call_failed".to_string(),
                    name: "shell".to_string(),
                    arguments: "invalid json".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_failed".to_string(),
                    output: r#"{"status":"error"}"#.to_string(),
                },
            ]
        );
    }

    #[test]
    fn correlated_in_flight_and_interrupted_tool_items_are_excluded() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                [
                    ToolItemStatus::AwaitingApproval,
                    ToolItemStatus::Running,
                    ToolItemStatus::Cancelled,
                    ToolItemStatus::Interrupted,
                ]
                .into_iter()
                .map(|status| {
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: None,
                        call_id: Some("call_123".to_string()),
                        name: "shell".to_string(),
                        status,
                        input: "pwd".to_string(),
                        output: Some("partial".to_string()),
                    })
                })
                .collect(),
            )],
            ..Session::default()
        };

        assert!(prompt_turns_for_pending_call(&session).is_empty());
    }

    #[test]
    fn correlated_settled_tool_items_without_results_are_excluded() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(ToolItem {
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: Some("call_123".to_string()),
                    name: "shell".to_string(),
                    status: ToolItemStatus::Failed,
                    input: "invalid json".to_string(),
                    output: None,
                })],
            )],
            ..Session::default()
        };

        assert!(prompt_turns_for_pending_call(&session).is_empty());
    }

    #[test]
    fn prompt_projection_contains_rendered_system_context() {
        let mode = PromptMode::new("review", "Review", "review prompt\r\n\r\n").unwrap();
        let session = Session::default();

        let instructions = InstructionSet::default();
        let projection =
            prompt_projection_for_pending_call_with_instructions(&mode, &instructions, &session);

        assert_eq!(projection.system_context().rendered(), "review prompt\n");
    }

    #[test]
    fn prompt_projection_limits_plan_mode_to_read_and_keeps_custom_modes_full_access() {
        let session = Session::default();
        let instructions = InstructionSet::default();
        let plan = PromptMode::new("plan", "Plan", "plan").unwrap();
        let custom = PromptMode::new("review", "Review", "review").unwrap();

        assert_eq!(
            prompt_projection_for_pending_call_with_instructions(&plan, &instructions, &session)
                .tool_names(),
            ["read"]
        );
        assert_eq!(
            prompt_projection_for_pending_call_with_instructions(&custom, &instructions, &session)
                .tool_names(),
            ["read", "write", "edit", "shell"]
        );
    }

    #[test]
    fn prompt_projection_composes_instruction_files_into_system_context() {
        let mode = PromptMode::new("review", "Review", "review prompt").unwrap();
        let instructions = InstructionSet::new(vec![crate::instructions::InstructionFile::new(
            crate::instructions::InstructionScope::Global,
            "AGENTS.md",
            "global instruction",
        )]);
        let session = Session::default();

        let projection =
            prompt_projection_for_pending_call_with_instructions(&mode, &instructions, &session);

        assert_eq!(
            projection.system_context().rendered(),
            concat!(
                "review prompt\n\n",
                "## Instruction File: global - AGENTS.md\n\n",
                "global instruction\n",
                "## End Instruction File: global - AGENTS.md\n"
            )
        );
    }

    #[test]
    fn prompt_projection_keeps_session_turns_dynamic_and_ordered() {
        let session = Session {
            turns: vec![
                user_turn("processed", UserTurnStatus::Done),
                assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
                user_turn("selected", UserTurnStatus::Submitting),
                user_turn("future", UserTurnStatus::Pending),
            ],
            ..Session::default()
        };
        let mode = PromptMode::new("review", "Review", "review prompt").unwrap();

        let instructions = InstructionSet::default();
        let projection =
            prompt_projection_for_pending_call_with_instructions(&mode, &instructions, &session);

        assert_eq!(
            projection.turns(),
            &[
                PromptTurn::User {
                    content: "processed".to_string(),
                },
                PromptTurn::Assistant {
                    content: "reply".to_string(),
                },
                PromptTurn::User {
                    content: "selected".to_string(),
                },
            ]
        );
    }

    #[test]
    fn prompt_projection_preserves_turn_exclusion_rules() {
        let session = Session {
            turns: vec![
                Turn::Summary(SummaryTurn {
                    id: Uuid::new_v4(),
                    started_at: timestamp(),
                    ended_at: timestamp(),
                    summary: "summary".to_string(),
                }),
                assistant_turn(TurnStatus::Streaming, vec![response_item("live")]),
                assistant_turn(
                    TurnStatus::Finalized,
                    vec![
                        reasoning_item("thinking", Some("encrypted")),
                        Item::Tool(ToolItem {
                            id: Uuid::new_v4(),
                            provider_item_id: None,
                            call_id: None,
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
        let mode = PromptMode::new("review", "Review", "review prompt").unwrap();

        let instructions = InstructionSet::default();
        let projection =
            prompt_projection_for_pending_call_with_instructions(&mode, &instructions, &session);

        assert_eq!(
            projection.turns(),
            &[
                PromptTurn::Reasoning {
                    provider_id: Some("rs_1".to_string()),
                    summaries: vec!["thinking".to_string()],
                    content: Vec::new(),
                    encrypted_content: Some("encrypted".to_string()),
                },
                PromptTurn::Assistant {
                    content: "[tool: bash]\ninput: pwd\noutput: /tmp".to_string(),
                },
            ]
        );
    }

    #[test]
    fn prompt_projection_bounds_large_tool_input_and_output() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(ToolItem {
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "read".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "i".repeat(MAX_TOOL_INPUT_CHARS + 2),
                    output: Some("o".repeat(MAX_TOOL_OUTPUT_CHARS + 3)),
                })],
            )],
            ..Session::default()
        };

        let prompt = prompt_turns_for_pending_call(&session);
        let PromptTurn::Assistant { content } = &prompt[0] else {
            panic!("expected assistant prompt turn");
        };

        assert!(content.contains("... [truncated, 2 chars omitted]"));
        assert!(content.contains("... [truncated, 3 chars omitted]"));
    }

    #[test]
    fn provider_tool_items_project_native_call_and_output_in_item_order() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![
                    response_item("before"),
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: Some("fc_1".to_string()),
                        call_id: Some("call_1".to_string()),
                        name: "read".to_string(),
                        status: ToolItemStatus::Completed,
                        input: "{\"path\":\"src/lib.rs\"}".to_string(),
                        output: Some("Read lines 1-1 from src/lib.rs.".to_string()),
                    }),
                    response_item("after"),
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        provider_item_id: Some("fc_2".to_string()),
                        call_id: Some("call_2".to_string()),
                        name: "write".to_string(),
                        status: ToolItemStatus::Failed,
                        input: "{\"path\":\"src/lib.rs\",\"content\":\"x\"}".to_string(),
                        output: Some("Error [io]: failed".to_string()),
                    }),
                ],
            )],
            ..Session::default()
        };

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![
                PromptTurn::Assistant {
                    content: "before".to_string()
                },
                PromptTurn::ToolCall {
                    call_id: "call_1".to_string(),
                    name: "read".to_string(),
                    arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_1".to_string(),
                    output: "Read lines 1-1 from src/lib.rs.".to_string(),
                },
                PromptTurn::Assistant {
                    content: "after".to_string()
                },
                PromptTurn::ToolCall {
                    call_id: "call_2".to_string(),
                    name: "write".to_string(),
                    arguments: "{\"path\":\"src/lib.rs\",\"content\":\"x\"}".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_2".to_string(),
                    output: "Error [io]: failed".to_string(),
                },
            ]
        );
    }
}
