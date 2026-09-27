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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delegation: Option<Box<DelegationMetadata>>,
    pub(crate) id: Uuid,
    #[serde(default)]
    pub(crate) todos: Vec<super::todo::TodoItem>,
    pub(crate) turns: Vec<Turn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_restorations: Vec<RestoredUserTurn>,
    #[serde(skip, default)]
    pub(crate) settings: CallSettings,
    #[serde(skip, default)]
    pub(crate) open_accumulation_turn_id: Option<TurnId>,
    #[serde(skip, default)]
    pub(crate) submitting_batch: Vec<TurnId>,
}

/// The assignment is authored by the delegating assistant, never by the human.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssignmentProvenance {
    DelegatingAssistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedAssignment {
    pub provenance: AssignmentProvenance,
    pub text: String,
}

/// Configured agent identity color; resolved against the active UI theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentColor {
    Red,
    Blue,
    Green,
    Yellow,
    Purple,
    Orange,
    Pink,
    Cyan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationMetadata {
    pub delegating_session_id: Uuid,
    pub spawn_tool_call_id: String,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    pub assignment: DelegatedAssignment,
    pub label: String,
    /// None means the run has not reached a terminal outcome.
    pub outcome: Option<RunOutcome>,
}

/// Execution outcome, independent of whether the assignment was solved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOutcome {
    Completed {
        response: String,
    },
    Failed {
        error: String,
        incomplete_response: String,
    },
    Cancelled {
        incomplete_response: String,
    },
    Interrupted {
        incomplete_response: String,
    },
}

impl RunOutcome {
    pub fn response(&self) -> &str {
        match self {
            Self::Completed { response } => response,
            Self::Failed {
                incomplete_response,
                ..
            }
            | Self::Cancelled {
                incomplete_response,
            }
            | Self::Interrupted {
                incomplete_response,
            } => incomplete_response,
        }
    }

    pub fn is_incomplete(&self) -> bool {
        !matches!(self, Self::Completed { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ResultDeliveryState {
    #[default]
    Pending,
    Submitting,
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultAttribution {
    pub child_session_id: Uuid,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    pub label: String,
    pub outcome: RunOutcome,
    pub delivery: ResultDeliveryState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    /// A Delegated Result is never root assistant speech: the compiler enforces
    /// that distinction by construction, where a Some(attribution) field on
    /// AssistantTurn previously relied on every reader remembering to check it.
    DelegatedResult(DelegatedResultTurn),
    Summary(SummaryTurn),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedResultTurn {
    pub(crate) id: TurnId,
    pub(crate) delivered_at: DateTime<Utc>,
    pub(crate) attribution: ResultAttribution,
}

impl DelegatedResultTurn {
    pub fn attribution(&self) -> &ResultAttribution {
        &self.attribution
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTurn {
    pub(crate) id: TurnId,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) ended_at: DateTime<Utc>,
    pub(crate) items: Vec<UserItem>,
    #[serde(default)]
    pub(crate) tool_items: Vec<ToolItem>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) skill_request: Option<SkillRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredUserTurn {
    pub turn_id: TurnId,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum UserTurnStatus {
    #[default]
    Pending,
    Materializing,
    Ready,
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
    pub(crate) format: ToolRecordFormat,
    pub(crate) canonical_arguments: Option<serde_json::Value>,
    pub(crate) approval: Option<crate::tool::ToolApproval>,
    pub(crate) id: ItemId,
    #[serde(default)]
    pub(crate) provider_item_id: Option<String>,
    #[serde(default)]
    pub(crate) call_id: Option<String>,
    pub(crate) name: String,
    pub(crate) status: ToolItemStatus,
    pub(crate) input: String,
    pub(crate) output: Option<crate::tool::ToolResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolRecordFormat {
    #[serde(rename = "miso-tool-v1")]
    V1,
}

impl ToolItem {
    fn cancel(&mut self) {
        let result = crate::tool::ToolResult::from_execution(
            Err(crate::tool::ToolError::cancelled()),
            self.status == ToolItemStatus::Running,
        );
        self.status = if self.status == ToolItemStatus::Running {
            ToolItemStatus::Interrupted
        } else {
            ToolItemStatus::Cancelled
        };
        self.output = Some(result);
    }

    pub fn model_output(&self) -> Option<String> {
        self.result().map(|result| result.model_content())
    }

    fn validate_result(&self) -> Result<(), SessionValidationError> {
        use crate::tool::ToolStatus;
        let approval_required = matches!(
            self.status,
            ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved | ToolItemStatus::Denied
        );
        let canonical_required = approval_required
            || self.approval.is_some()
            || (self.provider_item_id.is_some()
                && matches!(
                    self.status,
                    ToolItemStatus::Running
                        | ToolItemStatus::Completed
                        | ToolItemStatus::Interrupted
                ));
        if (approval_required && self.approval.is_none())
            || (canonical_required && self.canonical_arguments.is_none())
        {
            return Err(SessionValidationError::InvalidToolLifecycle);
        }
        let expected = match self.status {
            ToolItemStatus::Pending
            | ToolItemStatus::AwaitingApproval
            | ToolItemStatus::Approved
            | ToolItemStatus::Running => None,
            ToolItemStatus::Completed => Some(ToolStatus::Completed),
            ToolItemStatus::Failed => Some(ToolStatus::Failed),
            ToolItemStatus::Denied => Some(ToolStatus::Denied),
            ToolItemStatus::Cancelled => Some(ToolStatus::Cancelled),
            ToolItemStatus::Interrupted => Some(ToolStatus::Interrupted),
        };
        match (expected, &self.output) {
            (None, None) => {}
            (Some(expected), Some(result)) => {
                let valid_fields = match result.status {
                    ToolStatus::Completed => {
                        result.output.is_some() && result.code.is_none() && result.message.is_none()
                    }
                    ToolStatus::Failed => {
                        result.output.is_none() && result.code.is_some() && result.message.is_some()
                    }
                    ToolStatus::Denied => {
                        result.output.is_none() && result.code.is_none() && result.message.is_some()
                    }
                    ToolStatus::Cancelled | ToolStatus::Interrupted => {
                        result.code.is_none() && result.message.is_none()
                    }
                };
                if result.status != expected || !valid_fields {
                    return Err(SessionValidationError::InvalidToolLifecycle);
                }
            }
            _ => return Err(SessionValidationError::InvalidToolLifecycle),
        }
        Ok(())
    }

    pub fn result(&self) -> Option<&crate::tool::ToolResult> {
        self.output.as_ref()
    }

    pub fn approval(&self) -> Option<&crate::tool::ToolApproval> {
        self.approval.as_ref()
    }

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
        self.output.as_ref().and_then(|result| {
            result
                .output
                .as_ref()
                .map(|output| output.text.as_str())
                .or(result.message.as_deref())
        })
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

    pub fn tool_items(&self) -> &[ToolItem] {
        &self.tool_items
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRequest {
    pub name: String,
    #[serde(default)]
    pub arguments: String,
}

/// A user message arriving at the agent command boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage {
    pub content: String,
    pub skill_request: Option<SkillRequest>,
}

impl UserMessage {
    pub fn with_skill(content: impl Into<String>, skill_request: SkillRequest) -> Self {
        Self {
            content: content.into(),
            skill_request: Some(skill_request),
        }
    }

    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            skill_request: None,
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
            delegation: None,
            id: Uuid::new_v4(),
            turns: Vec::new(),
            todos: Vec::new(),
            settings: CallSettings::default(),
            open_accumulation_turn_id: None,
            submitting_batch: Vec::new(),
            pending_restorations: Vec::new(),
        }
    }
}

impl Session {
    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        self.delegation.as_deref()
    }

    pub fn delegation_mut(&mut self) -> Option<&mut DelegationMetadata> {
        self.delegation.as_deref_mut()
    }

    /// Import a committed terminal child outcome once, only into its owner.
    pub fn import_child_result(&mut self, child: &Session) -> bool {
        let Some(delegation) = child.delegation() else {
            return false;
        };
        let Some(outcome) = &delegation.outcome else {
            return false;
        };
        if delegation.delegating_session_id != self.id || self.turns.iter().any(|turn| {
            matches!(turn, Turn::DelegatedResult(result) if result.attribution.child_session_id == child.id)
        }) {
            return false;
        }
        let now = Utc::now();
        self.turns.push(Turn::DelegatedResult(DelegatedResultTurn {
            id: Uuid::new_v4(),
            delivered_at: now,
            attribution: ResultAttribution {
                child_session_id: child.id,
                definition: delegation.definition.clone(),
                color: delegation.color,
                label: delegation.label.clone(),
                outcome: outcome.clone(),
                delivery: ResultDeliveryState::Pending,
            },
        }));
        true
    }

    pub(crate) fn has_pending_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Pending)
    }

    pub(crate) fn has_submitting_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Submitting)
    }

    fn has_child_delivery(&self, state: ResultDeliveryState) -> bool {
        self.turns.iter().any(|turn| {
            matches!(turn, Turn::DelegatedResult(result) if result.attribution.delivery == state)
        })
    }

    /// A Pending result (in particular a Cancelled outcome, which waits for
    /// `explicit_prompt`) may sit behind assistant turns that were appended, sent,
    /// and answered while it stayed invisible to the projection. Newly selected
    /// turns are moved to the end, in their relative order, so a result that only
    /// now becomes visible is presented as new rather than spliced into a past
    /// position the model has already replied past.
    pub(crate) fn select_child_results(&mut self, explicit_prompt: bool) {
        let turns = std::mem::take(&mut self.turns);
        let mut kept = Vec::with_capacity(turns.len());
        let mut selected = Vec::new();
        for mut turn in turns {
            let is_selected = if let Turn::DelegatedResult(result) = &mut turn
                && result.attribution.delivery == ResultDeliveryState::Pending
                && (explicit_prompt
                    || matches!(
                        result.attribution.outcome,
                        RunOutcome::Completed { .. } | RunOutcome::Failed { .. }
                    )) {
                result.attribution.delivery = ResultDeliveryState::Submitting;
                true
            } else {
                false
            };
            if is_selected {
                selected.push(turn);
            } else {
                kept.push(turn);
            }
        }
        kept.extend(selected);
        self.turns = kept;
    }

    pub(crate) fn accept_child_results(&mut self) -> bool {
        self.update_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Accepted,
        )
    }

    pub(crate) fn revert_child_results(&mut self) {
        self.update_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Pending,
        );
    }

    fn update_child_delivery(
        &mut self,
        from: ResultDeliveryState,
        to: ResultDeliveryState,
    ) -> bool {
        let mut changed = false;
        for turn in &mut self.turns {
            if let Turn::DelegatedResult(result) = turn
                && result.attribution.delivery == from
            {
                result.attribution.delivery = to;
                changed = true;
            }
        }
        changed
    }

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

    pub fn todos(&self) -> &[super::todo::TodoItem] {
        &self.todos
    }

    pub fn pending_restorations(&self) -> &[RestoredUserTurn] {
        &self.pending_restorations
    }

    pub(crate) fn acknowledge_restorations(&mut self, turn_ids: &[TurnId]) {
        self.pending_restorations
            .retain(|turn| !turn_ids.contains(&turn.turn_id));
    }

    pub fn open_accumulation_turn_id(&self) -> Option<TurnId> {
        self.open_accumulation_turn_id
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Pending => Some(user.id),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
    }

    pub fn has_pending_user_turn(&self) -> bool {
        self.pending_user_turn_id().is_some()
    }

    pub fn has_ready_user_turn(&self) -> bool {
        self.turns
            .iter()
            .any(|turn| matches!(turn, Turn::User(user) if user.status == UserTurnStatus::Ready))
    }

    pub fn has_actionable_user_turn(&self) -> bool {
        self.has_pending_user_turn() || self.has_ready_user_turn()
    }

    pub fn submitting_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::User(user) if user.status == UserTurnStatus::Submitting => Some(user.id),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
    }

    pub fn has_submitting_user_turn(&self) -> bool {
        self.submitting_user_turn_id().is_some()
    }

    pub fn submitting_user_turn_ids(&self) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::User(user) if user.status == UserTurnStatus::Submitting => Some(user.id),
                Turn::User(_)
                | Turn::Assistant(_)
                | Turn::DelegatedResult(_)
                | Turn::Summary(_) => None,
            })
            .collect()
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

    pub fn create_pending_user_turn(&mut self, message: UserMessage) -> TurnId {
        let id = Uuid::new_v4();
        let now = Utc::now();
        self.turns.push(Turn::User(UserTurn {
            id,
            started_at: now,
            ended_at: now,
            items: vec![UserItem {
                skill_request: message.skill_request,
                text: message.content,
            }],
            tool_items: Vec::new(),
            status: UserTurnStatus::Pending,
        }));
        self.open_accumulation_turn_id = Some(id);
        id
    }

    pub fn append_to_user_turn(
        &mut self,
        turn_id: TurnId,
        message: UserMessage,
    ) -> Result<(), UserTurnUpdateError> {
        if self.open_accumulation_turn_id != Some(turn_id) {
            return Err(UserTurnUpdateError::ClosedUserTurn);
        }
        let user = self.user_turn_mut(turn_id)?;
        if !matches!(
            user.status,
            UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
        ) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        user.items.push(UserItem {
            skill_request: message.skill_request,
            text: message.content,
        });
        user.ended_at = Utc::now();
        Ok(())
    }

    pub fn start_user_turn_materialization(
        &mut self,
        turn_id: TurnId,
    ) -> Result<(), UserTurnUpdateError> {
        let user = self.user_turn_mut(turn_id)?;
        if !matches!(user.status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        user.status = UserTurnStatus::Materializing;
        Ok(())
    }

    pub fn attach_user_turn_snapshots(
        &mut self,
        turn_id: TurnId,
        snapshots: Vec<ToolItem>,
    ) -> Result<(), UserTurnUpdateError> {
        if snapshots.is_empty() {
            return Err(UserTurnUpdateError::EmptySnapshotBatch);
        }
        if snapshots.iter().any(|tool| !is_user_context_result(tool)) {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        let mut call_ids = HashSet::new();
        if snapshots
            .iter()
            .filter_map(|tool| tool.call_id.as_deref())
            .any(|call_id| !call_ids.insert(call_id) || self.has_tool_call_id(call_id))
        {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        let user = self.user_turn_mut(turn_id)?;
        if user.status != UserTurnStatus::Materializing {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        user.tool_items.extend(snapshots);
        user.status = UserTurnStatus::Ready;
        Ok(())
    }

    pub fn mark_user_turn_ready(&mut self, turn_id: TurnId) -> Result<(), UserTurnUpdateError> {
        let user = self.user_turn_mut(turn_id)?;
        if !matches!(
            user.status,
            UserTurnStatus::Pending | UserTurnStatus::Materializing
        ) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        user.status = UserTurnStatus::Ready;
        Ok(())
    }

    pub fn reject_user_turn(
        &mut self,
        turn_id: TurnId,
    ) -> Result<Vec<UserItem>, UserTurnUpdateError> {
        let index = self.user_turn_index(turn_id)?;
        let Turn::User(user) = &self.turns[index] else {
            unreachable!("user turn index must point to a user turn");
        };
        if !matches!(
            user.status,
            UserTurnStatus::Pending | UserTurnStatus::Materializing
        ) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        let Turn::User(user) = self.turns.remove(index) else {
            unreachable!("user turn index must point to a user turn");
        };
        if self.open_accumulation_turn_id == Some(turn_id) {
            self.open_accumulation_turn_id = None;
        }
        self.pending_restorations.push(RestoredUserTurn {
            turn_id,
            items: user.items.iter().map(|item| item.text.clone()).collect(),
        });
        Ok(user.items)
    }

    pub fn select_ready_user_turns(&mut self) -> Vec<TurnId> {
        if !self.submitting_batch.is_empty() {
            return Vec::new();
        }
        let selected: Vec<_> = self
            .turns
            .iter()
            .filter_map(|turn| match turn {
                Turn::User(user) if user.status == UserTurnStatus::Ready => Some(user.id),
                Turn::User(_)
                | Turn::Assistant(_)
                | Turn::DelegatedResult(_)
                | Turn::Summary(_) => None,
            })
            .collect();
        for turn in &mut self.turns {
            if let Turn::User(user) = turn
                && selected.contains(&user.id)
            {
                user.status = UserTurnStatus::Submitting;
            }
        }
        if !selected.is_empty() {
            if self
                .open_accumulation_turn_id
                .is_some_and(|id| selected.contains(&id))
            {
                self.open_accumulation_turn_id = None;
            }
            self.submitting_batch = selected.clone();
        }
        selected
    }

    pub fn mark_submitting_user_turns_done(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurnStatus::Done)
    }

    pub fn revert_submitting_user_turns_to_ready(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurnStatus::Ready)
    }

    pub fn recover_submitting_user_turns(&mut self) {
        for turn in &mut self.turns {
            if let Turn::User(user) = turn
                && user.status == UserTurnStatus::Submitting
            {
                user.status = UserTurnStatus::Ready;
            }
        }
        self.submitting_batch.clear();
        self.open_accumulation_turn_id = None;
    }

    pub(crate) fn recover_materializing_user_turns(&mut self) -> Vec<RestoredUserTurn> {
        let mut restored = Vec::new();
        self.turns.retain(|turn| {
            let Turn::User(user) = turn else {
                return true;
            };
            if user.status != UserTurnStatus::Materializing {
                return true;
            }
            restored.push(RestoredUserTurn {
                turn_id: user.id,
                items: user.items.iter().map(|item| item.text.clone()).collect(),
            });
            false
        });
        if !restored.is_empty() {
            self.open_accumulation_turn_id = None;
        }
        self.pending_restorations.extend(restored.iter().cloned());
        restored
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
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id,
            source_sha256: None,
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
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id,
            source_sha256: None,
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
        if tool.approval.is_some() {
            if tool.status != ToolItemStatus::Approved {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
        } else if tool.status != ToolItemStatus::Pending {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = ToolItemStatus::Running;
        Ok(())
    }

    pub fn prepare_provider_tool(
        &mut self,
        id: ItemId,
        request: crate::tool::GateRequest,
    ) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(id)?;
        if tool.status != ToolItemStatus::Pending || tool.canonical_arguments.is_some() {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.canonical_arguments = Some(request.arguments);
        tool.approval = request.approval;
        if tool.approval.is_some() {
            tool.status = ToolItemStatus::AwaitingApproval;
        }
        Ok(())
    }

    pub fn approve_provider_tool(&mut self, id: ItemId) -> Result<(), ToolItemUpdateError> {
        let tool = self.provider_tool_item_mut(id)?;
        if tool.status != ToolItemStatus::AwaitingApproval || tool.approval.is_none() {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        tool.status = ToolItemStatus::Approved;
        Ok(())
    }

    pub fn settle_provider_tool(
        &mut self,
        id: ItemId,
        result: crate::tool::ToolResult,
    ) -> Result<(), ToolItemUpdateError> {
        use crate::tool::ToolStatus;
        let tool = self.provider_tool_item_mut(id)?;
        if !matches!(
            tool.status,
            ToolItemStatus::Pending
                | ToolItemStatus::AwaitingApproval
                | ToolItemStatus::Approved
                | ToolItemStatus::Running
        ) {
            return Err(ToolItemUpdateError::TerminalToolItem);
        }
        let allowed = match result.status {
            ToolStatus::Completed | ToolStatus::Interrupted => {
                tool.status == ToolItemStatus::Running
            }
            ToolStatus::Denied => {
                tool.status == ToolItemStatus::AwaitingApproval && tool.approval.is_some()
            }
            ToolStatus::Cancelled => tool.status != ToolItemStatus::Running,
            ToolStatus::Failed => true,
        };
        if !allowed {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        let mut settled = tool.clone();
        settled.status = match result.status {
            ToolStatus::Completed => ToolItemStatus::Completed,
            ToolStatus::Failed => ToolItemStatus::Failed,
            ToolStatus::Denied => ToolItemStatus::Denied,
            ToolStatus::Cancelled => ToolItemStatus::Cancelled,
            ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        };
        settled.source_sha256 = result
            .output
            .as_ref()
            .and_then(|output| output.source_sha256.clone());
        settled.output = Some(result);
        settled
            .validate_result()
            .map_err(|_| ToolItemUpdateError::InvalidToolStatus)?;
        *tool = settled;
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
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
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

        if tool.approval.is_some() {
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
        tool.output = Some(crate::tool::ToolResult::from_execution(
            Ok(message.content.into()),
            false,
        ));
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
                tool.cancel();
                cancelled_any = true;
            }
        }
        cancelled_any
    }

    pub fn interrupt_open_tool_items(&mut self) -> bool {
        self.cancel_running_tool_items()
    }

    pub fn tool_item_status(&self, tool_item_id: ItemId) -> Option<ToolItemStatus> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items.iter().find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            }),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        })
    }

    pub fn tool_item_output(&self, tool_item_id: ItemId) -> Option<&str> {
        self.turns.iter().find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items.iter().find_map(|item| match item {
                Item::Tool(tool) if tool.id == tool_item_id => tool.output(),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            }),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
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
                    tool.cancel();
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
                Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
            })
            .unwrap_or(false)
    }

    fn streaming_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::Streaming => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
    }

    fn awaiting_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::AwaitingToolResponse => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
    }

    fn awaiting_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.turns.iter().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::AwaitingToolResponse => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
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
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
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
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
    }

    fn user_turn_index(&self, turn_id: TurnId) -> Result<usize, UserTurnUpdateError> {
        self.turns
            .iter()
            .position(|turn| matches!(turn, Turn::User(user) if user.id == turn_id))
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn user_turn_mut(&mut self, turn_id: TurnId) -> Result<&mut UserTurn, UserTurnUpdateError> {
        self.turns
            .iter_mut()
            .find_map(|turn| match turn {
                Turn::User(user) if user.id == turn_id => Some(user),
                Turn::User(_)
                | Turn::Assistant(_)
                | Turn::DelegatedResult(_)
                | Turn::Summary(_) => None,
            })
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.turns.iter().any(|turn| match turn {
            Turn::User(user) => user
                .tool_items
                .iter()
                .any(|tool| tool.call_id.as_deref() == Some(call_id)),
            Turn::Assistant(assistant) => assistant.items.iter().any(
                |item| matches!(item, Item::Tool(tool) if tool.call_id.as_deref() == Some(call_id)),
            ),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        })
    }

    fn transition_submitting_batch(
        &mut self,
        turn_ids: &[TurnId],
        to: UserTurnStatus,
    ) -> Result<(), UserTurnUpdateError> {
        if self.submitting_batch != turn_ids
            || turn_ids.is_empty()
            || turn_ids.iter().any(|&id| {
                !self.turns.iter().any(
                    |turn| matches!(turn, Turn::User(user) if user.id == id && user.status == UserTurnStatus::Submitting),
                )
            })
        {
            return Err(UserTurnUpdateError::InvalidUserTurnBatch);
        }
        for turn in &mut self.turns {
            if let Turn::User(user) = turn
                && turn_ids.contains(&user.id)
            {
                user.status = to;
            }
        }
        self.submitting_batch.clear();
        Ok(())
    }

    pub fn validate(&self) -> Result<(), SessionValidationError> {
        super::todo::validate_todos(&self.todos).map_err(SessionValidationError::InvalidTodos)?;
        let mut pending_user_turns = 0;
        let mut active_assistant_turns = 0;
        let mut tool_call_ids = HashSet::new();
        for turn in &self.turns {
            match turn {
                Turn::User(user) => {
                    if user.started_at > user.ended_at {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    match user.status {
                        UserTurnStatus::Pending => pending_user_turns += 1,
                        UserTurnStatus::Materializing
                        | UserTurnStatus::Ready
                        | UserTurnStatus::Submitting
                        | UserTurnStatus::Done => {}
                    }
                    let mut call_ids = HashSet::new();
                    for tool in &user.tool_items {
                        tool.validate_result()?;
                        if !matches!(tool.name.as_str(), "read" | "skill")
                            || tool.status != ToolItemStatus::Completed
                            || tool.output.is_none()
                            || tool.call_id.as_deref().is_none_or(str::is_empty)
                            || tool.provider_item_id.is_some()
                        {
                            return Err(SessionValidationError::InvalidUserToolItem);
                        }
                        if let Some(call_id) = tool.call_id.as_deref() {
                            if !call_ids.insert(call_id) {
                                return Err(SessionValidationError::InvalidUserToolItem);
                            }
                            if !tool_call_ids.insert(call_id) {
                                return Err(SessionValidationError::DuplicateToolCorrelation);
                            }
                        }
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
                                || !call_ids.insert(call_id)
                                || !tool_call_ids.insert(call_id))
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
                        tool.validate_result()?;
                    }
                }
                Turn::DelegatedResult(_) => {}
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
        if active_assistant_turns > 1 {
            return Err(SessionValidationError::MultipleActiveAssistantTurns);
        }
        Ok(())
    }
}

fn is_user_context_result(tool: &ToolItem) -> bool {
    matches!(tool.name.as_str(), "read" | "skill")
        && tool.validate_result().is_ok()
        && tool.status == ToolItemStatus::Completed
        && tool.output.is_some()
        && tool
            .call_id
            .as_deref()
            .is_some_and(|call_id| !call_id.is_empty())
        && tool.provider_item_id.is_none()
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UserTurnUpdateError {
    #[error("user turn is unknown")]
    UnknownUserTurn,
    #[error("user turn status does not permit this operation")]
    InvalidUserTurnStatus,
    #[error("user turn is closed to further accumulation")]
    ClosedUserTurn,
    #[error("user snapshot batch is empty")]
    EmptySnapshotBatch,
    #[error("user snapshot is invalid")]
    InvalidUserSnapshot,
    #[error("user turn batch does not match the current submission")]
    InvalidUserTurnBatch,
}

#[derive(Debug, Error)]
pub enum SessionValidationError {
    #[error("invalid checklist: {0}")]
    InvalidTodos(&'static str),
    #[error("assistant turn status and ended_at do not agree")]
    InvalidAssistantLifecycle,
    #[error("turn timestamps are invalid")]
    InvalidTurnTimestamps,
    #[error("session contains multiple pending user turns")]
    MultiplePendingUserTurns,
    #[error("session contains multiple active assistant turns")]
    MultipleActiveAssistantTurns,
    #[error("provider tool correlation IDs must be paired")]
    UnpairedToolCorrelation,
    #[error("provider tool correlation IDs must be unique within an assistant turn")]
    DuplicateToolCorrelation,
    #[error("tool status and output do not agree")]
    InvalidToolLifecycle,
    #[error("user-owned tool items must be completed read or skill results with a call ID")]
    InvalidUserToolItem,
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
                skill_request: None,
                text: "hello".to_string(),
            }],
            tool_items: Vec::new(),
            status,
        })
    }

    fn session_with_user_tool_item(mut tool_item: serde_json::Value) -> Session {
        let now = Utc::now();
        tool_item["id"] = serde_json::json!(Uuid::new_v4());
        tool_item["format"] = serde_json::json!("miso-tool-v1");
        if let Some(text) = tool_item["output"].as_str() {
            let result = fixture_tool_result(
                serde_json::from_value(tool_item["status"].clone()).unwrap(),
                text.to_string(),
            );
            tool_item["output"] = serde_json::to_value(result).unwrap();
        }
        serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "turns": [{
                "User": {
                    "id": Uuid::new_v4(),
                    "started_at": now,
                    "ended_at": now,
                    "items": [{ "text": "hello" }],
                    "tool_items": [tool_item],
                    "status": "Ready"
                }
            }]
        }))
        .unwrap()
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
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "approval".to_string(),
                status,
                input: "Need approval?".to_string(),
                output: (output.map(str::to_string))
                    .map(|text| crate::agent::types::fixture_tool_result(status, text)),
            }),
        )
    }

    fn user_read_tool_item(call_id: &str) -> ToolItem {
        ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            source_sha256: None,
            provider_item_id: None,
            call_id: Some(call_id.to_string()),
            name: "read".to_string(),
            status: ToolItemStatus::Completed,
            input: "{}".to_string(),
            output: (Some("done".to_string())).map(|text| {
                crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
            }),
        }
    }

    fn provider_tool_item(call_id: &str) -> Item {
        Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            source_sha256: None,
            provider_item_id: Some("fc_1".to_string()),
            call_id: Some(call_id.to_string()),
            name: "read".to_string(),
            status: ToolItemStatus::Completed,
            input: "{}".to_string(),
            output: (Some("done".to_string())).map(|text| {
                crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
            }),
        })
    }

    fn reasoning_item(text: &str) -> Item {
        Item::Reasoning(ReasoningItem::new(text, ReasoningItemStatus::Running))
    }

    #[test]
    fn skill_request_round_trips_and_legacy_items_remain_unchanged() {
        let legacy = serde_json::json!({"text":"hello"});
        let item: UserItem = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(item).unwrap(), legacy);
        let requested = serde_json::json!({"text":"/review @src", "skill_request":{"name":"review", "arguments":"@src"}});
        let item: UserItem = serde_json::from_value(requested.clone()).unwrap();
        assert_eq!(serde_json::to_value(item).unwrap(), requested);
    }

    #[test]
    fn user_skill_results_attach_and_replay_without_catalog() {
        let mut session = Session::default();
        let turn = session.create_pending_user_turn(UserMessage::new("/review @src"));
        session.start_user_turn_materialization(turn).unwrap();
        let mut skill = user_read_tool_item("skill_1");
        skill.name = "skill".into();
        skill.input = r#"{"name":"review","arguments":"@src"}"#.into();
        session
            .attach_user_turn_snapshots(turn, vec![skill])
            .unwrap();
        session.validate().unwrap();
        let replay: Session =
            serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        replay.validate().unwrap();
        assert_eq!(session.turns(), replay.turns());
    }

    #[test]
    fn user_skill_results_reject_invalid_ownership_status_and_correlation() {
        for variant in 0..4 {
            let mut session = Session::default();
            let turn = session.create_pending_user_turn(UserMessage::new("/review"));
            session.start_user_turn_materialization(turn).unwrap();
            let mut tool = user_read_tool_item("skill_1");
            tool.name = "skill".into();
            match variant {
                0 => tool.provider_item_id = Some("provider".into()),
                1 => tool.call_id = None,
                2 => tool.status = ToolItemStatus::Failed,
                _ => tool.output = None,
            }
            assert_eq!(
                session.attach_user_turn_snapshots(turn, vec![tool]),
                Err(UserTurnUpdateError::InvalidUserSnapshot)
            );
        }
    }

    #[test]
    fn skill_messages_preserve_requests_on_initial_and_steering_items() {
        let request = SkillRequest {
            name: "review".into(),
            arguments: "@src".into(),
        };
        let mut session = Session::default();
        let turn = session
            .create_pending_user_turn(UserMessage::with_skill("/review @src", request.clone()));
        session
            .append_to_user_turn(
                turn,
                UserMessage::with_skill("/skill:review @src", request.clone()),
            )
            .unwrap();
        let Turn::User(user) = &session.turns[0] else {
            panic!("expected user turn");
        };
        assert_eq!(user.items[0].text, "/review @src");
        assert_eq!(user.items[1].text, "/skill:review @src");
        assert!(
            user.items
                .iter()
                .all(|item| item.skill_request.as_ref() == Some(&request))
        );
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
    fn create_pending_user_turn_creates_pending_user_turn() {
        let mut session = Session::default();

        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));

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
            delegation: None,
            todos: Vec::new(),
            id: Uuid::new_v4(),
            turns: vec![
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: base,
                    ended_at: base,
                    items: vec![UserItem {
                        skill_request: None,
                        text: "hello".to_string(),
                    }],
                    tool_items: Vec::new(),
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
            open_accumulation_turn_id: None,
            submitting_batch: Vec::new(),
            pending_restorations: Vec::new(),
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
    fn select_ready_user_turns_transitions_all_ready_turns_in_order() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.mark_user_turn_ready(first).unwrap();
        session.mark_user_turn_ready(second).unwrap();

        assert_eq!(session.select_ready_user_turns(), vec![first, second]);
        assert_eq!(session.pending_user_turn_id(), None);
    }

    #[test]
    fn append_to_user_turn_accumulates_an_exact_open_turn() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        session
            .append_to_user_turn(first, UserMessage::new("second"))
            .unwrap();

        assert_eq!(session.turns.len(), 1);
        assert_eq!(session.pending_user_turn_id(), Some(first));
        assert_eq!(
            user_turn_items(&session.turns[0]),
            Some(vec!["first", "second"])
        );
    }

    #[test]
    fn materialization_attaches_snapshots_atomically_and_marks_ready() {
        let mut session = Session::default();
        let id = session.create_pending_user_turn(UserMessage::new("hello"));
        session.start_user_turn_materialization(id).unwrap();

        session
            .attach_user_turn_snapshots(id, vec![user_read_tool_item("read_1")])
            .unwrap();

        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn selecting_ready_batch_preserves_unselected_materializing_accumulation() {
        let mut session = Session::default();
        let ready = session.create_pending_user_turn(UserMessage::new("ready"));
        session.mark_user_turn_ready(ready).unwrap();
        let preparing = session.create_pending_user_turn(UserMessage::new("@context.txt"));
        session.start_user_turn_materialization(preparing).unwrap();
        assert_eq!(session.select_ready_user_turns(), vec![ready]);
        assert_eq!(session.open_accumulation_turn_id(), Some(preparing));
        session
            .append_to_user_turn(preparing, UserMessage::new("more context"))
            .unwrap();
    }

    #[test]
    fn submitting_batch_transitions_to_done_without_merging_turns() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.mark_user_turn_ready(first).unwrap();
        session.mark_user_turn_ready(second).unwrap();
        let batch = session.select_ready_user_turns();

        session.mark_submitting_user_turns_done(&batch).unwrap();

        assert_eq!(session.submitting_user_turn_id(), None);
        assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["first"]));
        assert_eq!(user_turn_items(&session.turns[1]), Some(vec!["second"]));
    }

    #[test]
    fn submitting_batch_rolls_back_to_ready_without_merging_turns() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.mark_user_turn_ready(first).unwrap();
        session.mark_user_turn_ready(second).unwrap();
        let batch = session.select_ready_user_turns();

        session
            .revert_submitting_user_turns_to_ready(&batch)
            .unwrap();

        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Ready)
        );
        assert_eq!(
            user_turn_status(&session.turns[1]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn selected_turn_remains_closed_after_startup_rollback() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(turn_id).unwrap();
        let batch = session.select_ready_user_turns();
        session
            .revert_submitting_user_turns_to_ready(&batch)
            .unwrap();

        let result = session.append_to_user_turn(turn_id, UserMessage::new("second"));

        assert_eq!(result, Err(UserTurnUpdateError::ClosedUserTurn));
    }

    #[test]
    fn submitting_batch_transition_rejects_a_nonmatching_batch() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(first).unwrap();
        let batch = session.select_ready_user_turns();
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.mark_user_turn_ready(second).unwrap();

        let result = session.mark_submitting_user_turns_done(&[batch[0], second]);

        assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
    }

    #[test]
    fn appendable_ready_turn_returns_to_materializing_for_incremental_preparation() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(turn_id).unwrap();
        session
            .append_to_user_turn(turn_id, UserMessage::new("second"))
            .unwrap();

        session.start_user_turn_materialization(turn_id).unwrap();

        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Materializing)
        );
    }

    #[test]
    fn snapshot_attachment_leaves_turn_unchanged_when_any_snapshot_is_invalid() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        session.start_user_turn_materialization(turn_id).unwrap();
        let mut invalid = user_read_tool_item("read_2");
        invalid.output = None;

        let result = session
            .attach_user_turn_snapshots(turn_id, vec![user_read_tool_item("read_1"), invalid]);

        assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
        let Turn::User(user) = &session.turns[0] else {
            panic!("expected user turn");
        };
        assert!(user.tool_items.is_empty());
        assert_eq!(user.status, UserTurnStatus::Materializing);
    }

    #[test]
    fn snapshot_attachment_rejects_duplicate_call_ids_atomically() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        session.start_user_turn_materialization(turn_id).unwrap();

        let result = session.attach_user_turn_snapshots(
            turn_id,
            vec![user_read_tool_item("read_1"), user_read_tool_item("read_1")],
        );

        assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
        let Turn::User(user) = &session.turns[0] else {
            panic!("expected user turn");
        };
        assert!(user.tool_items.is_empty());
        assert_eq!(user.status, UserTurnStatus::Materializing);
    }

    #[test]
    fn snapshot_attachment_rejects_call_ids_already_in_session_history() {
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        session.start_user_turn_materialization(first).unwrap();
        session
            .attach_user_turn_snapshots(first, vec![user_read_tool_item("read_1")])
            .unwrap();
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.start_user_turn_materialization(second).unwrap();

        let result =
            session.attach_user_turn_snapshots(second, vec![user_read_tool_item("read_1")]);

        assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
        let Turn::User(user) = &session.turns[1] else {
            panic!("expected user turn");
        };
        assert!(user.tool_items.is_empty());
        assert_eq!(user.status, UserTurnStatus::Materializing);
    }

    #[test]
    fn rejection_removes_the_complete_materializing_turn_and_returns_its_items() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
        session
            .append_to_user_turn(turn_id, UserMessage::new("second"))
            .unwrap();
        session.start_user_turn_materialization(turn_id).unwrap();

        let items = session.reject_user_turn(turn_id).unwrap();

        assert_eq!(
            items.into_iter().map(|item| item.text).collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert!(session.turns.is_empty());
    }

    #[test]
    fn recovery_removes_materializing_turns_and_returns_their_items_in_order() {
        let first = user_turn(UserTurnStatus::Materializing);
        let second = user_turn(UserTurnStatus::Materializing);
        let Turn::User(first_user) = &first else {
            unreachable!();
        };
        let Turn::User(second_user) = &second else {
            unreachable!();
        };
        let first_id = first_user.id;
        let second_id = second_user.id;
        let mut session = Session {
            turns: vec![first, user_turn(UserTurnStatus::Ready), second],
            ..Session::default()
        };

        let restored = session.recover_materializing_user_turns();

        assert_eq!(
            restored,
            vec![
                RestoredUserTurn {
                    turn_id: first_id,
                    items: vec!["hello".to_string()],
                },
                RestoredUserTurn {
                    turn_id: second_id,
                    items: vec!["hello".to_string()],
                },
            ]
        );
        assert_eq!(session.turns.len(), 1);
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn invalid_batch_does_not_partially_transition_submitting_turns() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        session.mark_user_turn_ready(turn_id).unwrap();
        let batch = session.select_ready_user_turns();

        let result = session.mark_submitting_user_turns_done(&[batch[0], Uuid::new_v4()]);

        assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
        assert_eq!(
            user_turn_status(&session.turns[0]),
            Some(UserTurnStatus::Submitting)
        );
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
    fn validate_accepts_multiple_submitting_user_turns() {
        let session = Session {
            turns: vec![
                user_turn(UserTurnStatus::Submitting),
                user_turn(UserTurnStatus::Submitting),
            ],
            ..Session::default()
        };

        assert!(session.validate().is_ok());
    }

    #[test]
    fn user_turn_sidecar_defaults_when_deserializing_legacy_records() {
        let now = Utc::now();
        let session: Session = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "turns": [{
                "User": {
                    "id": Uuid::new_v4(),
                    "started_at": now,
                    "ended_at": now,
                    "items": [{ "text": "hello" }],
                    "status": "Done"
                }
            }]
        }))
        .unwrap();

        let value = serde_json::to_value(session).unwrap();

        assert_eq!(
            value["turns"][0]["User"]["tool_items"],
            serde_json::json!([])
        );
    }

    #[test]
    fn validate_accepts_completed_user_owned_read_tool_items() {
        let session = session_with_user_tool_item(serde_json::json!({
            "id": Uuid::new_v4(),
            "provider_item_id": null,
            "call_id": "user_read_1",
            "name": "read",
            "status": "Completed",
            "input": "{\"path\":\"README.md\"}",
            "output": "Read lines 1-1 from README.md."
        }));

        assert!(session.validate().is_ok());
        assert_eq!(
            serde_json::to_value(session).unwrap()["turns"][0]["User"]["tool_items"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn validate_rejects_duplicate_user_owned_tool_call_ids() {
        let now = Utc::now();
        let session = Session {
            turns: vec![Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![UserItem {
                    skill_request: None,
                    text: "hello".to_string(),
                }],
                tool_items: vec![
                    ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("user_read_1".to_string()),
                        name: "read".to_string(),
                        status: ToolItemStatus::Completed,
                        input: "{}".to_string(),
                        output: (Some("first".to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(
                                ToolItemStatus::Completed,
                                text,
                            )
                        }),
                    },
                    ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: Some("user_read_1".to_string()),
                        name: "read".to_string(),
                        status: ToolItemStatus::Completed,
                        input: "{}".to_string(),
                        output: (Some("second".to_string())).map(|text| {
                            crate::agent::types::fixture_tool_result(
                                ToolItemStatus::Completed,
                                text,
                            )
                        }),
                    },
                ],
                status: UserTurnStatus::Ready,
            })],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::InvalidUserToolItem)
        ));
    }

    #[test]
    fn validate_rejects_duplicate_tool_call_ids_across_user_turns() {
        let now = Utc::now();
        let session = Session {
            turns: vec![
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    tool_items: vec![user_read_tool_item("call_1")],
                    status: UserTurnStatus::Done,
                }),
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    tool_items: vec![user_read_tool_item("call_1")],
                    status: UserTurnStatus::Done,
                }),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::DuplicateToolCorrelation)
        ));
    }

    #[test]
    fn validate_rejects_duplicate_tool_call_ids_across_user_and_assistant_turns() {
        let now = Utc::now();
        let session = Session {
            turns: vec![
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    tool_items: vec![user_read_tool_item("call_1")],
                    status: UserTurnStatus::Done,
                }),
                assistant_turn(TurnStatus::Finalized, vec![provider_tool_item("call_1")]),
            ],
            ..Session::default()
        };

        assert!(matches!(
            session.validate(),
            Err(SessionValidationError::DuplicateToolCorrelation)
        ));
    }

    #[test]
    fn validate_rejects_invalid_user_owned_tool_items() {
        for tool_item in [
            serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "write", "status": "Completed", "input": "{}", "output": "done" }),
            serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "read", "status": "Pending", "input": "{}", "output": null }),
            serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "read", "status": "Completed", "input": "{}", "output": null }),
            serde_json::json!({ "provider_item_id": "fc_1", "call_id": "user_read_1", "name": "read", "status": "Completed", "input": "{}", "output": "done" }),
            serde_json::json!({ "provider_item_id": null, "call_id": "", "name": "read", "status": "Completed", "input": "{}", "output": "done" }),
        ] {
            assert!(session_with_user_tool_item(tool_item).validate().is_err());
        }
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
    fn validate_rejects_result_that_disagrees_with_tool_status() {
        let (_, item) = tool_item(
            ToolItemStatus::Completed,
            Some(r#"{"status":"denied","message":"denied by user"}"#),
        );
        let Item::Tool(mut tool) = item else {
            panic!("expected tool item");
        };
        tool.name = "runtime_tool".to_string();
        tool.output = Some(crate::tool::ToolResult::from_execution(
            Err(crate::tool::ToolError::denied("denied by user")),
            false,
        ));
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
    fn validate_accepts_domain_specific_failure_codes() {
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

        assert!(session.validate().is_ok());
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
    fn validate_accepts_denial_for_any_tool() {
        let (_, mut item) = tool_item(
            ToolItemStatus::Denied,
            Some(r#"{"status":"denied","message":"no"}"#),
        );
        let Item::Tool(tool) = &mut item else {
            unreachable!()
        };
        tool.canonical_arguments = Some(serde_json::json!({}));
        tool.approval = Some(crate::tool::ToolApproval {
            title: "approve".into(),
            details: serde_json::json!({}),
        });
        let session = Session {
            turns: vec![assistant_turn(TurnStatus::Finalized, vec![item])],
            ..Session::default()
        };

        assert!(session.validate().is_ok());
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
        let user_turn_id = session.create_pending_user_turn(UserMessage::new("follow up"));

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

        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest::new(serde_json::json!({})),
            )
            .unwrap();
        session.start_provider_tool_item(tool_id).unwrap();
        session
            .settle_provider_tool(
                tool_id,
                crate::tool::ToolResult::from_execution(Ok("Read lines 1-1.".into()), true),
            )
            .unwrap();

        let tool = session.provider_tool_item(tool_id).unwrap();
        assert_eq!(tool.provider_item_id.as_deref(), Some("fc_1"));
        assert_eq!(tool.call_id.as_deref(), Some("call_1"));
        assert_eq!(tool.status, ToolItemStatus::Completed);
        assert_eq!(tool.output(), Some("Read lines 1-1."));
    }

    #[test]
    fn successful_result_cannot_bypass_approval() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();

        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(tool_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        let result = session.settle_provider_tool(
            tool_id,
            crate::tool::ToolResult::from_execution(Ok("unauthorized output".into()), true),
        );

        assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::AwaitingApproval)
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
        session
            .prepare_provider_tool(first, crate::tool::GateRequest::new(serde_json::json!({})))
            .unwrap();
        session.start_provider_tool_item(first).unwrap();
        session
            .settle_provider_tool(
                first,
                crate::tool::ToolResult::from_execution(Ok("done".into()), true),
            )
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
    fn unfinished_legacy_tool_records_are_rejected() {
        let error = serde_json::from_value::<ToolItem>(serde_json::json!({
            "id": Uuid::nil(),
            "name": "approval",
            "status": "Pending",
            "input": "approve?",
            "output": null
        }))
        .unwrap_err();

        assert!(error.to_string().contains("format"));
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
            Some(ToolItemStatus::Interrupted)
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
            Some(ToolItemStatus::Interrupted)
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
                    skill_request: None,
                    text: "hello".to_string(),
                },
                UserItem {
                    skill_request: None,
                    text: " world".to_string(),
                },
            ],
            tool_items: Vec::new(),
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
        session.create_pending_user_turn(UserMessage::new("follow up"));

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
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: Uuid::new_v4(),
                        source_sha256: None,
                        provider_item_id: None,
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
        session.create_pending_user_turn(UserMessage::new("follow up"));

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
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
        match turn {
            Turn::User(user) => Some(user.status()),
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }
    #[test]
    fn tool_items_serialize_provider_call_ids_and_shell_lifecycle_states() {
        let item = ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::nil(),
            source_sha256: None,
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
        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(tool_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();

        session.approve_provider_tool(tool_id).unwrap();

        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Approved)
        );
    }

    #[test]
    fn cancellation_settles_each_open_state_through_the_common_result() {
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
            session
                .prepare_provider_tool(
                    tool_id,
                    crate::tool::GateRequest {
                        arguments: serde_json::from_str(
                            session.provider_tool_item(tool_id).unwrap().input(),
                        )
                        .unwrap(),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        exclusive_resource: None,
                    },
                )
                .unwrap();
            if source_status != ToolItemStatus::AwaitingApproval {
                session.approve_provider_tool(tool_id).unwrap();
            }
            if source_status == ToolItemStatus::Running {
                session.start_provider_tool_item(tool_id).unwrap();
            }

            let running = source_status == ToolItemStatus::Running;
            session
                .settle_provider_tool(
                    tool_id,
                    crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::cancelled()),
                        running,
                    ),
                )
                .unwrap();
            assert_eq!(
                session.tool_item_status(tool_id),
                Some(if running {
                    ToolItemStatus::Interrupted
                } else {
                    ToolItemStatus::Cancelled
                })
            );
            assert_eq!(
                session
                    .provider_tool_item(tool_id)
                    .unwrap()
                    .result()
                    .unwrap()
                    .status,
                if running {
                    crate::tool::ToolStatus::Interrupted
                } else {
                    crate::tool::ToolStatus::Cancelled
                }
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
            session
                .prepare_provider_tool(
                    tool_id,
                    crate::tool::GateRequest {
                        arguments: serde_json::from_str(
                            session.provider_tool_item(tool_id).unwrap().input(),
                        )
                        .unwrap(),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        exclusive_resource: None,
                    },
                )
                .unwrap();
        }
        session.approve_provider_tool(approved_id).unwrap();
        session.approve_provider_tool(running_id).unwrap();
        session.start_provider_tool_item(running_id).unwrap();

        assert!(session.interrupt_open_tool_items());

        for (tool_id, expected) in [
            (awaiting_id, ToolItemStatus::Cancelled),
            (approved_id, ToolItemStatus::Cancelled),
            (running_id, ToolItemStatus::Interrupted),
        ] {
            assert_eq!(session.tool_item_status(tool_id), Some(expected));
            assert!(
                session
                    .provider_tool_item(tool_id)
                    .unwrap()
                    .result()
                    .is_some()
            );
        }
        session.validate().unwrap();
    }

    #[test]
    fn completed_legacy_tool_records_are_rejected() {
        let error = serde_json::from_value::<ToolItem>(serde_json::json!({
            "id": Uuid::nil(),
            "name": "shell",
            "status": "Completed",
            "input": "pwd",
            "output": null
        }))
        .unwrap_err();

        assert!(error.to_string().contains("format"));
    }
}

#[cfg(test)]
mod common_tool_tests {
    use super::*;
    use crate::tool::{GateRequest, ToolApproval, ToolError, ToolResult};
    use serde_json::json;

    #[test]
    fn generic_approval_and_terminal_result_preserve_domain_errors() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call("provider", "call", "runtime_action", "{}")
            .unwrap();
        let mut request = GateRequest::new(json!({"resolved":true}));
        request.approval = Some(ToolApproval {
            title: "Review runtime action".into(),
            details: json!({"resource":"record"}),
        });
        session.prepare_provider_tool(id, request).unwrap();
        session.approve_provider_tool(id).unwrap();
        session.start_provider_tool_item(id).unwrap();
        let result =
            ToolResult::from_execution(Err(ToolError::failure("service_busy", "try later")), true);
        session.settle_provider_tool(id, result.clone()).unwrap();
        assert_eq!(
            session.provider_tool_item(id).unwrap().result(),
            Some(&result)
        );
        assert!(session.settle_provider_tool(id, result).is_err());
    }

    #[test]
    fn generic_settlement_rejects_invalid_transitions_and_payloads_atomically() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call("p", "c", "runtime", "{}")
            .unwrap();
        let before = session.clone();
        assert!(
            session
                .settle_provider_tool(
                    id,
                    ToolResult::from_execution(Err(ToolError::denied("no")), false)
                )
                .is_err()
        );
        assert_eq!(session, before);
        session.start_provider_tool_item(id).unwrap();
        let before = session.clone();
        let mut result = ToolResult::from_execution(Ok("done".into()), true);
        result.output = None;
        assert!(session.settle_provider_tool(id, result).is_err());
        assert!(
            session
                .settle_provider_tool(
                    id,
                    ToolResult::from_execution(Err(ToolError::cancelled()), false)
                )
                .is_err()
        );
        assert_eq!(session, before);
    }

    #[test]
    fn malformed_approval_facts_are_rejected() {
        for status in [
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
            ToolItemStatus::Denied,
        ] {
            for missing_approval in [false, true] {
                if status == ToolItemStatus::Running && !missing_approval {
                    continue;
                }
                let mut session = Session::default();
                session.start_assistant_turn();
                let id = session
                    .append_provider_tool_call("p", "c", "runtime", "{}")
                    .unwrap();
                let tool = session.provider_tool_item_mut(id).unwrap();
                tool.status = status;
                tool.canonical_arguments = (!missing_approval).then(|| json!({}));
                tool.approval = missing_approval.then(|| ToolApproval {
                    title: "approve".into(),
                    details: json!({}),
                });
                if status == ToolItemStatus::Denied {
                    tool.output = Some(ToolResult::from_execution(
                        Err(ToolError::denied("no")),
                        false,
                    ));
                }
                assert!(
                    session.validate().is_err(),
                    "{status:?}, missing canonical: {missing_approval}"
                );
            }
        }
    }

    #[test]
    fn contradictory_terminal_result_fields_are_rejected_atomically() {
        for status in [
            crate::tool::ToolStatus::Completed,
            crate::tool::ToolStatus::Failed,
            crate::tool::ToolStatus::Denied,
            crate::tool::ToolStatus::Cancelled,
            crate::tool::ToolStatus::Interrupted,
        ] {
            let mut session = Session::default();
            session.start_assistant_turn();
            let id = session
                .append_provider_tool_call("p", "c", "runtime", "{}")
                .unwrap();
            let mut request = GateRequest::new(json!({}));
            request.approval = Some(ToolApproval {
                title: "approve".into(),
                details: json!({}),
            });
            session.prepare_provider_tool(id, request).unwrap();
            if !matches!(
                status,
                crate::tool::ToolStatus::Denied | crate::tool::ToolStatus::Cancelled
            ) {
                session.approve_provider_tool(id).unwrap();
                session.start_provider_tool_item(id).unwrap();
            }
            let before = session.clone();
            let result = ToolResult {
                status,
                output: Some("misleading success".into()),
                code: Some("failure".into()),
                message: Some("failed".into()),
            };
            assert!(
                session.settle_provider_tool(id, result).is_err(),
                "{status:?}"
            );
            assert_eq!(session, before);
        }
    }

    #[test]
    fn tool_records_require_the_new_format_even_when_unfinished() {
        let record = json!({"id":Uuid::new_v4(),"provider_item_id":"p","call_id":"c","name":"read","status":"Pending","input":"{}","output":null});
        let error = serde_json::from_value::<ToolItem>(record).unwrap_err();
        assert!(error.to_string().contains("format"));
    }
}

#[cfg(test)]
pub(crate) fn fixture_tool_result(status: ToolItemStatus, text: String) -> crate::tool::ToolResult {
    use crate::tool::{ToolError, ToolOutput, ToolResult};
    let execution = match status {
        ToolItemStatus::Failed => Err(ToolError::failure("test_failure", text)),
        ToolItemStatus::Denied => Err(ToolError::denied(text)),
        ToolItemStatus::Cancelled | ToolItemStatus::Interrupted => {
            Err(ToolError::interrupted(ToolOutput::from(text)))
        }
        _ => Ok(ToolOutput::from(text)),
    };
    ToolResult::from_execution(execution, status != ToolItemStatus::Cancelled)
}

#[cfg(test)]
mod delegation_tests {
    use super::*;

    fn child(parent: &Session, outcome: RunOutcome) -> Session {
        let mut child = Session::new();
        child.delegation = Some(Box::new(DelegationMetadata {
            delegating_session_id: parent.id(),
            spawn_tool_call_id: "spawn-1".into(),
            definition: "general".into(),
            color: None,
            assignment: DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            label: "Inspection".into(),
            outcome: Some(outcome),
        }));
        child
    }

    #[test]
    fn identity_color_survives_import_and_legacy_records_default_to_automatic() {
        let mut parent = Session::new();
        let mut child = child(
            &parent,
            RunOutcome::Completed {
                response: "Full answer\nwith all details".into(),
            },
        );
        child.delegation.as_mut().unwrap().color = Some(AgentColor::Purple);
        let encoded = serde_json::to_value(&child).unwrap();
        assert_eq!(encoded["delegation"]["color"], "purple");
        let restored: Session = serde_json::from_value(encoded).unwrap();
        assert!(parent.import_child_result(&restored));
        let encoded = serde_json::to_value(&parent).unwrap();
        let restored: Session = serde_json::from_value(encoded).unwrap();
        let Turn::DelegatedResult(turn) = &restored.turns[0] else {
            panic!()
        };
        assert_eq!(turn.attribution().color, Some(AgentColor::Purple));
        assert_eq!(
            turn.attribution().outcome.response(),
            "Full answer\nwith all details"
        );

        let mut delegation = serde_json::to_value(child.delegation().unwrap()).unwrap();
        delegation.as_object_mut().unwrap().remove("color");
        let legacy: DelegationMetadata = serde_json::from_value(delegation).unwrap();
        assert_eq!(legacy.color, None);
        let mut attribution = serde_json::to_value(turn.attribution()).unwrap();
        attribution.as_object_mut().unwrap().remove("color");
        let legacy: ResultAttribution = serde_json::from_value(attribution).unwrap();
        assert_eq!(legacy.color, None);
        assert!(serde_json::to_value(legacy).unwrap().get("color").is_none());
    }

    #[test]
    fn child_delivery_selects_only_pending_and_accepts_only_selected() {
        let mut parent = Session::new();
        let first = child(
            &parent,
            RunOutcome::Completed {
                response: "first".into(),
            },
        );
        parent.import_child_result(&first);
        assert!(parent.has_pending_child_results());
        parent.select_child_results(true);
        let second = child(
            &parent,
            RunOutcome::Completed {
                response: "second".into(),
            },
        );
        parent.import_child_result(&second);
        assert!(parent.accept_child_results());
        let deliveries: Vec<_> = parent
            .turns()
            .iter()
            .filter_map(|t| match t {
                Turn::DelegatedResult(t) => Some(t.attribution().delivery),
                _ => None,
            })
            .collect();
        assert_eq!(
            deliveries,
            [ResultDeliveryState::Accepted, ResultDeliveryState::Pending]
        );
        parent.select_child_results(true);
        parent.revert_child_results();
        assert!(parent.has_pending_child_results());
        assert!(!parent.has_submitting_child_results());
    }

    #[test]
    fn cancelled_result_selected_later_moves_after_intervening_turns() {
        let mut parent = Session::new();
        let cancelled = child(
            &parent,
            RunOutcome::Cancelled {
                incomplete_response: "partial".into(),
            },
        );
        parent.import_child_result(&cancelled);
        // Cancelled outcomes wait for an explicit prompt; a non-explicit selection
        // must leave it Pending, invisible to the projection.
        parent.select_child_results(false);
        assert!(parent.has_pending_child_results());

        // Work continues while the result stays hidden: a later turn is appended
        // and answered without the model ever having seen the pending result.
        parent.start_assistant_turn();
        parent.append_response_text("later reply");
        parent.finalize_assistant_turn().unwrap();
        assert_eq!(parent.turns().len(), 2);
        assert!(matches!(&parent.turns()[0], Turn::DelegatedResult(_)));

        // Now the result becomes visible. It must be appended after the turn the
        // model already replied to, not spliced back into its original position.
        parent.select_child_results(true);
        assert_eq!(parent.turns().len(), 2);
        assert!(matches!(&parent.turns()[0], Turn::Assistant(_)));
        let Turn::DelegatedResult(result_turn) = &parent.turns()[1] else {
            panic!("expected the child result turn last");
        };
        assert_eq!(
            result_turn.attribution().delivery,
            ResultDeliveryState::Submitting
        );
    }

    #[test]
    fn delegation_metadata_and_delivery_round_trip() {
        for outcome in [
            RunOutcome::Completed {
                response: "I could not solve this".into(),
            },
            RunOutcome::Failed {
                error: "provider disconnected".into(),
                incomplete_response: "Partial answer".into(),
            },
            RunOutcome::Cancelled {
                incomplete_response: "Partial answer".into(),
            },
            RunOutcome::Interrupted {
                incomplete_response: "Partial answer".into(),
            },
        ] {
            let mut parent = Session::new();
            let child = child(&parent, outcome.clone());
            let decoded: Session =
                serde_json::from_str(&serde_json::to_string(&child).unwrap()).unwrap();
            assert_eq!(decoded, child);
            assert!(parent.import_child_result(&child));
            for delivery in [
                ResultDeliveryState::Pending,
                ResultDeliveryState::Submitting,
                ResultDeliveryState::Accepted,
            ] {
                let Turn::DelegatedResult(turn) = &mut parent.turns[0] else {
                    panic!()
                };
                let attribution = &mut turn.attribution;
                attribution.delivery = delivery;
                assert_eq!(attribution.outcome, outcome);
                let decoded: Session =
                    serde_json::from_str(&serde_json::to_string(&parent).unwrap()).unwrap();
                assert_eq!(decoded, parent);
                parent.validate().unwrap();
            }
        }
    }

    #[test]
    fn legacy_sessions_and_locally_authored_turns_have_no_metadata() {
        let mut session = Session::new();
        session.start_assistant_turn();
        let value = serde_json::to_value(&session).unwrap();
        assert!(value.get("delegation").is_none());
        assert!(value["turns"][0]["Assistant"].get("attribution").is_none());
        let decoded: Session = serde_json::from_value(value).unwrap();
        assert!(decoded.delegation().is_none());
        assert!(decoded.has_active_assistant_turn());
    }

    #[test]
    fn child_results_deduplicate_and_preserve_parent_ownership() {
        let mut parent = Session::new();
        let child = child(
            &parent,
            RunOutcome::Completed {
                response: "Unable to answer".into(),
            },
        );
        assert!(!Session::new().import_child_result(&child));
        assert!(parent.import_child_result(&child));
        assert!(!parent.import_child_result(&child));
        assert_eq!(parent.turns.len(), 1);
        let Turn::DelegatedResult(turn) = &parent.turns[0] else {
            panic!()
        };
        assert_eq!(turn.attribution().outcome.response(), "Unable to answer");
        assert!(!turn.attribution().outcome.is_incomplete());
    }

    #[test]
    fn imported_results_never_become_active_continuations_or_interruption_targets() {
        // A DelegatedResult turn carries no status field at all, so unlike the
        // old attributed-AssistantTurn representation there is no way to force
        // it into Streaming/AwaitingToolResponse/Interrupted — the compiler
        // rules it out by construction. This just confirms the session-level
        // invariants still hold for a freshly imported result.
        let mut parent = Session::new();
        let child = child(
            &parent,
            RunOutcome::Cancelled {
                incomplete_response: "partial".into(),
            },
        );
        parent.import_child_result(&child);
        assert!(matches!(parent.turns[0], Turn::DelegatedResult(_)));
        let before = parent.clone();
        assert!(!parent.has_active_assistant_turn());
        assert!(!parent.has_assistant_continuation_ready());
        assert!(!parent.is_in_flight());
        assert!(!parent.last_turn_interrupted());
        assert!(!parent.resume_assistant_continuation());
        parent.interrupt_assistant_turn();
        assert!(!parent.recover_open_tool_response_turns());
        assert_eq!(parent, before);
    }

    #[test]
    fn unfinished_children_are_not_imported() {
        let mut parent = Session::new();
        let mut child = child(
            &parent,
            RunOutcome::Completed {
                response: String::new(),
            },
        );
        child.delegation_mut().unwrap().outcome = None;
        let decoded: Session =
            serde_json::from_str(&serde_json::to_string(&child).unwrap()).unwrap();
        assert_eq!(decoded, child);
        assert!(!parent.import_child_result(&child));
        assert!(parent.turns().is_empty());
    }

    #[test]
    fn imported_result_does_not_hide_or_interrupt_local_work() {
        let mut parent = Session::new();
        parent.start_assistant_turn();
        parent.append_response_text("root");
        parent.await_tool_response();
        let child = child(
            &parent,
            RunOutcome::Failed {
                error: "network".into(),
                incomplete_response: "partial".into(),
            },
        );
        parent.import_child_result(&child);
        assert!(parent.has_assistant_continuation_ready());
        assert!(parent.resume_assistant_continuation());
        parent.append_response_text(" response");
        parent.interrupt_assistant_turn();
        let Turn::Assistant(local) = &parent.turns[0] else {
            panic!()
        };
        assert_eq!(local.response_text(), "root response");
        assert_eq!(local.status(), TurnStatus::Interrupted);
        let Turn::DelegatedResult(imported) = &parent.turns[1] else {
            panic!()
        };
        assert_eq!(imported.attribution().outcome.response(), "partial");
        assert!(imported.attribution().outcome.is_incomplete());
    }
}
