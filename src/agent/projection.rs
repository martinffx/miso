use crate::config::ToolLimits;
use std::collections::HashMap;

use crate::agent::file_reference::normalize_path;
use crate::agent::types::{
    AssistantTurn, Item, Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserTurnStatus,
};
use crate::instructions::InstructionSet;
use crate::prompt::{PromptMode, SystemContext};
use crate::tool::{ReadArguments, ToolDefinition, ToolRegistry};

#[cfg(test)]
const MAX_TOOL_INPUT_CHARS: usize = 8_000;
#[cfg(test)]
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
    runtime_context: RuntimeContext,
    turns: Vec<PromptTurn>,
    tool_definitions: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct RuntimeContext {
    pub todos: Vec<crate::agent::todo::TodoItem>,
}

impl PromptProjection {
    pub fn new(system_context: SystemContext, turns: Vec<PromptTurn>) -> Self {
        Self {
            system_context,
            runtime_context: RuntimeContext::default(),
            turns,
            tool_definitions: Vec::new(),
        }
    }

    pub fn with_tool_definitions(mut self, definitions: Vec<ToolDefinition>) -> Self {
        self.tool_definitions = definitions;
        self
    }

    pub fn with_runtime_context(mut self, context: RuntimeContext) -> Self {
        self.runtime_context = context;
        self
    }

    pub fn runtime_context(&self) -> &RuntimeContext {
        &self.runtime_context
    }

    pub fn tool_definitions(&self) -> &[ToolDefinition] {
        &self.tool_definitions
    }

    pub fn system_context(&self) -> &SystemContext {
        &self.system_context
    }

    pub fn turns(&self) -> &[PromptTurn] {
        &self.turns
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tool_definitions
            .iter()
            .map(|d| d.name.clone())
            .collect()
    }
}

pub fn prompt_projection_for_pending_call_with_instructions(
    mode: &PromptMode,
    instructions: &InstructionSet,
    session: &Session,
    registry: &ToolRegistry,
) -> PromptProjection {
    prompt_projection_with_limits(
        mode,
        instructions,
        session,
        registry,
        &ToolLimits::default(),
    )
}

pub fn prompt_projection_with_limits(
    mode: &PromptMode,
    instructions: &InstructionSet,
    session: &Session,
    registry: &ToolRegistry,
    limits: &ToolLimits,
) -> PromptProjection {
    let system_context =
        SystemContext::from_prompt_body_and_instructions(mode.prompt(), instructions);
    PromptProjection::new(system_context, prompt_turns_with_limits(session, limits))
        .with_runtime_context(RuntimeContext {
            todos: session.todos().to_vec(),
        })
        .with_tool_definitions(registry.eligible_definitions(mode.id()).cloned().collect())
}

pub fn prompt_turns_for_pending_call(session: &Session) -> Vec<PromptTurn> {
    prompt_turns_with_limits(session, &ToolLimits::default())
}

pub fn prompt_turns_with_limits(session: &Session, limits: &ToolLimits) -> Vec<PromptTurn> {
    let mut prompt = Vec::new();
    if let Some(metadata) = session.delegation() {
        prompt.push(PromptTurn::User {
            content: format!(
                "Delegating assistant assignment (parent Session {}):\n{}",
                metadata.delegating_session_id, metadata.assignment.text,
            ),
        });
    }
    let mut snapshots = HashMap::new();
    let mut skill_bodies = HashMap::new();

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if matches!(
                    user.status(),
                    UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
                ) {
                    continue;
                }

                let content = user.text();
                if !content.is_empty() {
                    prompt.push(PromptTurn::User { content });
                }
                for tool in user.tool_items() {
                    if let (Some(call_id), Some(output)) = (&tool.call_id, tool.model_output()) {
                        let output = projected_skill_output(tool, output, &mut skill_bodies);
                        if tool.name == "read"
                            && let Ok(arguments) =
                                serde_json::from_str::<ReadArguments>(&tool.input)
                            && let Ok(path) = normalize_path(&arguments.path)
                        {
                            if let Some(hash) = tool.source_sha256.as_deref() {
                                let snapshot =
                                    (hash, arguments.offset, arguments.limit, output.clone());
                                if snapshots.insert(path, snapshot.clone()) == Some(snapshot) {
                                    continue;
                                }
                            } else {
                                snapshots.remove(&path);
                            }
                        }
                        prompt.push(PromptTurn::ToolCall {
                            call_id: call_id.clone(),
                            name: tool.name.clone(),
                            arguments: tool.input.clone(),
                        });
                        prompt.push(PromptTurn::ToolOutput {
                            call_id: call_id.clone(),
                            output: output.clone(),
                        });
                    }
                }
            }
            Turn::Assistant(assistant) if assistant.attribution.is_some() => {
                let attribution = assistant.attribution.as_ref().expect("attributed turn");
                if attribution.delivery != crate::agent::types::ResultDeliveryState::Pending {
                    // Child output is untrusted input data, never root assistant speech or instructions.
                    let truncated = attribution.outcome.response().chars().count()
                        > limits.projection_tool_output_chars;
                    let outcome =
                        bounded_outcome(&attribution.outcome, limits.projection_tool_output_chars);
                    let pointer = if truncated {
                        format!(
                            "\n(Full transcript in child Session {}.)",
                            attribution.child_session_id
                        )
                    } else {
                        String::new()
                    };
                    prompt.push(PromptTurn::User {
                        content: format!(
                            "Delegated result (input data) from {} [{}], child {}:\n{}{pointer}",
                            attribution.label,
                            attribution.definition,
                            attribution.child_session_id,
                            serde_json::to_string(&outcome).expect("serializable outcome"),
                        ),
                    });
                }
            }
            Turn::Assistant(assistant) if assistant.status != TurnStatus::Streaming => {
                prompt.extend(prompt_assistant_turns(assistant, limits, &mut skill_bodies));
                for item in &assistant.items {
                    let Item::Tool(tool) = item else { continue };
                    if !matches!(tool.name.as_str(), "write" | "edit")
                        || matches!(
                            tool.status,
                            ToolItemStatus::Pending | ToolItemStatus::Running
                        )
                    {
                        continue;
                    }
                    // Failed or cancelled mutations may still have changed a file before
                    // their outcome became durable; conservatively invalidate reuse.
                    let path = serde_json::from_str::<serde_json::Value>(&tool.input)
                        .ok()
                        .and_then(|arguments| {
                            arguments
                                .get("path")?
                                .as_str()
                                .and_then(|path| normalize_path(path).ok())
                        });
                    if let Some(path) = path {
                        snapshots.remove(&path);
                    } else {
                        snapshots.clear();
                    }
                }
            }
            Turn::Assistant(_) | Turn::Summary(_) => {}
        }
    }

    prompt
}

fn prompt_assistant_turns(
    assistant: &AssistantTurn,
    limits: &ToolLimits,
    skill_bodies: &mut HashMap<(String, String), String>,
) -> Vec<PromptTurn> {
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
                if let Some((call, result)) = prompt_tool_item_call_and_result(tool, skill_bodies) {
                    flush_text(&mut turns, &mut blocks, &mut response);
                    turns.push(call);
                    turns.push(result);
                } else {
                    if !response.is_empty() {
                        blocks.push(std::mem::take(&mut response));
                    }
                    if let Some(block) = prompt_tool_item_text(tool, limits) {
                        blocks.push(block);
                    }
                }
            }
        }
    }

    flush_text(&mut turns, &mut blocks, &mut response);
    turns
}

fn prompt_tool_item_call_and_result(
    tool: &ToolItem,
    skill_bodies: &mut HashMap<(String, String), String>,
) -> Option<(PromptTurn, PromptTurn)> {
    let call_id = tool.call_id.as_ref()?;
    let output = tool.model_output()?;
    match tool.status {
        ToolItemStatus::Completed | ToolItemStatus::Denied | ToolItemStatus::Failed => Some((
            PromptTurn::ToolCall {
                call_id: call_id.clone(),
                name: tool.name.clone(),
                arguments: tool.input.clone(),
            },
            PromptTurn::ToolOutput {
                call_id: call_id.clone(),
                output: projected_skill_output(tool, output, skill_bodies),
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

// This state is local to the projected history, shared by both invocation origins.
fn projected_skill_output(
    tool: &ToolItem,
    original: String,
    bodies: &mut HashMap<(String, String), String>,
) -> String {
    if tool.name != "skill" || tool.status != ToolItemStatus::Completed {
        return original;
    }
    let Some(result) = tool.result() else {
        return original;
    };
    let Some(output) = result.output.as_ref() else {
        return original;
    };
    let Some(data) = output.data.as_ref() else {
        return original;
    };
    let (Some(name), Some(directory)) = (
        data.get("name").and_then(|v| v.as_str()),
        data.get("base_directory").and_then(|v| v.as_str()),
    ) else {
        return original;
    };
    let identity = (name.to_string(), directory.to_string());
    let Some(hash) = output
        .source_sha256
        .as_ref()
        .or(tool.source_sha256.as_ref())
    else {
        bodies.remove(&identity);
        return original;
    };
    if bodies.insert(identity, hash.clone()).as_ref() != Some(hash) {
        return original;
    }
    let mut reference = result.clone();
    reference.output.as_mut().unwrap().text =
        "Use the previously loaded instructions for this skill; the body is unchanged.".into();
    reference.model_content()
}

fn prompt_tool_item_text(tool: &ToolItem, limits: &ToolLimits) -> Option<String> {
    if tool.call_id.is_some() {
        return None;
    }

    match tool.status {
        ToolItemStatus::Completed => Some(format!(
            "[tool: {}]\ninput: {}\noutput: {}",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars),
            bounded_tool_text(
                tool.model_output().as_deref().unwrap_or(""),
                limits.projection_tool_output_chars
            )
        )),
        ToolItemStatus::Failed => Some(format!(
            "[tool: {}]\ninput: {}\nerror: {}",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars),
            bounded_tool_text(
                tool.model_output().as_deref().unwrap_or("failed"),
                limits.projection_tool_output_chars
            )
        )),
        ToolItemStatus::Cancelled => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: cancelled",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars)
        )),
        ToolItemStatus::Denied => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: denied",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars)
        )),
        ToolItemStatus::Pending
        | ToolItemStatus::AwaitingApproval
        | ToolItemStatus::Approved
        | ToolItemStatus::Running
        | ToolItemStatus::Interrupted => None,
    }
}

/// Bounds the outcome's response text before serializing, so truncation never
/// cuts the JSON mid-escape.
fn bounded_outcome(
    outcome: &crate::agent::types::RunOutcome,
    max_chars: usize,
) -> crate::agent::types::RunOutcome {
    use crate::agent::types::RunOutcome;
    let bounded = bounded_tool_text(outcome.response(), max_chars);
    match outcome {
        RunOutcome::Completed { .. } => RunOutcome::Completed { response: bounded },
        RunOutcome::Failed { error, .. } => RunOutcome::Failed {
            error: error.clone(),
            incomplete_response: bounded,
        },
        RunOutcome::Cancelled { .. } => RunOutcome::Cancelled {
            incomplete_response: bounded,
        },
        RunOutcome::Interrupted { .. } => RunOutcome::Interrupted {
            incomplete_response: bounded,
        },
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
pub(crate) fn test_registry() -> ToolRegistry {
    test_registry_at(std::path::Path::new("."))
}

#[cfg(test)]
pub(crate) fn test_registry_at(root: &std::path::Path) -> ToolRegistry {
    let mut registry = ToolRegistry::default();
    registry
        .register_all(crate::tool::file_tools(root, &crate::config::ToolLimits::default()).unwrap())
        .unwrap();
    registry
        .register_all(crate::agent::tools::shell_tools(
            std::env::current_dir().unwrap(),
            crate::agent::shell::resolved_shell(),
        ))
        .unwrap();
    registry
        .register(std::sync::Arc::new(
            crate::agent::tools::todo::TodoTool::default(),
        ))
        .unwrap();
    registry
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

    fn skill_snapshot(
        name: &str,
        directory: &str,
        body: &str,
        args: &str,
        assistant: bool,
    ) -> Turn {
        use sha2::Digest;
        let mut turn = snapshot_turn("unused", None, body, UserTurnStatus::Done);
        let Turn::User(user) = &mut turn else {
            unreachable!()
        };
        let tool = &mut user.tool_items[0];
        tool.name = "skill".into();
        tool.input = serde_json::json!({"name":name,"arguments":args}).to_string();
        tool.source_sha256 = Some(format!("{:x}", sha2::Sha256::digest(body)));
        tool.output = Some(crate::tool::ToolResult::from_execution(
            Ok(crate::tool::ToolOutput {
                text: body.into(),
                data: Some(Box::new(
                    serde_json::json!({"name":name,"base_directory":directory,"arguments":args}),
                )),
                source_sha256: tool.source_sha256.clone(),
                ui: None,
            }),
            true,
        ));
        if assistant {
            assistant_turn(TurnStatus::Finalized, vec![Item::Tool(tool.clone())])
        } else {
            turn
        }
    }

    #[test]
    fn skill_projection_references_unchanged_bodies_across_origins_with_current_arguments() {
        let turns = vec![
            skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "first", false),
            skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "second", true),
            skill_snapshot("review", "/deleted/review", "UNIQUE BODY B", "third", false),
            skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "fourth", true),
            skill_snapshot("review", "/other/review", "UNIQUE BODY A", "fifth", false),
            skill_snapshot("other", "/deleted/review", "UNIQUE BODY A", "sixth", true),
        ];
        let session = Session {
            turns,
            ..Session::default()
        };
        let original = serde_json::to_string(&session).unwrap();
        let projection = prompt_turns_for_pending_call(&session);
        let outputs: Vec<_> = projection
            .iter()
            .filter_map(|p| match p {
                PromptTurn::ToolOutput { output, .. } => Some(output),
                _ => None,
            })
            .collect();
        assert_eq!(outputs.len(), 6);
        assert!(outputs[0].contains("UNIQUE BODY A"));
        assert!(!outputs[1].contains("UNIQUE BODY A"));
        assert!(outputs[1].contains("previously loaded"));
        assert!(outputs[1].contains("second"));
        assert!(outputs[2].contains("UNIQUE BODY B"));
        assert!(
            outputs[3..]
                .iter()
                .all(|output| output.contains("UNIQUE BODY A"))
        );
        assert_eq!(
            projection
                .iter()
                .filter(|p| matches!(p, PromptTurn::ToolCall { .. }))
                .count(),
            6
        );
        assert_eq!(serde_json::to_string(&session).unwrap(), original);
        // A projection with no predecessor must include its first body in full.
        assert!(projected_outputs(vec![session.turns[1].clone()])[0].contains("UNIQUE BODY A"));
        let replay: Session = serde_json::from_str(&original).unwrap();
        assert_eq!(prompt_turns_for_pending_call(&replay), projection);
    }

    #[test]
    fn unprojected_skill_predecessors_do_not_suppress_body() {
        for status in [
            UserTurnStatus::Pending,
            UserTurnStatus::Ready,
            UserTurnStatus::Materializing,
        ] {
            let mut first = skill_snapshot("review", "/review", "body", "", false);
            let Turn::User(user) = &mut first else {
                unreachable!()
            };
            user.status = status;
            let outputs = projected_outputs(vec![
                first,
                skill_snapshot("review", "/review", "body", "", true),
            ]);
            assert_eq!(outputs.len(), 1);
            assert!(outputs[0].starts_with("body"));
        }
    }

    #[test]
    fn todo_runtime_context_uses_current_state_even_when_history_differs() {
        use crate::agent::todo::TodoUpdate;
        use crate::tool::{ToolOutput, ToolResult};
        let mut session = Session::default();
        session.start_assistant_turn();
        let snapshots = [
            serde_json::json!({"todos": [{"content": "settled last", "status": "in_progress"}]}),
            serde_json::json!({"todos": [{"content": "settled first", "status": "done"}]}),
        ];
        for (index, snapshot) in snapshots.iter().enumerate() {
            let id = session
                .append_provider_tool_call(
                    format!("p{index}"),
                    format!("c{index}"),
                    "todo",
                    snapshot.to_string(),
                )
                .unwrap();
            session
                .prepare_provider_tool(
                    id,
                    crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
                )
                .unwrap();
            session.start_provider_tool_item(id).unwrap();
            session
                .settle_provider_tool(
                    id,
                    ToolResult::from_execution(
                        Ok(ToolOutput {
                            data: Some(Box::new(snapshot.clone())),
                            ..Default::default()
                        }),
                        true,
                    ),
                )
                .unwrap();
        }
        session.todos = TodoUpdate::decode(snapshots[0].clone()).unwrap().todos;
        session.await_tool_response();
        let mode = PromptMode::new("code", "Code", "stable instructions").unwrap();
        for cleared in [false, true] {
            if cleared {
                session.todos.clear();
            }
            // Projection also works on a deserialized Session without replaying its history.
            let restored: Session =
                serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
            let before = restored.clone();
            let prompt = prompt_projection_for_pending_call_with_instructions(
                &mode,
                &InstructionSet::default(),
                &restored,
                &test_registry(),
            );
            assert_eq!(prompt.runtime_context().todos, restored.todos());
            assert_eq!(prompt.system_context().rendered(), "stable instructions\n");
            assert_eq!(
                prompt
                    .turns()
                    .iter()
                    .filter(|turn| matches!(
                        turn,
                        PromptTurn::ToolCall { .. } | PromptTurn::ToolOutput { .. }
                    ))
                    .count(),
                4
            );
            assert_eq!(restored, before);
        }
    }

    #[test]
    fn child_results_are_attributed_input_only_after_selection() {
        use crate::agent::types::{ResultAttribution, ResultDeliveryState, RunOutcome};
        let full_answer =
            "First finding\nSecond finding\nThird finding\nFourth finding\nFinal recommendation";
        let mut result = assistant_turn(TurnStatus::Finalized, vec![response_item(full_answer)]);
        let Turn::Assistant(turn) = &mut result else {
            unreachable!()
        };
        turn.attribution = Some(ResultAttribution {
            child_session_id: Uuid::new_v4(),
            definition: "general".into(),
            color: Some(crate::agent::types::AgentColor::Purple),
            label: "Inspector".into(),
            outcome: RunOutcome::Failed {
                error: "lost connection".into(),
                incomplete_response: full_answer.into(),
            },
            delivery: ResultDeliveryState::Pending,
        });
        let mut session = Session {
            turns: vec![result],
            ..Session::default()
        };
        assert!(prompt_turns_for_pending_call(&session).is_empty());
        session.select_child_results(true);
        let projected = prompt_turns_for_pending_call(&session);
        assert!(
            matches!(&projected[..], [PromptTurn::User { content }] if content.contains("Inspector") && content.contains("lost connection") && content.contains(&serde_json::to_string(full_answer).unwrap()) && content.contains("Failed"))
        );
    }

    #[test]
    fn oversized_child_response_is_truncated_and_points_to_the_child_session() {
        use crate::agent::types::{ResultAttribution, ResultDeliveryState, RunOutcome};
        let huge_answer = "a".repeat(50);
        let mut result = assistant_turn(TurnStatus::Finalized, vec![response_item(&huge_answer)]);
        let Turn::Assistant(turn) = &mut result else {
            unreachable!()
        };
        let child_session_id = Uuid::new_v4();
        turn.attribution = Some(ResultAttribution {
            child_session_id,
            definition: "general".into(),
            color: None,
            label: "Inspector".into(),
            outcome: RunOutcome::Completed {
                response: huge_answer.clone(),
            },
            delivery: ResultDeliveryState::Submitting,
        });
        let session = Session {
            turns: vec![result],
            ..Session::default()
        };
        let limits = crate::config::ToolLimits {
            projection_tool_output_chars: 10,
            ..Default::default()
        };
        let projected = prompt_turns_with_limits(&session, &limits);
        let [PromptTurn::User { content }] = &projected[..] else {
            unreachable!("expected exactly one projected turn")
        };
        assert!(!content.contains(&huge_answer));
        assert!(content.contains("[truncated, 40 chars omitted]"));
        assert!(content.contains(&format!(
            "Full transcript in child Session {child_session_id}"
        )));
    }

    #[test]
    fn stored_results_project_without_registration_and_exclude_presentation_metadata() {
        use crate::tool::{ToolOutput, ToolResult};
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call("p", "c", "retired_runtime_tool", "{}")
            .unwrap();
        session
            .prepare_provider_tool(id, crate::tool::GateRequest::new(serde_json::json!({})))
            .unwrap();
        session.start_provider_tool_item(id).unwrap();
        session
            .settle_provider_tool(
                id,
                ToolResult::from_execution(
                    Ok(ToolOutput {
                        text: "stored text".into(),
                        data: Some(Box::new(serde_json::json!({"answer":42}))),
                        ui: Some(Box::new(serde_json::json!({"label":"presentation only"}))),
                        source_sha256: None,
                    }),
                    true,
                ),
            )
            .unwrap();
        session.finalize_assistant_turn().unwrap();
        let stored: Session =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        let projection = prompt_projection_for_pending_call_with_instructions(
            &PromptMode::new("code", "Code", "instructions").unwrap(),
            &InstructionSet::default(),
            &stored,
            &ToolRegistry::default(),
        );
        assert!(projection.tool_definitions().is_empty());
        assert_eq!(
            projection.turns(),
            &[
                PromptTurn::ToolCall {
                    call_id: "c".into(),
                    name: "retired_runtime_tool".into(),
                    arguments: "{}".into()
                },
                PromptTurn::ToolOutput {
                    call_id: "c".into(),
                    output: "stored text\n{\"answer\":42}".into()
                },
            ]
        );
    }

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn user_turn(text: &str, status: UserTurnStatus) -> Turn {
        Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: timestamp(),
            items: vec![UserItem {
                skill_request: None,
                text: text.to_string(),
            }],
            tool_items: Vec::new(),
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
                    skill_request: None,
                    text: (*text).to_string(),
                })
                .collect(),
            tool_items: Vec::new(),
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
            attribution: None,
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: matches!(status, TurnStatus::Finalized | TurnStatus::Interrupted)
                .then_some(timestamp()),
            items,
            status,
        })
    }

    fn snapshot_turn(path: &str, hash: Option<&str>, output: &str, status: UserTurnStatus) -> Turn {
        let Turn::User(mut user) = user_turn(&format!("use @{path}"), status) else {
            unreachable!()
        };
        user.tool_items.push(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            provider_item_id: None,
            call_id: Some(Uuid::new_v4().to_string()),
            name: "read".to_string(),
            input: serde_json::to_string(&crate::tool::ReadArguments::new(path)).unwrap(),
            output: (Some(output.to_string())).map(|text| {
                crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
            }),
            source_sha256: hash.map(str::to_string),
            status: ToolItemStatus::Completed,
        });
        Turn::User(user)
    }

    fn projected_outputs(turns: Vec<Turn>) -> Vec<String> {
        prompt_turns_for_pending_call(&Session {
            turns,
            ..Session::default()
        })
        .into_iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { output, .. } => Some(output),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn unchanged_snapshots_reuse_normalized_path_across_submitting_turns_and_replay() {
        let session = Session {
            turns: vec![
                snapshot_turn("missing/file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn(
                    "./missing//file",
                    Some("a"),
                    "A",
                    UserTurnStatus::Submitting,
                ),
                snapshot_turn("missing/file", Some("a"), "A", UserTurnStatus::Submitting),
            ],
            ..Session::default()
        };
        let restored: Session =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        let prompt = prompt_turns_for_pending_call(&restored);
        assert_eq!(prompt.len(), 5); // Three User messages and one call/output pair.
        assert_eq!(
            prompt
                .iter()
                .filter(|turn| matches!(turn, PromptTurn::User { .. }))
                .count(),
            3
        );
        assert_eq!(prompt, prompt_turns_for_pending_call(&session));
    }

    #[test]
    fn file_versions_compare_with_latest_snapshot_including_reversions() {
        assert_eq!(
            projected_outputs(vec![
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("file", Some("b"), "B", UserTurnStatus::Done),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
            ]),
            ["A", "B", "A"]
        );
    }

    #[test]
    fn snapshots_require_matching_options_output_and_whole_file_hash() {
        let mut offset = snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done);
        let Turn::User(user) = &mut offset else {
            unreachable!()
        };
        user.tool_items[0].input = r#"{"path":"file","offset":2,"limit":2000}"#.to_string();
        let mut limit = snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done);
        let Turn::User(user) = &mut limit else {
            unreachable!()
        };
        user.tool_items[0].input = r#"{"path":"file","offset":2,"limit":100}"#.to_string();
        assert_eq!(
            projected_outputs(vec![
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done),
                offset,
                limit,
                snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done),
                snapshot_turn(
                    "file",
                    Some("b"),
                    "different rendering",
                    UserTurnStatus::Submitting
                ),
            ]),
            ["A", "A", "A", "A", "A", "different rendering"]
        );
    }

    #[test]
    fn legacy_snapshots_invalidate_reuse_and_distinct_paths_remain_distinct() {
        assert_eq!(
            projected_outputs(vec![
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("file", None, "A", UserTurnStatus::Done),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("alias", Some("a"), "A", UserTurnStatus::Submitting),
            ]),
            ["A", "A", "A", "A"]
        );
        assert_eq!(
            projected_outputs(vec![snapshot_turn(
                "file",
                Some("a"),
                "A",
                UserTurnStatus::Submitting
            )]),
            ["A"]
        );
    }

    #[test]
    fn excluded_turns_do_not_establish_or_replace_snapshot_baselines() {
        assert_eq!(
            projected_outputs(vec![
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Pending),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Materializing),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Ready),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("file", Some("b"), "B", UserTurnStatus::Ready),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
            ]),
            ["A"]
        );
    }

    #[test]
    fn provider_mutations_invalidate_only_identifiable_paths() {
        for (name, input, expected) in [
            (
                "write",
                r#"{"path":"./file","content":"A"}"#,
                vec!["A", "B", "written", "A"],
            ),
            (
                "edit",
                r#"{"path":"file","old_string":"A","new_string":"A"}"#,
                vec!["A", "B", "written", "A"],
            ),
            ("write", "invalid", vec!["A", "B", "written", "A", "B"]),
        ] {
            let mutation = Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                source_sha256: None,
                call_id: Some("mutation".to_string()),
                name: name.to_string(),
                input: input.to_string(),
                output: (Some("written".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
                status: ToolItemStatus::Completed,
            });
            assert_eq!(
                projected_outputs(vec![
                    snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                    snapshot_turn("other", Some("b"), "B", UserTurnStatus::Done),
                    assistant_turn(TurnStatus::Finalized, vec![mutation]),
                    snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
                    snapshot_turn("other", Some("b"), "B", UserTurnStatus::Submitting),
                ]),
                expected
            );
        }
    }

    #[test]
    fn user_snapshots_project_as_ordered_native_pairs_without_rereading() {
        let mut turns = Vec::new();
        let mut expected = Vec::new();
        for (index, status) in [
            UserTurnStatus::Done,
            UserTurnStatus::Submitting,
            UserTurnStatus::Submitting,
            UserTurnStatus::Pending,
            UserTurnStatus::Materializing,
            UserTurnStatus::Ready,
        ]
        .into_iter()
        .enumerate()
        {
            // These paths do not exist; projection must use stored output verbatim.
            let text = format!("use @missing-{index}.txt");
            let Turn::User(mut user) = user_turn(&text, status) else {
                unreachable!()
            };
            if matches!(status, UserTurnStatus::Done | UserTurnStatus::Submitting) {
                expected.push(PromptTurn::User { content: text });
            }
            for sequence in 0..2 {
                let call_id = format!("synthetic-{index}-{sequence}");
                let input = format!(
                    r#"{{"path":"missing-{index}-{sequence}.txt","offset":1,"limit":2000}}"#
                );
                let output = format!("stored snapshot {index}-{sequence}\n{}", "x".repeat(25_000));
                user.tool_items.push(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    source_sha256: None,
                    call_id: Some(call_id.clone()),
                    name: "read".to_string(),
                    input: input.clone(),
                    output: (Some(output.clone())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                    status: ToolItemStatus::Completed,
                });
                if matches!(status, UserTurnStatus::Done | UserTurnStatus::Submitting) {
                    expected.push(PromptTurn::ToolCall {
                        call_id: call_id.clone(),
                        name: "read".to_string(),
                        arguments: input,
                    });
                    expected.push(PromptTurn::ToolOutput { call_id, output });
                }
            }
            turns.push(Turn::User(user));
        }
        let session = Session {
            turns,
            ..Session::default()
        };
        let serialized = serde_json::to_string(&session).unwrap();
        let resumed: Session = serde_json::from_str(&serialized).unwrap();
        assert_eq!(prompt_turns_for_pending_call(&session), expected);
        assert_eq!(prompt_turns_for_pending_call(&resumed), expected);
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
    fn unprepared_user_turns_are_excluded_from_current_prompt() {
        let session = Session {
            turns: vec![
                user_turn("processed", UserTurnStatus::Done),
                assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
                user_turn("submitting one", UserTurnStatus::Submitting),
                user_turn("future", UserTurnStatus::Pending),
                user_turn("reading", UserTurnStatus::Materializing),
                user_turn("ready", UserTurnStatus::Ready),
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
                            format: crate::agent::types::ToolRecordFormat::V1,
                            canonical_arguments: None,
                            approval: None,
                            id: Uuid::new_v4(),
                            provider_item_id: None,
                            source_sha256: None,
                            call_id: None,
                            name: "approval".to_string(),
                            status: ToolItemStatus::Completed,
                            input: "Need approval?".to_string(),
                            output: (Some("approved".to_string())).map(|text| {
                                crate::agent::types::fixture_tool_result(
                                    ToolItemStatus::Completed,
                                    text,
                                )
                            }),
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
                            format: crate::agent::types::ToolRecordFormat::V1,
                            canonical_arguments: None,
                            approval: None,
                            id: Uuid::new_v4(),
                            provider_item_id: None,
                            source_sha256: None,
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
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::nil(),
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "shell".to_string(),
            status: ToolItemStatus::Denied,
            input: "pwd".to_string(),
            output: (Some("denied by user".to_string()))
                .map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Denied, text)),
        };

        assert_eq!(
            prompt_tool_item_text(&tool, &ToolLimits::default()),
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
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("call_completed".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Completed,
                        input: r#"{"command":"pwd"}"#.to_string(),
                        output: (Some(r#"{"status":"completed"}"#.to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(
                                ToolItemStatus::Completed,
                                text,
                            )
                        }),
                    }),
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("call_denied".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Denied,
                        input: r#"{"command":"rm -rf /"}"#.to_string(),
                        output: (Some("denied by user".to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(ToolItemStatus::Denied, text)
                        }),
                    }),
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("call_failed".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::Failed,
                        input: "invalid json".to_string(),
                        output: (Some(r#"{"status":"error"}"#.to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)
                        }),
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
                    output: "Denied: denied by user".to_string(),
                },
                PromptTurn::ToolCall {
                    call_id: "call_failed".to_string(),
                    name: "shell".to_string(),
                    arguments: "invalid json".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_failed".to_string(),
                    output: "Error [test_failure]: {\"status\":\"error\"}".to_string(),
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
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("call_123".to_string()),
                        name: "shell".to_string(),
                        status,
                        input: "pwd".to_string(),
                        output: (Some("partial".to_string()))
                            .map(|text| crate::agent::types::fixture_tool_result(status, text)),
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
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: Uuid::new_v4(),
                    source_sha256: None,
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
        let projection = prompt_projection_for_pending_call_with_instructions(
            &mode,
            &instructions,
            &session,
            &test_registry(),
        );

        assert_eq!(projection.system_context().rendered(), "review prompt\n");
    }

    #[test]
    fn prompt_projection_limits_plan_mode_to_read_and_todo_and_keeps_custom_modes_full_access() {
        let session = Session::default();
        let instructions = InstructionSet::default();
        let plan = PromptMode::new("plan", "Plan", "plan").unwrap();
        let custom = PromptMode::new("review", "Review", "review").unwrap();

        assert_eq!(
            prompt_projection_for_pending_call_with_instructions(
                &plan,
                &instructions,
                &session,
                &test_registry()
            )
            .tool_names(),
            ["read", "todo"]
        );
        assert_eq!(
            prompt_projection_for_pending_call_with_instructions(
                &custom,
                &instructions,
                &session,
                &test_registry()
            )
            .tool_names(),
            ["read", "write", "edit", "shell", "todo"]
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

        let projection = prompt_projection_for_pending_call_with_instructions(
            &mode,
            &instructions,
            &session,
            &test_registry(),
        );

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
        let projection = prompt_projection_for_pending_call_with_instructions(
            &mode,
            &instructions,
            &session,
            &test_registry(),
        );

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
                            format: crate::agent::types::ToolRecordFormat::V1,
                            canonical_arguments: None,
                            approval: None,
                            id: Uuid::new_v4(),
                            provider_item_id: None,
                            source_sha256: None,
                            call_id: None,
                            name: "bash".to_string(),
                            status: ToolItemStatus::Completed,
                            input: "pwd".to_string(),
                            output: (Some("/tmp".to_string())).map(|text| {
                                crate::agent::types::fixture_tool_result(
                                    ToolItemStatus::Completed,
                                    text,
                                )
                            }),
                        }),
                    ],
                ),
            ],
            ..Session::default()
        };
        let mode = PromptMode::new("review", "Review", "review prompt").unwrap();

        let instructions = InstructionSet::default();
        let projection = prompt_projection_for_pending_call_with_instructions(
            &mode,
            &instructions,
            &session,
            &test_registry(),
        );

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
    fn projection_preserves_skills_limits_and_current_todos_together() {
        let skill = skill_snapshot(
            "review",
            "/deleted/review",
            "Stored instructions",
            "args",
            true,
        );
        let mut fallback = skill.clone();
        let Turn::Assistant(assistant) = &mut fallback else {
            unreachable!()
        };
        let Item::Tool(tool) = &mut assistant.items[0] else {
            unreachable!()
        };
        tool.name = "read".into();
        tool.call_id = None;
        tool.input = "abcdef".into();
        tool.output = Some(crate::agent::types::fixture_tool_result(
            ToolItemStatus::Completed,
            "output".into(),
        ));
        let session = Session {
            turns: vec![skill, fallback],
            todos: serde_json::from_value(serde_json::json!([
                {"content": "Current task", "status": "in_progress"}
            ]))
            .unwrap(),
            ..Default::default()
        };
        let before = session.clone();
        let limits = ToolLimits {
            projection_tool_input_chars: 2,
            projection_tool_output_chars: 3,
            ..Default::default()
        };
        let projection = prompt_projection_with_limits(
            &PromptMode::new("code", "Code", "instructions").unwrap(),
            &InstructionSet::default(),
            &session,
            &test_registry(),
            &limits,
        );
        assert_eq!(projection.runtime_context().todos, session.todos());
        assert!(projection.turns().iter().any(|turn| matches!(
            turn, PromptTurn::ToolOutput { output, .. }
                if output.contains("Stored instructions") && output.contains("args")
        )));
        assert!(projection.turns().iter().any(|turn| matches!(
            turn, PromptTurn::Assistant { content }
                if content.contains("input: ab\n... [truncated, 4 chars omitted]")
                    && content.contains("output: out\n... [truncated,")
        )));
        assert_eq!(session, before);
    }

    #[test]
    fn configured_projection_limits_only_bound_text_fallback() {
        let limits = crate::config::ToolLimits {
            projection_tool_input_chars: 2,
            projection_tool_output_chars: 3,
            ..Default::default()
        };
        for call_id in [None, Some("call".to_string())] {
            let tool = ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                source_sha256: None,
                call_id: call_id.clone(),
                name: "read".into(),
                status: ToolItemStatus::Completed,
                input: "éééé".into(),
                output: Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "output".into(),
                )),
            };
            let session = Session {
                turns: vec![assistant_turn(
                    TurnStatus::Finalized,
                    vec![Item::Tool(tool)],
                )],
                ..Default::default()
            };
            let turns = prompt_turns_with_limits(&session, &limits);
            if call_id.is_some() {
                assert!(
                    matches!(&turns[0], PromptTurn::ToolCall {arguments, ..} if arguments == "éééé")
                );
                assert!(
                    matches!(&turns[1], PromptTurn::ToolOutput {output, ..} if output.contains("output") && !output.contains("truncated"))
                );
            } else {
                assert!(
                    matches!(&turns[0], PromptTurn::Assistant {content} if content.contains("input: éé\n... [truncated, 2 chars omitted]") && content.contains("output: out\n... [truncated,"))
                );
            }
        }
    }

    #[test]
    fn prompt_projection_bounds_large_tool_input_and_output() {
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    source_sha256: None,
                    call_id: None,
                    name: "read".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "i".repeat(MAX_TOOL_INPUT_CHARS + 2),
                    output: (Some("o".repeat(MAX_TOOL_OUTPUT_CHARS + 3))).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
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
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        provider_item_id: Some("fc_1".to_string()),
                        source_sha256: None,
                        call_id: Some("call_1".to_string()),
                        name: "read".to_string(),
                        status: ToolItemStatus::Completed,
                        input: "{\"path\":\"src/lib.rs\"}".to_string(),
                        output: (Some("Read lines 1-1 from src/lib.rs.".to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(
                                ToolItemStatus::Completed,
                                text,
                            )
                        }),
                    }),
                    response_item("after"),
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        provider_item_id: Some("fc_2".to_string()),
                        source_sha256: None,
                        call_id: Some("call_2".to_string()),
                        name: "write".to_string(),
                        status: ToolItemStatus::Failed,
                        input: "{\"path\":\"src/lib.rs\",\"content\":\"x\"}".to_string(),
                        output: Some(crate::tool::ToolResult::from_execution(
                            Err(crate::tool::ToolError::failure("io", "failed")),
                            true,
                        )),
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
