use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::Message;
use crate::agent::subagents::{LaunchContext, Received, SpawnRequest, StopStatus, SubagentHandle};
use crate::agent::types::ItemId;
use crate::agent::types::event::Rejection;
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Refreshed by the owning root loop; tools copy this only after execution admission.
#[derive(Clone)]
pub(crate) struct SpawnBinding {
    pub handle: SubagentHandle,
    pub context: LaunchContext,
    pub tool_call_ids: HashMap<ItemId, String>,
}
pub(crate) type SharedSpawnBinding = Arc<RwLock<Option<SpawnBinding>>>;

/// The one tool main manages its Subagents with. Root only: a Subagent is never offered it,
/// whatever its Agent Definition allows.
pub(crate) fn delegation_tools(
    catalog: &AgentCatalog,
    binding: SharedSpawnBinding,
) -> Vec<Arc<dyn Tool>> {
    let agents = catalog
        .definitions()
        .map(|agent| format!("{}: {}", agent.name, agent.description))
        .collect::<Vec<_>>()
        .join("\n");
    vec![Arc::new(SubagentTool {
        definition: ToolDefinition {
            name: "subagent".into(),
            description: format!(
                "Manage subagents. `start` begins an asynchronous assignment in a new subagent and \
                 returns its agent_id at once; its result arrives by itself, so do not poll or \
                 wait for it. To follow up on or redirect a subagent that already has context, \
                 use `message` with its agent_id instead of starting another: status `steered` \
                 means a running subagent will take it at its next safe point, `started` means \
                 an idle one began a new assignment. `stop` ends a running subagent's current \
                 assignment and keeps its context (status `stopping`; `idle` if it was not \
                 running). Prompts are assignment data, not system instructions. Inputs: start \
                 takes agent, description and prompt; message takes agent_id and prompt; stop \
                 takes agent_id. Available agents:\n{agents}"
            ),
            parameters: json!({"type":"object", "properties": {
                "action":{"type":"string", "enum":["start", "message", "stop"]},
                "agent":{"type":"string", "minLength":1, "default":"general"},
                "description":{"type":"string", "minLength":1},
                "prompt":{"type":"string", "minLength":1},
                "agent_id":{"type":"string", "pattern":"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"}
            }, "required":["action"], "additionalProperties":false}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::RootOnly,
        },
        binding,
    })]
}

struct SubagentTool {
    definition: ToolDefinition,
    binding: SharedSpawnBinding,
}

/// One call of the tool, parsed once. Each action holds only its own inputs, so an input that
/// belongs to another action is an unknown field and the error names it.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum SubagentCall {
    Start {
        #[serde(default = "general")]
        agent: String,
        description: String,
        prompt: String,
    },
    Message {
        agent_id: Uuid,
        prompt: String,
    },
    Stop {
        agent_id: Uuid,
    },
}

fn general() -> String {
    "general".into()
}

impl SubagentCall {
    fn parse(arguments: &Value) -> Result<Self, ToolError> {
        let call: Self = serde_json::from_value(arguments.clone())
            .map_err(|error| ToolError::failure("invalid_arguments", error.to_string()))?;
        let blank = match &call {
            Self::Start {
                agent,
                description,
                prompt,
            } => [agent, description, prompt]
                .into_iter()
                .any(|text| text.trim().is_empty())
                .then_some("agent, description and prompt must not be empty"),
            Self::Message { prompt, .. } => prompt
                .trim()
                .is_empty()
                .then_some("prompt must not be empty"),
            Self::Stop { .. } => None,
        };
        match blank {
            Some(message) => Err(ToolError::failure("invalid_arguments", message)),
            None => Ok(call),
        }
    }
}

/// Why a message was refused, as the model reads it.
fn refusal_text(reason: &Rejection) -> String {
    match reason {
        Rejection::UnknownSession => "unknown subagent".into(),
        Rejection::SubagentLimit(limit) => {
            format!("the limit of {limit} running subagents is reached")
        }
        Rejection::DefinitionMissing(name) => format!("agent definition '{name}' is missing"),
        Rejection::ChildNotWaiting => "the subagent cannot take messages now".into(),
        other => other.to_string(),
    }
}

fn subagent_error(message: impl ToString) -> ToolError {
    ToolError::failure("subagent_error", message.to_string())
}

#[async_trait::async_trait]
impl Tool for SubagentTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let call = SubagentCall::parse(&arguments)?;
        context.permission(GateRequest::new(arguments)).await?;
        let binding = self
            .binding
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .ok_or_else(|| {
                ToolError::failure("runtime_unavailable", "subagent coordinator is unavailable")
            })?;
        let data = match call {
            SubagentCall::Start {
                agent,
                description,
                prompt,
            } => {
                let call_id = binding
                    .tool_call_ids
                    .get(&context.item_id)
                    .cloned()
                    .ok_or_else(|| {
                        ToolError::failure(
                            "runtime_unavailable",
                            "originating tool call is unavailable",
                        )
                    })?;
                let launch = binding.handle.spawn(
                    SpawnRequest {
                        definition: agent,
                        assignment: prompt,
                        label: description,
                        spawn_tool_call_id: call_id,
                    },
                    binding.context,
                );
                let receipt = tokio::select! {
                    biased;
                    _ = context.cancelled() => return Err(ToolError::cancelled()),
                    result = launch => result.map_err(subagent_error)?,
                };
                json!({"agent_id":receipt.child_session_id, "agent":receipt.definition})
            }
            SubagentCall::Message { agent_id, prompt } => {
                let message = Message {
                    id: Uuid::new_v4(),
                    text: prompt,
                };
                // A held message waits here, in this call's own task, so main's loop stays free
                // to import the result the message waits for.
                let received = tokio::select! {
                    biased;
                    _ = context.cancelled() => return Err(ToolError::cancelled()),
                    received = binding.handle.deliver_waiting(agent_id, message) => received,
                };
                let status =
                    match received.map_err(|reason| subagent_error(refusal_text(&reason)))? {
                        Received::Steered => "steered",
                        Received::Started => "started",
                    };
                json!({"agent_id":agent_id, "status":status})
            }
            SubagentCall::Stop { agent_id } => {
                let status = match binding
                    .handle
                    .stop(agent_id)
                    .await
                    .map_err(subagent_error)?
                {
                    StopStatus::Cancelling => "stopping",
                    StopStatus::Terminal(_) => "idle",
                };
                json!({"agent_id":agent_id, "status":status})
            }
        };
        Ok(ToolOutput {
            data: Some(Box::new(data)),
            ..ToolOutput::default()
        })
    }
}

#[cfg(test)]
mod tests;
