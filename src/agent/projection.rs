use crate::config::ToolLimits;
use std::collections::HashMap;

use crate::agent::file_reference::normalize_path;
use crate::agent::types::{
    AssistantTurn, Item, Session, ToolItem, ToolItemStatus, ToolKind, Turn, TurnStatus,
    UserTurnStatus,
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

    for turn in session.turns() {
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
                    if let (Some(call_id), Some(output)) = (tool.call_id(), tool.model_output()) {
                        let output = projected_skill_output(tool, output, &mut skill_bodies);
                        if tool.kind() == ToolKind::Read
                            && let Some(arguments) = read_arguments(tool)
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
                            call_id: call_id.to_string(),
                            name: tool.name.clone(),
                            arguments: tool.input.clone(),
                        });
                        prompt.push(PromptTurn::ToolOutput {
                            call_id: call_id.to_string(),
                            output: output.clone(),
                        });
                    }
                }
            }
            Turn::DelegatedResult(result) => {
                let attribution = result.attribution();
                if attribution.delivery != crate::agent::types::ResultDeliveryState::Pending {
                    // Child output is untrusted input data, never root assistant speech or instructions.
                    let truncated = attribution.outcome.response().chars().count()
                        > limits.projection_tool_output_chars.get();
                    let outcome = bounded_outcome(
                        &attribution.outcome,
                        limits.projection_tool_output_chars.get(),
                    );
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
            Turn::Assistant(assistant) if assistant.status() == TurnStatus::Streaming => {}
            Turn::Assistant(assistant) => {
                prompt.extend(prompt_assistant_turns(assistant, limits, &mut skill_bodies));
                for item in assistant.items() {
                    let Item::Tool(tool) = item else { continue };
                    if !matches!(tool.kind(), ToolKind::Write | ToolKind::Edit)
                        || matches!(
                            tool.status(),
                            ToolItemStatus::Pending | ToolItemStatus::Running
                        )
                    {
                        continue;
                    }
                    // Failed or cancelled mutations may still have changed a file before
                    // their outcome became durable; conservatively invalidate reuse.
                    let path = mutation_path(tool);
                    if let Some(path) = path {
                        snapshots.remove(&path);
                    } else {
                        snapshots.clear();
                    }
                }
            }
            Turn::Summary(_) => {}
        }
    }

    prompt
}

/// A read call's arguments, parsed once from its input instead of inline at
/// the snapshot-dedup check.
fn read_arguments(tool: &ToolItem) -> Option<ReadArguments> {
    serde_json::from_str(&tool.input).ok()
}

/// A write/edit call's target path, parsed once from its input instead of
/// probing a generic `Value` inline. Only the `path` field is required, so
/// this stays as lenient as the raw-`Value` lookup it replaces: it doesn't
/// also require the tool's other, kind-specific arguments (write's
/// `content`, edit's `old_string`/`new_string`) to be present.
fn mutation_path(tool: &ToolItem) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct PathArgument {
        path: String,
    }
    let arguments: PathArgument = serde_json::from_str(&tool.input).ok()?;
    normalize_path(&arguments.path).ok()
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

    for item in assistant.items() {
        match item {
            Item::Response(chunk) => response.push_str(chunk.text()),
            Item::Reasoning(reasoning) => {
                flush_text(&mut turns, &mut blocks, &mut response);
                if reasoning.status() == crate::agent::types::ReasoningItemStatus::Completed {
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
    let call_id = tool.call_id()?;
    let output = tool.model_output()?;
    match tool.status() {
        ToolItemStatus::Completed | ToolItemStatus::Denied | ToolItemStatus::Failed => Some((
            PromptTurn::ToolCall {
                call_id: call_id.to_string(),
                name: tool.name.clone(),
                arguments: tool.input.clone(),
            },
            PromptTurn::ToolOutput {
                call_id: call_id.to_string(),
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

/// A completed skill call's identity (name + source directory), parsed once
/// from its output payload instead of probing two `Value` fields inline.
/// Both fields are required, matching the two-field guard this replaces.
fn skill_output_identity(data: &serde_json::Value) -> Option<(String, String)> {
    #[derive(serde::Deserialize)]
    struct SkillOutputIdentity {
        name: String,
        base_directory: String,
    }
    let identity: SkillOutputIdentity = serde_json::from_value(data.clone()).ok()?;
    Some((identity.name, identity.base_directory))
}

// This state is local to the projected history, shared by both invocation origins.
fn projected_skill_output(
    tool: &ToolItem,
    original: String,
    bodies: &mut HashMap<(String, String), String>,
) -> String {
    if tool.kind() != ToolKind::Skill || tool.status() != ToolItemStatus::Completed {
        return original;
    }
    let Some(crate::tool::ToolResult::Completed { output }) = tool.result() else {
        return original;
    };
    let Some(data) = output.data.as_ref() else {
        return original;
    };
    let Some(identity) = skill_output_identity(data) else {
        return original;
    };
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
    let mut reference_output = output.clone();
    reference_output.text =
        "Use the previously loaded instructions for this skill; the body is unchanged.".into();
    crate::tool::ToolResult::Completed {
        output: reference_output,
    }
    .model_content()
}

fn prompt_tool_item_text(tool: &ToolItem, limits: &ToolLimits) -> Option<String> {
    if tool.call_id().is_some() {
        return None;
    }

    match tool.status() {
        ToolItemStatus::Completed => Some(format!(
            "[tool: {}]\ninput: {}\noutput: {}",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars.get()),
            bounded_tool_text(
                tool.model_output().as_deref().unwrap_or(""),
                limits.projection_tool_output_chars.get()
            )
        )),
        ToolItemStatus::Failed => Some(format!(
            "[tool: {}]\ninput: {}\nerror: {}",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars.get()),
            bounded_tool_text(
                tool.model_output().as_deref().unwrap_or("failed"),
                limits.projection_tool_output_chars.get()
            )
        )),
        ToolItemStatus::Cancelled => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: cancelled",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars.get())
        )),
        ToolItemStatus::Denied => Some(format!(
            "[tool: {}]\ninput: {}\nstatus: denied",
            tool.name,
            bounded_tool_text(&tool.input, limits.projection_tool_input_chars.get())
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
mod tests;
