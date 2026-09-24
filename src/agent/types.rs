use crate::agent::shell::ShellResult;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::SystemTime;
use thiserror::Error;
use uuid::Uuid;

/// Unique identifier for a session turn.
pub type TurnId = Uuid;

/// Unique identifier for a durable assistant item.
pub type ItemId = Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub(crate) id: Uuid,
    pub(crate) turns: Vec<Turn>,
    #[serde(skip, default)]
    pub(crate) settings: CallSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    Summary(SummaryTurn),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTurn {
    pub(crate) id: TurnId,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) ended_at: DateTime<Utc>,
    pub(crate) items: Vec<UserItem>,
    pub(crate) status: UserTurnStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantTurn {
    pub(crate) id: TurnId,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) ended_at: Option<DateTime<Utc>>,
    pub(crate) items: Vec<Item>,
    pub(crate) status: TurnStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryTurn {
    pub(crate) id: TurnId,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) ended_at: DateTime<Utc>,
    pub(crate) summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Item {
    Response(ResponseItem),
    Reasoning(ReasoningItem),
    Tool(ToolItem),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserItem {
    pub(crate) text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum UserTurnStatus {
    #[default]
    Pending,
    Submitting,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseItem {
    pub(crate) id: ItemId,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub(crate) id: ItemId,
    pub(crate) provider_id: Option<String>,
    pub(crate) summary: String,
    pub(crate) content: Vec<String>,
    pub(crate) encrypted_content: Option<String>,
    pub(crate) status: ReasoningItemStatus,
    pub(crate) started_at: Option<SystemTime>,
    pub(crate) ended_at: Option<SystemTime>,
}

impl ReasoningItem {
    #[allow(dead_code)]
    pub(crate) fn new(summary: impl Into<String>, status: ReasoningItemStatus) -> Self {
        Self {
            id: Uuid::new_v4(),
            provider_id: None,
            summary: summary.into(),
            content: Vec::new(),
            encrypted_content: None,
            status,
            started_at: Some(SystemTime::now()),
            ended_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolItem {
    pub(crate) id: ItemId,
    #[serde(default)]
    pub(crate) provider_item_id: Option<String>,
    #[serde(default)]
    pub(crate) call_id: Option<String>,
    pub(crate) name: String,
    pub(crate) status: ToolItemStatus,
    pub(crate) input: String,
    pub(crate) output: Option<String>,
}

impl ToolItem {
    pub fn id(&self) -> ItemId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn provider_item_id(&self) -> Option<&str> {
        self.provider_item_id.as_deref()
    }

    pub fn call_id(&self) -> Option<&str> {
        self.call_id.as_deref()
    }

    pub fn status(&self) -> ToolItemStatus {
        self.status
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolItemStatus {
    Pending,
    AwaitingApproval,
    Approved,
    Running,
    Completed,
    Failed,
    Cancelled,
    Denied,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ReasoningItemStatus {
    #[default]
    Running,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TurnStatus {
    #[default]
    Streaming,
    AwaitingToolResponse,
    Finalized,
    Interrupted,
}

impl UserTurn {
    pub fn id(&self) -> TurnId {
        self.id
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn ended_at(&self) -> DateTime<Utc> {
        self.ended_at
    }

    pub fn text(&self) -> String {
        self.items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn status(&self) -> UserTurnStatus {
        self.status
    }
}

impl AssistantTurn {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn status(&self) -> TurnStatus {
        self.status
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn ended_at(&self) -> Option<DateTime<Utc>> {
        self.ended_at
    }

    pub fn response_text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Response(response) => Some(response.text.as_str()),
                Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect()
    }
}

impl ReasoningItem {
    pub fn text(&self) -> &str {
        &self.summary
    }

    pub fn provider_id(&self) -> Option<&str> {
        self.provider_id.as_deref()
    }

    pub fn summaries(&self) -> Vec<String> {
        (!self.summary.is_empty())
            .then(|| self.summary.clone())
            .into_iter()
            .collect()
    }

    pub fn content(&self) -> &[String] {
        &self.content
    }

    pub fn encrypted_content(&self) -> Option<&str> {
        self.encrypted_content.as_deref()
    }
}

impl ResponseItem {
    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolItemUpdateError {
    NoActiveAssistantTurn,
    UnknownToolItem,
    RunningToolItem,
    TerminalToolItem,
    InvalidToolStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantTurnUpdateError {
    NoStreamingAssistantTurn,
    InvalidToolCall,
}

/// A user message arriving at the agent command boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage {
    pub content: String,
}

impl UserMessage {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

/// Per-call settings that can change mid-session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSettings {
    pub model: String,
    pub reasoning_effort: Option<Effort>,
}

impl Default for CallSettings {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".to_string(),
            reasoning_effort: None,
        }
    }
}

impl CallSettings {
    pub fn with_model(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }
}

/// Reasoning effort level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            turns: Vec::new(),
            settings: CallSettings::default(),
        }
    }
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_settings(settings: CallSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub fn replace_settings(&mut self, settings: CallSettings) {
        self.settings = settings;
    }

    pub fn set_model(&mut self, model: String) {
        self.settings.model = model;
    }

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Pending => Some(user.id),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    pub fn has_pending_user_turn(&self) -> bool {
        self.pending_user_turn_id().is_some()
    }

    pub fn submitting_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Submitting => Some(user.id),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    pub fn has_submitting_user_turn(&self) -> bool {
        self.submitting_user_turn_id().is_some()
    }

    pub fn has_active_assistant_turn(&self) -> bool {
        self.open_assistant_turn().is_some()
    }

    pub fn has_assistant_continuation_ready(&self) -> bool {
        self.awaiting_assistant_turn().is_some() && !self.has_open_tool_item()
    }

    pub fn has_open_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .map(|assistant| {
                assistant.items.iter().any(|item| {
                    matches!(
                        item,
                        Item::Tool(tool)
                            if matches!(
                                tool.status,
                                ToolItemStatus::Pending
                                    | ToolItemStatus::AwaitingApproval
                                    | ToolItemStatus::Approved
                                    | ToolItemStatus::Running
                            )
                    )
                })
            })
            .unwrap_or(false)
    }

    pub fn has_running_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .map(|assistant| {
                assistant.items.iter().any(|item| {
                    matches!(
                        item,
                        Item::Tool(tool) if tool.status == ToolItemStatus::Running
                    )
                })
            })
            .unwrap_or(false)
    }

    pub fn create_submitting_user_turn(&mut self, message: UserMessage) -> TurnId {
        let id = Uuid::new_v4();
        let now = Utc::now();
        self.turns.push(Turn::User(UserTurn {
            id,
            started_at: now,
            ended_at: now,
            items: vec![UserItem {
                text: message.content,
            }],
            status: UserTurnStatus::Submitting,
        }));
        id
    }

    pub fn append_to_pending_user_turn(&mut self, message: UserMessage) -> TurnId {
        if let Some(user) = self.pending_user_turn_mut() {
            user.items.push(UserItem {
                text: message.content,
            });
            user.ended_at = Utc::now();
            return user.id;
        }

        let id = Uuid::new_v4();
        let now = Utc::now();
        self.turns.push(Turn::User(UserTurn {
            id,
            started_at: now,
            ended_at: now,
            items: vec![UserItem {
                text: message.content,
            }],
            status: UserTurnStatus::Pending,
        }));
        id
    }

    pub fn promote_pending_user_turn_to_submitting(&mut self) -> Option<TurnId> {
        let user = self.pending_user_turn_mut()?;
        user.status = UserTurnStatus::Submitting;
        Some(user.id)
    }

    pub fn mark_submitting_user_turn_done(&mut self) -> Option<TurnId> {
        let user = self.submitting_user_turn_mut()?;
        user.status = UserTurnStatus::Done;
        Some(user.id)
    }

    pub fn revert_submitting_user_turn_to_pending(&mut self) -> Option<TurnId> {
        // A submitting turn is durable only while the provider request is in the
        // pre-first-event gap. If that request is abandoned, merge any later
        // steering into the same recoverable pending turn instead of leaving two
        // separate pending turns behind.
        let submitting_index = self.turns.iter().position(
            |turn| matches!(turn, Turn::User(user) if user.status == UserTurnStatus::Submitting),
        )?;
        let pending_index = self.turns.iter().position(
            |turn| matches!(turn, Turn::User(user) if user.status == UserTurnStatus::Pending),
        );

        if let Some(pending_index) = pending_index {
            let Turn::User(mut pending_user) = self.turns.remove(pending_index) else {
                unreachable!("pending index must point to user turn");
            };

            let adjusted_submitting_index = if pending_index < submitting_index {
                submitting_index - 1
            } else {
                submitting_index
            };

            let Turn::User(submitting_user) = &mut self.turns[adjusted_submitting_index] else {
                unreachable!("submitting index must point to user turn");
            };
            submitting_user.status = UserTurnStatus::Pending;
            submitting_user.items.append(&mut pending_user.items);
            submitting_user.ended_at = pending_user.ended_at;
            return Some(submitting_user.id);
        }

        let Turn::User(user) = &mut self.turns[submitting_index] else {
            unreachable!("submitting index must point to user turn");
        };
        user.status = UserTurnStatus::Pending;
        Some(user.id)
    }

    pub fn start_assistant_turn(&mut self) {
        self.turns.push(Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            ended_at: None,
            items: Vec::new(),
            status: TurnStatus::Streaming,
        }));
    }

    pub fn append_response_text(&mut self, delta: &str) {
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            match assistant.items.last_mut() {
                Some(Item::Response(response)) => response.text.push_str(delta),
                Some(Item::Reasoning(_)) | Some(Item::Tool(_)) | None => {
                    assistant.items.push(Item::Response(ResponseItem {
                        id: Uuid::new_v4(),
                        text: delta.to_string(),
                    }));
                }
            }
        }
    }

    pub fn append_reasoning_summary_delta(&mut self, provider_id: Option<String>, delta: &str) {
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        if let Some(Item::Reasoning(reasoning)) = assistant.items.iter_mut().rev().find(|item| {
            matches!(
                item,
                Item::Reasoning(reasoning)
                    if reasoning.status == ReasoningItemStatus::Running
                        && reasoning.provider_id == provider_id
            )
        }) {
            reasoning.summary.push_str(delta);
            return;
        }

        match assistant.items.last_mut() {
            Some(Item::Reasoning(reasoning))
                if reasoning.status == ReasoningItemStatus::Running =>
            {
                if reasoning.provider_id.is_none() {
                    reasoning.provider_id = provider_id;
                }
                reasoning.summary.push_str(delta);
            }
            Some(Item::Response(_)) | Some(Item::Tool(_)) | Some(Item::Reasoning(_)) | None => {
                let mut reasoning = ReasoningItem::new(delta, ReasoningItemStatus::Running);
                reasoning.provider_id = provider_id;
                assistant.items.push(Item::Reasoning(reasoning));
            }
        }
    }

    pub fn start_reasoning_item(&mut self, provider_id: Option<String>) {
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        if assistant.items.iter().any(|item| {
            matches!(
                item,
                Item::Reasoning(reasoning)
                    if reasoning.status == ReasoningItemStatus::Running
                        && reasoning.provider_id == provider_id
            )
        }) {
            return;
        }

        let mut reasoning = ReasoningItem::new("", ReasoningItemStatus::Running);
        reasoning.provider_id = provider_id;
        assistant.items.push(Item::Reasoning(reasoning));
    }

    pub fn complete_reasoning_item(
        &mut self,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    ) {
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        if let Some(Item::Reasoning(reasoning)) = assistant.items.iter_mut().rev().find(|item| {
            matches!(
                item,
                Item::Reasoning(reasoning)
                    if reasoning.status == ReasoningItemStatus::Running
                        && reasoning.provider_id == provider_id
            )
        }) {
            if !summaries.is_empty() {
                reasoning.summary = summaries.join("\n\n");
            }
            reasoning.content = content;
            reasoning.encrypted_content = encrypted_content;
            reasoning.status = ReasoningItemStatus::Completed;
            reasoning.ended_at = Some(SystemTime::now());
            return;
        }

        if let Some(Item::Reasoning(reasoning)) = assistant.items.iter_mut().rev().find(|item| {
            matches!(item, Item::Reasoning(reasoning) if reasoning.status == ReasoningItemStatus::Running)
        }) {
            if reasoning.provider_id.is_none() {
                reasoning.provider_id = provider_id;
            }
            if !summaries.is_empty() {
                reasoning.summary = summaries.join("\n\n");
            }
            reasoning.content = content;
            reasoning.encrypted_content = encrypted_content;
            reasoning.status = ReasoningItemStatus::Completed;
            reasoning.ended_at = Some(SystemTime::now());
            return;
        }

        let mut reasoning =
            ReasoningItem::new(summaries.join("\n\n"), ReasoningItemStatus::Completed);
        reasoning.provider_id = provider_id;
        reasoning.content = content;
        reasoning.encrypted_content = encrypted_content;
        reasoning.ended_at = Some(SystemTime::now());
        assistant.items.push(Item::Reasoning(reasoning));
    }

    pub fn append_tool_call(
        &mut self,
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
    ) -> Result<ItemId, AssistantTurnUpdateError> {
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let id = Uuid::new_v4();
        assistant.items.push(Item::Tool(ToolItem {
            id,
            provider_item_id: None,
            call_id: None,
            name: name.into(),
            status,
            input: input.into(),
            output: None,
        }));
        Ok(id)
    }

    pub fn append_provider_tool_call(
        &mut self,
        provider_item_id: impl Into<String>,
        call_id: impl Into<String>,
        name: impl Into<String>,
        input: impl Into<String>,
    ) -> Result<ItemId, AssistantTurnUpdateError> {
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let provider_item_id = provider_item_id.into();
        let call_id = call_id.into();
        if provider_item_id.is_empty() || call_id.is_empty() {
            return Err(AssistantTurnUpdateError::InvalidToolCall);
        }
        if assistant.items.iter().any(|item| {
            matches!(item, Item::Tool(tool) if tool.provider_item_id.as_deref() == Some(&provider_item_id) || tool.call_id.as_deref() == Some(&call_id))
        }) {
            return Err(AssistantTurnUpdateError::InvalidToolCall);
        }
        let id = Uuid::new_v4();
        assistant.items.push(Item::Tool(ToolItem {
            id,
            provider_item_id: Some(provider_item_id),
            call_id: Some(call_id),
            name: name.into(),
            status: ToolItemStatus::Pending,
            input: input.into(),
            output: None,
        }));
        Ok(id)
    }

    pub fn start_provider_tool_item(
        &mut self,
        tool_item_id: ItemId,
    ) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(tool_item_id)?;
        match tool.status {
            ToolItemStatus::Pending | ToolItemStatus::Approved => {}
            ToolItemStatus::AwaitingApproval => {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            ToolItemStatus::Running => return Err(ToolItemUpdateError::RunningToolItem),
            ToolItemStatus::Completed
            | ToolItemStatus::Failed
            | ToolItemStatus::Cancelled
            | ToolItemStatus::Denied
            | ToolItemStatus::Interrupted => {
                return Err(ToolItemUpdateError::TerminalToolItem);
            }
        }
        if tool.name == "shell" {
            if tool.status != ToolItemStatus::Approved {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
        } else if tool.status != ToolItemStatus::Pending {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = ToolItemStatus::Running;
        Ok(())
    }

    pub fn await_provider_shell_approval(
        &mut self,
        tool_item_id: ItemId,
    ) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(tool_item_id)?;
        if tool.name != "shell" || tool.status != ToolItemStatus::Pending {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = ToolItemStatus::AwaitingApproval;
        Ok(())
    }

    pub fn approve_provider_shell_call(
        &mut self,
        tool_item_id: ItemId,
    ) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(tool_item_id)?;
        if tool.name != "shell" || tool.status != ToolItemStatus::AwaitingApproval {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = ToolItemStatus::Approved;
        Ok(())
    }

    pub fn settle_provider_shell_call(
        &mut self,
        tool_item_id: ItemId,
        result: ShellResult,
    ) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(tool_item_id)?;
        if tool.name != "shell" {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        let status = match result {
            ShellResult::Completed { .. } => ToolItemStatus::Completed,
            ShellResult::Denied { .. } => ToolItemStatus::Denied,
            ShellResult::Error { .. } => ToolItemStatus::Failed,
            ShellResult::Interrupted { .. } => ToolItemStatus::Interrupted,
        };
        if !matches!(
            (tool.status, status),
            (ToolItemStatus::AwaitingApproval, ToolItemStatus::Denied)
                | (ToolItemStatus::Pending, ToolItemStatus::Failed)
                | (ToolItemStatus::AwaitingApproval, ToolItemStatus::Failed)
                | (ToolItemStatus::Approved, ToolItemStatus::Failed)
                | (
                    ToolItemStatus::AwaitingApproval,
                    ToolItemStatus::Interrupted
                )
                | (ToolItemStatus::Approved, ToolItemStatus::Interrupted)
                | (ToolItemStatus::Running, ToolItemStatus::Completed)
                | (ToolItemStatus::Running, ToolItemStatus::Failed)
                | (ToolItemStatus::Running, ToolItemStatus::Interrupted)
        ) {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = status;
        tool.output = Some(
            serde_json::to_string(&result).map_err(|_| ToolItemUpdateError::InvalidToolStatus)?,
        );
        Ok(())
    }

    pub fn finish_provider_tool_item(
        &mut self,
        tool_item_id: ItemId,
        status: ToolItemStatus,
        output: impl Into<String>,
    ) -> Result<(), ToolItemUpdateError> {
        if !matches!(status, ToolItemStatus::Completed | ToolItemStatus::Failed) {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        let tool = self.provider_tool_item_mut(tool_item_id)?;
        if tool.name == "shell" {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        if matches!(
            tool.status,
            ToolItemStatus::Completed | ToolItemStatus::Failed | ToolItemStatus::Cancelled
        ) {
            return Err(ToolItemUpdateError::TerminalToolItem);
        }
        tool.status = status;
        tool.output = Some(output.into());
        Ok(())
    }

    pub fn provider_tool_item(&self, tool_item_id: ItemId) -> Option<&ToolItem> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items.iter().find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id && tool.provider_item_id.is_some() => {
                    Some(tool)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            }),
            Turn::User(_) | Turn::Summary(_) => None,
        })
    }

    pub fn provider_tool_item_by_provider_item_id(
        &self,
        provider_item_id: &str,
    ) -> Option<&ToolItem> {
        self.open_assistant_turn()?
            .items
            .iter()
            .find_map(|item| match item {
                Item::Tool(tool) if tool.provider_item_id.as_deref() == Some(provider_item_id) => {
                    Some(tool)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
    }

    pub fn set_provider_tool_item_input_by_provider_item_id(
        &mut self,
        provider_item_id: &str,
        input: impl Into<String>,
    ) -> Result<ItemId, ToolItemUpdateError> {
        let tool = self.provider_tool_item_by_provider_item_id_mut(provider_item_id)?;
        if tool.status != ToolItemStatus::Pending {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.input = input.into();
        Ok(tool.id)
    }

    fn provider_tool_item_mut(
        &mut self,
        tool_item_id: ItemId,
    ) -> Result<&mut ToolItem, ToolItemUpdateError> {
        let assistant = self
            .open_assistant_turn_mut()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        assistant
            .items
            .iter_mut()
            .find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id && tool.provider_item_id.is_some() => {
                    Some(tool)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .ok_or(ToolItemUpdateError::UnknownToolItem)
    }

    fn provider_tool_item_by_provider_item_id_mut(
        &mut self,
        provider_item_id: &str,
    ) -> Result<&mut ToolItem, ToolItemUpdateError> {
        let assistant = self
            .open_assistant_turn_mut()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        assistant
            .items
            .iter_mut()
            .find_map(|item| match item {
                Item::Tool(tool) if tool.provider_item_id.as_deref() == Some(provider_item_id) => {
                    Some(tool)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .ok_or(ToolItemUpdateError::UnknownToolItem)
    }

    pub fn complete_tool_item(
        &mut self,
        tool_item_id: ItemId,
        message: UserMessage,
    ) -> Result<(), ToolItemUpdateError> {
        let assistant = self
            .awaiting_assistant_turn_mut()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        let tool = assistant
            .items
            .iter_mut()
            .find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id => Some(tool),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .ok_or(ToolItemUpdateError::UnknownToolItem)?;

        if tool.name == "shell" {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }

        match tool.status {
            ToolItemStatus::Completed
            | ToolItemStatus::Failed
            | ToolItemStatus::Cancelled
            | ToolItemStatus::Denied
            | ToolItemStatus::Interrupted => {
                return Err(ToolItemUpdateError::TerminalToolItem);
            }
            ToolItemStatus::Running => return Err(ToolItemUpdateError::RunningToolItem),
            ToolItemStatus::Pending | ToolItemStatus::AwaitingApproval => {}
            ToolItemStatus::Approved => return Err(ToolItemUpdateError::InvalidToolStatus),
        }

        tool.status = ToolItemStatus::Completed;
        tool.output = Some(message.content);
        Ok(())
    }

    pub fn await_tool_response(&mut self) -> bool {
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return false;
        };
        assistant.status = TurnStatus::AwaitingToolResponse;
        true
    }

    pub fn resume_assistant_continuation(&mut self) -> bool {
        let Some(assistant) = self.awaiting_assistant_turn_mut() else {
            return false;
        };
        assistant.status = TurnStatus::Streaming;
        true
    }

    pub fn cancel_running_tool_items(&mut self) -> bool {
        let Some(assistant) = self.open_assistant_turn_mut() else {
            return false;
        };

        let mut cancelled_any = false;
        for item in &mut assistant.items {
            if let Item::Tool(tool) = item
                && matches!(
                    tool.status,
                    ToolItemStatus::Pending
                        | ToolItemStatus::AwaitingApproval
                        | ToolItemStatus::Approved
                        | ToolItemStatus::Running
                )
            {
                tool.status = ToolItemStatus::Cancelled;
                cancelled_any = true;
            }
        }
        cancelled_any
    }

    pub fn interrupt_shell_tool_items(&mut self) -> bool {
        let shell_ids = self
            .open_assistant_turn()
            .into_iter()
            .flat_map(|assistant| assistant.items.iter())
            .filter_map(|item| match item {
                Item::Tool(tool)
                    if tool.name == "shell"
                        && matches!(
                            tool.status,
                            ToolItemStatus::AwaitingApproval
                                | ToolItemStatus::Approved
                                | ToolItemStatus::Running
                        ) =>
                {
                    Some(tool.id)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect::<Vec<_>>();

        let mut interrupted_any = false;
        for tool_id in shell_ids {
            interrupted_any |= self
                .settle_provider_shell_call(tool_id, ShellResult::interrupted("", ""))
                .is_ok();
        }
        interrupted_any
    }

    pub fn tool_item_status(&self, tool_item_id: ItemId) -> Option<ToolItemStatus> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items.iter().find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            }),
            Turn::User(_) | Turn::Summary(_) => None,
        })
    }

    pub fn tool_item_output(&self, tool_item_id: ItemId) -> Option<&str> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items.iter().find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id => tool.output.as_deref(),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            }),
            Turn::User(_) | Turn::Summary(_) => None,
        })
    }

    pub fn finalize_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        assistant.status = TurnStatus::Finalized;
        assistant.ended_at = Some(Utc::now());
        Ok(())
    }

    pub fn interrupt_assistant_turn(&mut self) {
        if let Some(assistant) = self.open_assistant_turn_mut() {
            assistant.status = TurnStatus::Interrupted;
            assistant.ended_at = Some(Utc::now());
        }
    }

    pub fn recover_open_tool_response_turns(&mut self) -> bool {
        let shell_ids = self
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::Assistant(assistant)
                    if matches!(
                        assistant.status,
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                    ) =>
                {
                    Some(assistant)
                }
                Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
            })
            .flat_map(|assistant| assistant.items.iter())
            .filter_map(|item| match item {
                Item::Tool(tool)
                    if tool.name == "shell"
                        && matches!(
                            tool.status,
                            ToolItemStatus::AwaitingApproval
                                | ToolItemStatus::Approved
                                | ToolItemStatus::Running
                        ) =>
                {
                    Some(tool.id)
                }
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect::<Vec<_>>();
        for tool_id in shell_ids {
            let _ = self.settle_provider_shell_call(tool_id, ShellResult::interrupted("", ""));
        }

        let mut recovered_any = false;
        for turn in &mut self.turns {
            let Turn::Assistant(assistant) = turn else {
                continue;
            };
            if !matches!(
                assistant.status,
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
            ) {
                continue;
            }

            for item in &mut assistant.items {
                if let Item::Tool(tool) = item
                    && matches!(
                        tool.status,
                        ToolItemStatus::Pending
                            | ToolItemStatus::AwaitingApproval
                            | ToolItemStatus::Approved
                            | ToolItemStatus::Running
                    )
                {
                    tool.status = ToolItemStatus::Cancelled;
                }
            }
            assistant.status = TurnStatus::Interrupted;
            assistant.ended_at = Some(Utc::now());
            recovered_any = true;
        }
        recovered_any
    }

    pub fn recover_awaiting_tool_response_turns(&mut self) -> bool {
        self.recover_open_tool_response_turns()
    }

    pub fn is_in_flight(&self) -> bool {
        self.turns.iter().rev().any(|turn| {
            matches!(
                turn,
                Turn::Assistant(assistant) if assistant.status == TurnStatus::Streaming
            )
        })
    }

    pub fn last_turn_interrupted(&self) -> bool {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| match turn {
                Turn::Assistant(assistant) => Some(assistant.status == TurnStatus::Interrupted),
                Turn::User(_) | Turn::Summary(_) => None,
            })
            .unwrap_or(false)
    }

    fn streaming_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::Streaming => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn awaiting_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::AwaitingToolResponse => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn awaiting_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.turns.iter().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::AwaitingToolResponse => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn open_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant)
                if matches!(
                    assistant.status,
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                ) =>
            {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn open_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.turns.iter().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant)
                if matches!(
                    assistant.status,
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                ) =>
            {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn pending_user_turn_mut(&mut self) -> Option<&mut UserTurn> {
        self.turns.iter_mut().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Pending => Some(user),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    fn submitting_user_turn_mut(&mut self) -> Option<&mut UserTurn> {
        self.turns.iter_mut().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Submitting => Some(user),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }

    pub fn validate(&self) -> Result<(), SessionValidationError> {
        let mut pending_user_turns = 0;
        let mut submitting_user_turns = 0;
        let mut active_assistant_turns = 0;
        for turn in &self.turns {
            match turn {
                Turn::User(user) => {
                    if user.started_at > user.ended_at {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    match user.status {
                        UserTurnStatus::Pending => pending_user_turns += 1,
                        UserTurnStatus::Submitting => submitting_user_turns += 1,
                        UserTurnStatus::Done => {}
                    }
                }
                Turn::Assistant(assistant) => {
                    if matches!(
                        assistant.status,
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                    ) {
                        active_assistant_turns += 1;
                    }
                    match assistant.status {
                        TurnStatus::Streaming if assistant.ended_at.is_some() => {
                            return Err(SessionValidationError::InvalidAssistantLifecycle);
                        }
                        TurnStatus::AwaitingToolResponse if assistant.ended_at.is_some() => {
                            return Err(SessionValidationError::InvalidAssistantLifecycle);
                        }
                        TurnStatus::Finalized | TurnStatus::Interrupted
                            if assistant.ended_at.is_none() =>
                        {
                            return Err(SessionValidationError::InvalidAssistantLifecycle);
                        }
                        _ => {}
                    }
                    if let Some(ended_at) = assistant.ended_at
                        && assistant.started_at > ended_at
                    {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    let mut provider_item_ids = HashSet::new();
                    let mut call_ids = HashSet::new();
                    for item in &assistant.items {
                        let Item::Tool(tool) = item else {
                            continue;
                        };
                        if tool.provider_item_id.is_some() != tool.call_id.is_some() {
                            return Err(SessionValidationError::UnpairedToolCorrelation);
                        }
                        if tool.provider_item_id.as_deref() == Some("")
                            || tool.call_id.as_deref() == Some("")
                        {
                            return Err(SessionValidationError::UnpairedToolCorrelation);
                        }
                        if let (Some(provider_item_id), Some(call_id)) =
                            (&tool.provider_item_id, &tool.call_id)
                            && (!provider_item_ids.insert(provider_item_id)
                                || !call_ids.insert(call_id))
                        {
                            return Err(SessionValidationError::DuplicateToolCorrelation);
                        }
                        if matches!(
                            tool.status,
                            ToolItemStatus::Pending
                                | ToolItemStatus::AwaitingApproval
                                | ToolItemStatus::Approved
                                | ToolItemStatus::Running
                        ) && matches!(
                            assistant.status,
                            TurnStatus::Finalized | TurnStatus::Interrupted
                        ) {
                            return Err(SessionValidationError::InvalidToolLifecycle);
                        }
                        if tool.name != "shell"
                            && matches!(
                                tool.status,
                                ToolItemStatus::AwaitingApproval
                                    | ToolItemStatus::Approved
                                    | ToolItemStatus::Denied
                                    | ToolItemStatus::Interrupted
                            )
                        {
                            return Err(SessionValidationError::InvalidToolLifecycle);
                        }
                        match tool.status {
                            ToolItemStatus::Pending
                            | ToolItemStatus::AwaitingApproval
                            | ToolItemStatus::Approved
                            | ToolItemStatus::Running
                            | ToolItemStatus::Cancelled
                                if tool.output.is_some() =>
                            {
                                return Err(SessionValidationError::InvalidToolLifecycle);
                            }
                            ToolItemStatus::Completed
                            | ToolItemStatus::Failed
                            | ToolItemStatus::Denied
                            | ToolItemStatus::Interrupted
                                if tool.output.is_none() =>
                            {
                                return Err(SessionValidationError::InvalidToolLifecycle);
                            }
                            ToolItemStatus::Pending
                            | ToolItemStatus::AwaitingApproval
                            | ToolItemStatus::Approved
                            | ToolItemStatus::Running
                            | ToolItemStatus::Completed
                            | ToolItemStatus::Failed
                            | ToolItemStatus::Cancelled
                            | ToolItemStatus::Denied
                            | ToolItemStatus::Interrupted => {}
                        }
                        if tool.name == "shell"
                            && let Some(output) = tool.output.as_deref()
                        {
                            let Ok(result) = serde_json::from_str::<ShellResult>(output) else {
                                return Err(SessionValidationError::InvalidShellResultLifecycle);
                            };
                            let agrees = matches!(
                                (tool.status, result),
                                (ToolItemStatus::Completed, ShellResult::Completed { .. })
                                    | (ToolItemStatus::Failed, ShellResult::Error { .. })
                                    | (ToolItemStatus::Denied, ShellResult::Denied { .. })
                                    | (
                                        ToolItemStatus::Interrupted,
                                        ShellResult::Interrupted { .. }
                                    )
                            );
                            if !agrees {
                                return Err(SessionValidationError::InvalidShellResultLifecycle);
                            }
                        }
                    }
                }
                Turn::Summary(summary) => {
                    if summary.started_at > summary.ended_at {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                }
            }
        }

        if pending_user_turns > 1 {
            return Err(SessionValidationError::MultiplePendingUserTurns);
        }
        if submitting_user_turns > 1 {
            return Err(SessionValidationError::MultipleSubmittingUserTurns);
        }
        if active_assistant_turns > 1 {
            return Err(SessionValidationError::MultipleActiveAssistantTurns);
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum SessionValidationError {
    #[error("assistant turn status and ended_at do not agree")]
    InvalidAssistantLifecycle,
    #[error("turn timestamps are invalid")]
    InvalidTurnTimestamps,
    #[error("session contains multiple pending user turns")]
    MultiplePendingUserTurns,
    #[error("session contains multiple submitting user turns")]
    MultipleSubmittingUserTurns,
    #[error("session contains multiple active assistant turns")]
    MultipleActiveAssistantTurns,
    #[error("provider tool correlation IDs must be paired")]
    UnpairedToolCorrelation,
    #[error("provider tool correlation IDs must be unique within an assistant turn")]
    DuplicateToolCorrelation,
    #[error("tool status and output do not agree")]
    InvalidToolLifecycle,
    #[error("shell tool status and structured result do not agree")]
    InvalidShellResultLifecycle,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn user_turn(status: UserTurnStatus) -> Turn {
        let now = Utc::now();
        Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: now,
            ended_at: now,
            items: vec![UserItem {
                text: "hello".to_string(),
            }],
            status,
        })
    }

    fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
        let started_at = Utc::now();
        Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at,
            ended_at: matches!(status, TurnStatus::Finalized | TurnStatus::Interrupted)
                .then_some(started_at),
            items,
            status,
        })
    }

    fn response_item(text: &str) -> Item {
        Item::Response(ResponseItem {
            id: Uuid::new_v4(),
            text: text.to_string(),
        })
    }

    fn tool_item(status: ToolItemStatus, output: Option<&str>) -> (ItemId, Item) {
        let id = Uuid::new_v4();
        (
            id,
            Item::Tool(ToolItem {
                id,
                provider_item_id: None,
                call_id: None,
                name: "approval".to_string(),
                status,
                input: "Need approval?".to_string(),
                output: output.map(str::to_string),
            }),
        )
    }

    #[test]
    fn tool_items_serialize_provider_call_ids_and_shell_lifecycle_states() {
        let item = ToolItem {
            id: Uuid::nil(),
            provider_item_id: None,
            call_id: Some("call_123".to_string()),
            name: "shell".to_string(),
            status: ToolItemStatus::AwaitingApproval,
            input: "pwd".to_string(),
            output: None,
        };

        let json = serde_json::to_string(&item).unwrap();
        let round_trip: ToolItem = serde_json::from_str(&json).unwrap();

        assert!(json.contains("call_123"));
        assert_eq!(round_trip, item);
    }

    #[test]
    fn approving_a_shell_call_creates_a_durable_approved_state() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session.await_provider_shell_approval(tool_id).unwrap();

        session.approve_provider_shell_call(tool_id).unwrap();

        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Approved)
        );
    }

    #[test]
    fn shell_interruption_is_a_typed_terminal_transition_from_each_open_state() {
        for source_status in [
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
        ] {
            let mut session = Session::default();
            session.start_assistant_turn();
            let tool_id = session
                .append_provider_tool_call(
                    "fc_shell",
                    "call_shell",
                    "shell",
                    r#"{"command":"pwd"}"#,
                )
                .unwrap();
            session.await_provider_shell_approval(tool_id).unwrap();
            if source_status != ToolItemStatus::AwaitingApproval {
                session.approve_provider_shell_call(tool_id).unwrap();
            }
            if source_status == ToolItemStatus::Running {
                session.start_provider_tool_item(tool_id).unwrap();
            }

            session
                .settle_provider_shell_call(tool_id, ShellResult::interrupted("", ""))
                .unwrap();

            assert_eq!(
                session.tool_item_status(tool_id),
                Some(ToolItemStatus::Interrupted)
            );
            assert_eq!(
                session.tool_item_output(tool_id),
                Some(r#"{"status":"interrupted","stdout":"","stderr":""}"#)
            );
        }
    }

    #[test]
    fn interrupting_shell_items_settles_each_open_shell_state() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let awaiting_id = session
            .append_provider_tool_call(
                "fc_awaiting",
                "call_awaiting",
                "shell",
                r#"{"command":"pwd"}"#,
            )
            .unwrap();
        let approved_id = session
            .append_provider_tool_call(
                "fc_approved",
                "call_approved",
                "shell",
                r#"{"command":"pwd"}"#,
            )
            .unwrap();
        let running_id = session
            .append_provider_tool_call(
                "fc_running",
                "call_running",
                "shell",
                r#"{"command":"pwd"}"#,
            )
            .unwrap();
        for tool_id in [awaiting_id, approved_id, running_id] {
            session.await_provider_shell_approval(tool_id).unwrap();
        }
        session.approve_provider_shell_call(approved_id).unwrap();
        session.approve_provider_shell_call(running_id).unwrap();
        session.start_provider_tool_item(running_id).unwrap();

        assert!(session.interrupt_shell_tool_items());

        for tool_id in [awaiting_id, approved_id, running_id] {
            assert_eq!(
                session.tool_item_status(tool_id),
                Some(ToolItemStatus::Interrupted)
            );
            assert_eq!(
                session.tool_item_output(tool_id),
                Some(r#"{"status":"interrupted","stdout":"","stderr":""}"#)
            );
        }
    }

    #[test]
    fn tool_items_without_call_ids_deserialize_as_legacy_records() {
        let item: ToolItem = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(),
            "name": "shell",
            "status": "Completed",
            "input": "pwd",
            "output": null
        }))
        .unwrap();

        assert_eq!(item.call_id, None);
    }

    fn reasoning_item(text: &str) -> Item {
        Item::Reasoning(ReasoningItem::new(text, ReasoningItemStatus::Running))
    }

    #[test]
    fn user_message_new() {
        let msg = UserMessage::new("hello");

        assert_eq!(msg.content, "hello");
    }

    #[test]
    fn session_default_is_empty() {
        let session = Session::default();
        assert_ne!(session.id, Uuid::nil());
        assert!(session.turns.is_empty());
        assert!(session.pending_user_turn_id().is_none());
        assert_eq!(session.settings.model, "gpt-4o-mini");
    }

    #[test]
    fn session_default_ids_are_unique() {
        let first = Session::default();
        let second = Session::default();

        assert_ne!(first.id, second.id);
    }

    #[test]
    fn with_settings_preserves_requested_model() {
        let session = Session::with_settings(CallSettings::with_model("custom/model"));

        assert_eq!(session.settings().model, "custom/model");
    }

    #[test]
    fn append_to_pending_user_turn_creates_pending_user_turn() {
        let mut session = Session::default();

        let turn_id = session.append_to_pending_user_turn(UserMessage::new("hello"));

        assert_eq!(session.pending_user_turn_id(), Some(turn_id));
        assert_eq!(session.turns.len(), 1);
        assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["hello"]));
        let Turn::User(user) = &session.turns[0] else {
            panic!("expected user turn");
        };
        assert_eq!(user.started_at(), user.ended_at());
        assert_eq!(user.status(), UserTurnStatus::Pending);
    }

    #[test]
    fn session_serde_omits_runtime_settings() {
        let base = Utc::now();
        let session = Session {
            id: Uuid::new_v4(),
            turns: vec![
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: base,
                    ended_at: base,
                    items: vec![UserItem {
                        text: "hello".to_string(),
                    }],
                    status: UserTurnStatus::Done,
                }),
                Turn::Assistant(AssistantTurn {
                    id: Uuid::new_v4(),
                    started_at: base,
                    ended_at: Some(base + Duration::seconds(1)),
                    items: vec![response_item("world")],
                    status: TurnStatus::Finalized,
                }),
            ],
            settings: CallSettings::with_model("openai/gpt-5.5"),
        };

        let json = serde_json::to_string(&session).unwrap();
        let round_trip: Session = serde_json::from_str(&json).unwrap();

        assert!(!json.contains("settings"));
        assert_eq!(round_trip.id(), session.id());
        assert_eq!(round_trip.turns(), session.turns());
        assert_eq!(round_trip.settings(), &CallSettings::default());
    }

    #[test]
    fn session_serde_accepts_records_without_runtime_settings() {
        let json = serde_json::json!({
            "id": Uuid::nil(),
            "turns": []
        });

        let session: Session = serde_json::from_value(json).unwrap();

        assert_eq!(session.id(), Uuid::nil());
        assert_eq!(session.settings(), &CallSettings::default());
    }

    #[test]
    fn create_submitting_user_turn_creates_submitting_turn() {
        let mut session = Session::default();
        let turn_id = session.create_submitting_user_turn(UserMessage::new("first"));

        assert_eq!(session.submitting_user_turn_id(), Some(turn_id));
        assert_eq!(session.pending_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Submitting)
        );
    }

    #[test]
    fn append_to_pending_user_turn_appends_to_single_pending_user_turn() {
        let mut session = Session::default();
        let first = session.append_to_pending_user_turn(UserMessage::new("first"));
        let second = session.append_to_pending_user_turn(UserMessage::new("second"));

        assert_eq!(first, second);
        assert_eq!(session.turns.len(), 1);
        assert_eq!(session.pending_user_turn_id(), Some(first));
        assert_eq!(
            user_turn_items(&session.turns[0]),
            Some(vec!["first", "second"])
        );
    }

    #[test]
    fn promote_pending_user_turn_changes_same_turn_to_submitting() {
        let mut session = Session::default();
        let id = session.append_to_pending_user_turn(UserMessage::new("hello"));

        let promoted = session.promote_pending_user_turn_to_submitting();

        assert_eq!(promoted, Some(id));
        assert_eq!(session.pending_user_turn_id(), None);
        assert_eq!(session.submitting_user_turn_id(), Some(id));
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Submitting)
        );
    }

    #[test]
    fn mark_submitting_user_turn_done_moves_turn_to_done() {
        let mut session = Session::default();
        let id = session.create_submitting_user_turn(UserMessage::new("hello"));

        let done = session.mark_submitting_user_turn_done();

        assert_eq!(done, Some(id));
        assert_eq!(session.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Done)
        );
    }

    #[test]
    fn revert_submitting_user_turn_to_pending_before_first_output() {
        let mut session = Session::default();
        let id = session.create_submitting_user_turn(UserMessage::new("hello"));

        let reverted = session.revert_submitting_user_turn_to_pending();

        assert_eq!(reverted, Some(id));
        assert_eq!(session.pending_user_turn_id(), Some(id));
        assert_eq!(session.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Pending)
        );
    }

    #[test]
    fn revert_submitting_user_turn_does_not_create_second_pending_turn() {
        let mut session = Session::default();
        let submitting = session.create_submitting_user_turn(UserMessage::new("first"));
        let pending = session.append_to_pending_user_turn(UserMessage::new("second"));

        let reverted = session.revert_submitting_user_turn_to_pending();

        assert_eq!(reverted, Some(submitting));
        assert_eq!(session.submitting_user_turn_id(), None);
        assert_eq!(session.pending_user_turn_id(), Some(submitting));
        assert_eq!(session.turns.len(), 1);
        assert_eq!(
            user_turn_items(&session.turns[0]),
            Some(vec!["first", "second"])
        );
        assert_ne!(submitting, pending);
    }

    #[test]
    fn validate_rejects_multiple_pending_user_turns() {
        let session = Session {
            turns: vec![
                user_turn(UserTurnStatus::Pending),
                user_turn(UserTurnStatus::Pending),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::MultiplePendingUserTurns)
        ));
    }

    #[test]
    fn validate_rejects_multiple_submitting_user_turns() {
        let session = Session {
            turns: vec![
                user_turn(UserTurnStatus::Submitting),
                user_turn(UserTurnStatus::Submitting),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::MultipleSubmittingUserTurns)
        ));
    }

    #[test]
    fn validate_accepts_multiple_done_user_turns() {
        let session = Session {
            turns: vec![
                user_turn(UserTurnStatus::Done),
                user_turn(UserTurnStatus::Done),
            ],
            ..Session::default()
        };

        assert!(session.validate().is_ok());
    }

    #[test]
    fn validate_rejects_multiple_streaming_assistant_turns() {
        let session = Session {
            turns: vec![
                assistant_turn(TurnStatus::Streaming, vec![]),
                assistant_turn(TurnStatus::Streaming, vec![]),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::MultipleActiveAssistantTurns)
        ));
    }

    #[test]
    fn validate_rejects_multiple_awaiting_assistant_turns() {
        let session = Session {
            turns: vec![
                assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
                assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::MultipleActiveAssistantTurns)
        ));
    }

    #[test]
    fn validate_rejects_mixed_active_assistant_turns() {
        let session = Session {
            turns: vec![
                assistant_turn(TurnStatus::Streaming, vec![]),
                assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::MultipleActiveAssistantTurns)
        ));
    }

    #[test]
    fn validate_rejects_shell_result_that_disagrees_with_tool_status() {
        let (_, item) = tool_item(
            ToolItemStatus::Completed,
            Some(r#"{"status":"denied","message":"denied by user"}"#),
        );
        let Item::Tool(mut tool) = item else {
            panic!("expected tool item");
        };
        tool.name = "shell".to_string();
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(tool)],
            )],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::InvalidShellResultLifecycle)
        ));
    }

    #[test]
    fn validate_rejects_shell_result_with_unknown_error_code() {
        let (_, item) = tool_item(
            ToolItemStatus::Failed,
            Some(r#"{"status":"error","code":"surprise","message":"bad input"}"#),
        );
        let Item::Tool(mut tool) = item else {
            panic!("expected tool item");
        };
        tool.name = "shell".to_string();
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(tool)],
            )],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::InvalidShellResultLifecycle)
        ));
    }

    #[test]
    fn validate_rejects_open_shell_state_in_a_terminal_assistant_turn() {
        let (_, item) = tool_item(ToolItemStatus::Approved, None);
        let Item::Tool(mut tool) = item else {
            panic!("expected tool item");
        };
        tool.name = "shell".to_string();
        let session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Finalized,
                vec![Item::Tool(tool)],
            )],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::InvalidToolLifecycle)
        ));
    }

    #[test]
    fn validate_rejects_shell_only_status_on_another_tool() {
        let (_, item) = tool_item(
            ToolItemStatus::Denied,
            Some(r#"{"status":"denied","message":"no"}"#),
        );
        let session = Session {
            turns: vec![assistant_turn(TurnStatus::Finalized, vec![item])],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::InvalidToolLifecycle)
        ));
    }

    #[test]
    fn assistant_turn_start_append_finalize_and_in_flight_detection() {
        let mut session = Session::default();

        assert!(!session.is_in_flight());
        session.start_assistant_turn();
        assert!(session.is_in_flight());

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status, TurnStatus::Streaming);
        assert_eq!(assistant.response_text(), "");
        assert!(assistant.ended_at().is_none());

        session.append_response_text("hello");
        session.append_response_text(" world");
        session.finalize_assistant_turn().unwrap();

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
        assert_eq!(assistant.status, TurnStatus::Finalized);
        assert!(assistant.ended_at().is_some());
        assert!(!session.is_in_flight());
    }

    #[test]
    fn interrupt_keeps_partial_text_even_when_pending_user_turns_follow() {
        let mut session = Session::default();
        session.start_assistant_turn();
        session.append_response_text("partial");
        let user_turn_id = session.append_to_pending_user_turn(UserMessage::new("follow up"));

        session.interrupt_assistant_turn();

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "partial");
        assert_eq!(assistant.status, TurnStatus::Interrupted);
        assert!(assistant.ended_at().is_some());
        assert!(session.last_turn_interrupted());
        assert_eq!(session.pending_user_turn_id(), Some(user_turn_id));
    }

    #[test]
    fn multiple_response_items_concatenate_without_separator() {
        let assistant = AssistantTurn {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            ended_at: Some(Utc::now()),
            items: vec![response_item("hello"), response_item(" world")],
            status: TurnStatus::Finalized,
        };

        assert_eq!(assistant.response_text(), "hello world");
    }

    #[test]
    fn complete_tool_item_updates_matching_output_and_status() {
        let (tool_id, tool) = tool_item(ToolItemStatus::Pending, None);
        let mut session = Session {
            turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
            ..Session::default()
        };

        session
            .complete_tool_item(tool_id, UserMessage::new("approved"))
            .unwrap();

        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Completed)
        );
        assert_eq!(session.tool_item_output(tool_id), Some("approved"));
    }

    #[test]
    fn provider_tool_items_retain_correlation_and_lifecycle() {
        let mut session = Session::default();
        session.start_assistant_turn();

        let tool_id = session
            .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
            .unwrap();

        session.start_provider_tool_item(tool_id).unwrap();
        session
            .finish_provider_tool_item(tool_id, ToolItemStatus::Completed, "Read lines 1-1.")
            .unwrap();

        let tool = session.provider_tool_item(tool_id).unwrap();
        assert_eq!(tool.provider_item_id.as_deref(), Some("fc_1"));
        assert_eq!(tool.call_id.as_deref(), Some("call_1"));
        assert_eq!(tool.status, ToolItemStatus::Completed);
        assert_eq!(tool.output.as_deref(), Some("Read lines 1-1."));
    }

    #[test]
    fn generic_provider_tool_finisher_rejects_shell_items() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();

        let result = session.finish_provider_tool_item(
            tool_id,
            ToolItemStatus::Completed,
            "untyped shell output",
        );

        assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Pending)
        );
        assert_eq!(session.tool_item_output(tool_id), None);
    }

    #[test]
    fn provider_tool_items_can_be_found_and_updated_by_provider_item_id() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("fc_1", "call_1", "read", "")
            .unwrap();

        session
            .set_provider_tool_item_input_by_provider_item_id("fc_1", "{\"path\":\"src/lib.rs\"}")
            .unwrap();

        let tool = session
            .provider_tool_item_by_provider_item_id("fc_1")
            .unwrap();
        assert_eq!(tool.id, tool_id);
        assert_eq!(tool.input, "{\"path\":\"src/lib.rs\"}");
    }

    #[test]
    fn provider_tool_item_lookup_uses_the_open_assistant_turn() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let first = session
            .append_provider_tool_call("fc_1", "call_1", "read", "first")
            .unwrap();
        session.start_provider_tool_item(first).unwrap();
        session
            .finish_provider_tool_item(first, ToolItemStatus::Completed, "done")
            .unwrap();
        session.finalize_assistant_turn().unwrap();

        session.start_assistant_turn();
        let second = session
            .append_provider_tool_call("fc_1", "call_2", "read", "second")
            .unwrap();

        assert_eq!(
            session
                .provider_tool_item_by_provider_item_id("fc_1")
                .map(|tool| tool.id),
            Some(second)
        );
    }

    #[test]
    fn old_tool_records_deserialize_without_provider_correlation() {
        let tool: ToolItem = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(),
            "name": "approval",
            "status": "Pending",
            "input": "approve?",
            "output": null
        }))
        .unwrap();

        assert_eq!(tool.provider_item_id, None);
        assert_eq!(tool.call_id, None);
    }

    #[test]
    fn append_tool_call_rejects_non_streaming_turns() {
        let mut session = Session::default();

        let result =
            session.append_tool_call("approval", "Need approval?", ToolItemStatus::Pending);

        assert_eq!(
            result,
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    }

    #[test]
    fn finalize_assistant_turn_rejects_awaiting_tool_response_turns() {
        let mut session = Session {
            turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![])],
            ..Session::default()
        };

        let result = session.finalize_assistant_turn();

        assert_eq!(
            result,
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    }

    #[test]
    fn complete_tool_item_rejects_unknown_tool_item() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::AwaitingToolResponse,
                vec![response_item("assistant")],
            )],
            ..Session::default()
        };

        let result = session.complete_tool_item(Uuid::new_v4(), UserMessage::new("approved"));

        assert_eq!(result, Err(ToolItemUpdateError::UnknownToolItem));
    }

    #[test]
    fn complete_tool_item_rejects_terminal_tool_item() {
        let (tool_id, tool) = tool_item(ToolItemStatus::Completed, Some("approved"));
        let mut session = Session {
            turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
            ..Session::default()
        };

        let result = session.complete_tool_item(tool_id, UserMessage::new("second answer"));

        assert_eq!(result, Err(ToolItemUpdateError::TerminalToolItem));
    }

    #[test]
    fn complete_tool_item_rejects_running_tool_item() {
        let (tool_id, tool) = tool_item(ToolItemStatus::Running, None);
        let mut session = Session {
            turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
            ..Session::default()
        };

        let result = session.complete_tool_item(tool_id, UserMessage::new("approved"));

        assert_eq!(result, Err(ToolItemUpdateError::RunningToolItem));
    }

    #[test]
    fn cancel_running_tool_items_marks_running_tools_cancelled() {
        let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
        let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![running_tool, pending_tool],
            )],
            ..Session::default()
        };

        assert!(session.cancel_running_tool_items());

        assert_eq!(
            session.tool_item_status(running_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert_eq!(
            session.tool_item_status(pending_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert!(!session.has_running_tool_item());
    }

    #[test]
    fn recover_awaiting_tool_response_turns_interrupts_and_cancels_open_tools_only() {
        let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
        let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
        let (completed_id, completed_tool) = tool_item(ToolItemStatus::Completed, Some("done"));
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::AwaitingToolResponse,
                vec![pending_tool, running_tool, completed_tool],
            )],
            ..Session::default()
        };

        assert!(session.recover_awaiting_tool_response_turns());

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status, TurnStatus::Interrupted);
        assert!(assistant.ended_at().is_some());
        assert_eq!(
            session.tool_item_status(pending_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert_eq!(
            session.tool_item_status(running_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert_eq!(
            session.tool_item_status(completed_id),
            Some(ToolItemStatus::Completed)
        );
        assert_eq!(session.tool_item_output(completed_id), Some("done"));
    }

    #[test]
    fn user_turn_text_joins_user_items_with_blank_lines() {
        let user = UserTurn {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            ended_at: Utc::now(),
            items: vec![
                UserItem {
                    text: "hello".to_string(),
                },
                UserItem {
                    text: " world".to_string(),
                },
            ],
            status: UserTurnStatus::Done,
        };

        assert_eq!(user.text(), "hello\n\n world");
    }

    #[test]
    fn append_response_text_updates_streaming_assistant_before_later_user_turns() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![response_item("hello")],
            )],
            ..Session::default()
        };
        session.append_to_pending_user_turn(UserMessage::new("follow up"));

        session.append_response_text(" world");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
    }

    #[test]
    fn append_response_text_creates_new_response_after_non_response_items() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![
                    response_item("hello"),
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
            )],
            ..Session::default()
        };

        session.append_response_text(" world");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
        assert!(matches!(assistant.items.last(), Some(Item::Response(_))));
        assert!(matches!(
            assistant.items.as_slice(),
            [Item::Response(_), Item::Tool(_), Item::Response(_)]
        ));
    }

    #[test]
    fn append_reasoning_summary_delta_creates_and_appends_distinct_reasoning_item() {
        let mut session = Session::default();
        session.start_assistant_turn();

        session.append_reasoning_summary_delta(Some("rs_1".to_string()), "I ");
        session.append_response_text("answer");
        session.append_reasoning_summary_delta(Some("rs_2".to_string()), "think");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "answer");
        assert_eq!(assistant.items.len(), 3);
        let Item::Reasoning(reasoning) = &assistant.items[0] else {
            panic!("expected reasoning item");
        };
        assert_eq!(reasoning.summary, "I ");
        assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
        let Item::Response(response) = &assistant.items[1] else {
            panic!("expected response item");
        };
        assert_eq!(response.text, "answer");
        let Item::Reasoning(reasoning) = &assistant.items[2] else {
            panic!("expected reasoning item");
        };
        assert_eq!(reasoning.summary, "think");
    }

    #[test]
    fn append_reasoning_summary_delta_updates_streaming_assistant_before_later_user_turns() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![response_item("hello"), reasoning_item("I")],
            )],
            ..Session::default()
        };
        session.append_to_pending_user_turn(UserMessage::new("follow up"));

        session.append_reasoning_summary_delta(None, " think");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        let Item::Reasoning(reasoning) = &assistant.items[1] else {
            panic!("expected reasoning item");
        };
        assert_eq!(reasoning.summary, "I think");
        assert_eq!(assistant.response_text(), "hello");
    }

    #[test]
    fn start_reasoning_item_creates_empty_running_reasoning_item() {
        let mut session = Session::default();
        session.start_assistant_turn();

        session.start_reasoning_item(Some("rs_1".to_string()));

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        let Item::Reasoning(reasoning) = &assistant.items[0] else {
            panic!("expected reasoning item");
        };

        assert_eq!(reasoning.status, ReasoningItemStatus::Running);
        assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
        assert!(reasoning.summary.is_empty());
    }

    #[test]
    fn start_reasoning_item_deduplicates_running_provider_id() {
        let mut session = Session::default();
        session.start_assistant_turn();

        session.start_reasoning_item(Some("rs_1".to_string()));
        session.start_reasoning_item(Some("rs_1".to_string()));

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };

        assert_eq!(assistant.items.len(), 1);
    }

    #[test]
    fn append_reasoning_summary_delta_updates_started_reasoning_by_provider_id() {
        let mut session = Session::default();
        session.start_assistant_turn();

        session.start_reasoning_item(Some("rs_1".to_string()));
        session.append_response_text("answer");
        session.append_reasoning_summary_delta(Some("rs_1".to_string()), "checked");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        let Item::Reasoning(reasoning) = &assistant.items[0] else {
            panic!("expected reasoning item");
        };

        assert_eq!(assistant.items.len(), 2);
        assert_eq!(reasoning.summary, "checked");
    }

    #[test]
    fn complete_reasoning_item_stores_encrypted_content_for_replay() {
        let mut session = Session::default();
        session.start_assistant_turn();

        session.complete_reasoning_item(
            Some("rs_1".to_string()),
            vec!["summary".to_string()],
            vec!["visible".to_string()],
            Some("encrypted".to_string()),
        );

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        let Item::Reasoning(reasoning) = &assistant.items[0] else {
            panic!("expected reasoning item");
        };

        assert_eq!(reasoning.status, ReasoningItemStatus::Completed);
        assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
        assert_eq!(reasoning.summary, "summary");
        assert_eq!(reasoning.content, vec!["visible".to_string()]);
        assert_eq!(reasoning.encrypted_content.as_deref(), Some("encrypted"));
        assert!(reasoning.started_at.is_some());
        assert!(reasoning.ended_at.is_some());
    }

    fn user_turn_items(turn: &Turn) -> Option<Vec<&str>> {
        match turn {
            Turn::User(user) => Some(user.items.iter().map(|item| item.text.as_str()).collect()),
            Turn::Assistant(_) | Turn::Summary(_) => None,
        }
    }

    fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
        match turn {
            Turn::User(user) => Some(user.status()),
            Turn::Assistant(_) | Turn::Summary(_) => None,
        }
    }
}
