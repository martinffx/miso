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
    #[serde(default, skip_serializing_if = "SessionKind::is_root")]
    pub(crate) delegation: SessionKind,
    pub(crate) id: Uuid,
    #[serde(default)]
    pub(crate) todos: Vec<super::todo::TodoItem>,
    pub(crate) turns: Vec<Turn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_restorations: Vec<RestoredUserTurn>,
    #[serde(skip, default)]
    pub(crate) settings: CallSettings,
    #[serde(skip, default)]
    pub(crate) accumulation: Accumulation,
}

/// Which user turn, if any, is still open to receive further
/// `append_to_user_turn` calls. At most one turn is open at a time: the
/// pointer moves when a new turn is created or an existing one is
/// reopened (`Session::create_pending_user_turn`,
/// `Session::reopen_accumulation`), and it closes as a side effect of the
/// transition methods below rather than via a hand-written `= None` at each
/// call site. Runtime-only (`serde(skip)`): a freshly loaded session always
/// starts closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Accumulation {
    #[default]
    Closed,
    Open(TurnId),
}

impl Accumulation {
    fn turn_id(self) -> Option<TurnId> {
        match self {
            Accumulation::Closed => None,
            Accumulation::Open(id) => Some(id),
        }
    }

    fn is_open_for(self, id: TurnId) -> bool {
        self == Accumulation::Open(id)
    }

    /// Closes the accumulation, unconditionally.
    fn close(&mut self) {
        *self = Accumulation::Closed;
    }

    /// Closes the accumulation if it is currently open on `id`; a no-op
    /// otherwise.
    fn close_if(&mut self, id: TurnId) {
        if self.is_open_for(id) {
            self.close();
        }
    }

    /// Closes the accumulation if it is currently open on one of `ids`; a
    /// no-op otherwise.
    fn close_if_any(&mut self, ids: &[TurnId]) {
        if let Accumulation::Open(id) = *self
            && ids.contains(&id)
        {
            self.close();
        }
    }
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

/// Whether a `Session` is a root (interactive, user-facing) session or a
/// delegated child spawned to carry out an assignment on a root's behalf.
/// Parsed once at the type boundary instead of re-derived from
/// `Option<DelegationMetadata>` at every call site, so treating a root as a
/// child (or vice versa) is a compile error rather than a runtime `.expect()`
/// panic or a `.is_some()` check that can drift out of sync with reality.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum SessionKind {
    #[default]
    Root,
    Delegated(Box<DelegationMetadata>),
}

impl SessionKind {
    fn is_root(&self) -> bool {
        matches!(self, SessionKind::Root)
    }
}

/// Mirrors `Option<Box<DelegationMetadata>>` on the wire: a root session
/// serializes with no `"delegation"` key at all, and a delegated session
/// serializes `"delegation": { ...DelegationMetadata fields... }`, exactly as
/// before this type existed.
impl Serialize for SessionKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            SessionKind::Root => serializer.serialize_none(),
            SessionKind::Delegated(metadata) => serializer.serialize_some(metadata),
        }
    }
}

impl<'de> Deserialize<'de> for SessionKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let metadata = Option::<Box<DelegationMetadata>>::deserialize(deserializer)?;
        Ok(match metadata {
            Some(metadata) => SessionKind::Delegated(metadata),
            None => SessionKind::Root,
        })
    }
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

impl Turn {
    /// Thin accessor for the "give me the user turn, if this turn is one"
    /// check that used to be a repeated exhaustive match at every call site.
    pub fn as_user(&self) -> Option<&UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    pub fn as_user_mut(&mut self) -> Option<&mut UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    /// Thin accessor for the "give me the assistant turn, if this turn is
    /// one" check that used to be a repeated exhaustive match at every call
    /// site.
    pub fn as_assistant(&self) -> Option<&AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    pub fn as_assistant_mut(&mut self) -> Option<&mut AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }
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

/// Mirrors `AssistantTurn`'s on-disk shape exactly: a `status` discriminant
/// plus the `ended_at` field that used to vary independently of it. Parsing
/// happens once, here, at the storage boundary — `TryFrom` rejects any
/// combination where "status is terminal" and "ended_at is set" disagree,
/// the same mismatch `Session::validate()` used to catch later.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawAssistantTurn {
    id: TurnId,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    items: Vec<Item>,
    status: TurnStatus,
}

impl TryFrom<RawAssistantTurn> for AssistantTurn {
    type Error = String;

    fn try_from(raw: RawAssistantTurn) -> Result<Self, Self::Error> {
        let RawAssistantTurn {
            id,
            started_at,
            ended_at,
            items,
            status,
        } = raw;
        let status = match (status, ended_at) {
            (TurnStatus::Streaming, None) => AssistantTurnStatus::Streaming,
            (TurnStatus::AwaitingToolResponse, None) => AssistantTurnStatus::AwaitingToolResponse,
            (TurnStatus::Finalized, Some(ended_at)) => AssistantTurnStatus::Finalized { ended_at },
            (TurnStatus::Interrupted, Some(ended_at)) => {
                AssistantTurnStatus::Interrupted { ended_at }
            }
            (status, ended_at) => {
                return Err(format!(
                    "assistant turn status {status:?} disagrees with ended_at {ended_at:?}: \
                     terminal statuses (Finalized, Interrupted) require ended_at set, \
                     non-terminal statuses (Streaming, AwaitingToolResponse) require it absent"
                ));
            }
        };
        Ok(Self {
            id,
            started_at,
            items,
            status,
        })
    }
}

impl From<AssistantTurn> for RawAssistantTurn {
    fn from(turn: AssistantTurn) -> Self {
        let ended_at = turn.status.ended_at();
        let status = turn.status.tag();
        Self {
            id: turn.id,
            started_at: turn.started_at,
            ended_at,
            items: turn.items,
            status,
        }
    }
}

/// An assistant turn's lifecycle state, replacing a `status: TurnStatus`
/// field plus an independently-optional `ended_at: Option<DateTime<Utc>>`
/// field whose agreement ("terminal status iff ended_at set") was kept only
/// by `Session::validate()` (miso-0ff.21). The terminal variants now carry
/// their `ended_at` directly, so the two can no longer drift out of sync —
/// there is no separate field to drift from. The on-disk shape (a `status`
/// tag plus a separate `ended_at` key) is preserved exactly via
/// `RawAssistantTurn` above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssistantTurnStatus {
    Streaming,
    AwaitingToolResponse,
    Finalized { ended_at: DateTime<Utc> },
    Interrupted { ended_at: DateTime<Utc> },
}

impl AssistantTurnStatus {
    /// The wire/public status tag, derived from the variant rather than
    /// stored redundantly alongside it.
    pub(crate) fn tag(&self) -> TurnStatus {
        match self {
            Self::Streaming => TurnStatus::Streaming,
            Self::AwaitingToolResponse => TurnStatus::AwaitingToolResponse,
            Self::Finalized { .. } => TurnStatus::Finalized,
            Self::Interrupted { .. } => TurnStatus::Interrupted,
        }
    }

    pub(crate) fn ended_at(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::Finalized { ended_at } | Self::Interrupted { ended_at } => Some(*ended_at),
            Self::Streaming | Self::AwaitingToolResponse => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawAssistantTurn", into = "RawAssistantTurn")]
pub struct AssistantTurn {
    pub(crate) id: TurnId,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) items: Vec<Item>,
    pub(crate) status: AssistantTurnStatus,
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

/// A tool call's provider-assigned correlation id (`provider_item_id` on
/// disk): the id the model provider assigns a function-call item, paired
/// with its `call_id`. Never empty — enforced where it is parsed
/// (`ToolItemOrigin::parse`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProviderItemId(String);

impl ProviderItemId {
    fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// A tool call's client-assigned correlation id (`call_id` on disk): set by
/// whichever side originated the call — the provider (paired with a
/// `ProviderItemId`) or this crate's own user-context tooling (`read`/
/// `skill` snapshots attached ahead of a user turn). Never empty.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CallId(String);

impl CallId {
    fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a `ToolItem`'s correlation ids came from, replacing two
/// independently-optional `provider_item_id`/`call_id` fields whose valid
/// combinations used to be re-derived, ad hoc, at every read site that
/// needed to tell a provider-correlated call apart from a user-context
/// snapshot or a pre-correlation legacy record. The fourth combination (a
/// `provider_item_id` without a `call_id`) never occurs in practice and is
/// rejected in `parse` below, so it can no longer be constructed by loading
/// old data — this is the type-level replacement for half of the
/// `UnpairedToolCorrelation` check `Session::validate()` used to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolItemOrigin {
    /// Neither id set: a record from before tool calls carried correlation
    /// ids, or a tool cancelled before it was ever admitted.
    Legacy,
    /// Correlated with a provider-issued function call.
    Provider {
        provider_item_id: ProviderItemId,
        call_id: CallId,
    },
    /// A `read`/`skill` snapshot attached to a user turn ahead of the
    /// provider round trip, correlated only by the synthetic `call_id` this
    /// crate assigned it. `Session::validate()` still enforces *where* each
    /// origin may appear (`UserContext` only inside a `UserTurn`, never
    /// inside an `AssistantTurn`) — that is a cross-type placement rule, not
    /// a fact about the `ToolItem` alone, so it stays there.
    UserContext { call_id: CallId },
}

impl ToolItemOrigin {
    /// Parses the raw on-disk `(provider_item_id, call_id)` pair, rejecting
    /// the one combination `ToolItemOrigin` cannot represent (a
    /// `provider_item_id` without a `call_id`) and either id being present
    /// but empty — the same shapes `Session::validate()` used to reject
    /// later, now caught once at the parse boundary.
    fn parse(provider_item_id: Option<String>, call_id: Option<String>) -> Result<Self, String> {
        fn non_empty(label: &str, value: String) -> Result<String, String> {
            if value.is_empty() {
                Err(format!("tool item {label} is present but empty"))
            } else {
                Ok(value)
            }
        }
        match (provider_item_id, call_id) {
            (None, None) => Ok(Self::Legacy),
            (None, Some(call_id)) => Ok(Self::user_context(non_empty("call_id", call_id)?)),
            (Some(provider_item_id), Some(call_id)) => Ok(Self::provider(
                non_empty("provider_item_id", provider_item_id)?,
                non_empty("call_id", call_id)?,
            )),
            (Some(_), None) => {
                Err("tool item carries a provider_item_id without a call_id".to_string())
            }
        }
    }

    fn into_raw(self) -> (Option<String>, Option<String>) {
        match self {
            Self::Legacy => (None, None),
            Self::Provider {
                provider_item_id,
                call_id,
            } => (Some(provider_item_id.0), Some(call_id.0)),
            Self::UserContext { call_id } => (None, Some(call_id.0)),
        }
    }

    pub(crate) fn provider(
        provider_item_id: impl Into<String>,
        call_id: impl Into<String>,
    ) -> Self {
        Self::Provider {
            provider_item_id: ProviderItemId::new(provider_item_id),
            call_id: CallId::new(call_id),
        }
    }

    pub(crate) fn user_context(call_id: impl Into<String>) -> Self {
        Self::UserContext {
            call_id: CallId::new(call_id),
        }
    }

    pub(crate) fn provider_item_id(&self) -> Option<&str> {
        match self {
            Self::Provider {
                provider_item_id, ..
            } => Some(provider_item_id.as_str()),
            Self::Legacy | Self::UserContext { .. } => None,
        }
    }

    pub(crate) fn call_id(&self) -> Option<&str> {
        match self {
            Self::Provider { call_id, .. } | Self::UserContext { call_id } => {
                Some(call_id.as_str())
            }
            Self::Legacy => None,
        }
    }

    pub(crate) fn is_provider(&self) -> bool {
        matches!(self, Self::Provider { .. })
    }

    pub(crate) fn is_user_context(&self) -> bool {
        matches!(self, Self::UserContext { .. })
    }
}

/// Mirrors `ToolItem`'s on-disk shape exactly: separate `provider_item_id`
/// and `call_id` fields, parsed once at the storage boundary into
/// `ToolItemOrigin` via `TryFrom` rather than re-derived at every call site
/// that needs to know which kind of correlation (or none) a tool item
/// carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawToolItem {
    format: ToolRecordFormat,
    canonical_arguments: Option<serde_json::Value>,
    approval: Option<crate::tool::ToolApproval>,
    id: ItemId,
    #[serde(default)]
    provider_item_id: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
    name: String,
    status: ToolItemStatus,
    input: String,
    output: Option<crate::tool::ToolResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_sha256: Option<String>,
}

impl TryFrom<RawToolItem> for ToolItem {
    type Error = String;

    fn try_from(raw: RawToolItem) -> Result<Self, Self::Error> {
        let RawToolItem {
            format,
            canonical_arguments,
            approval,
            id,
            provider_item_id,
            call_id,
            name,
            status,
            input,
            output,
            source_sha256,
        } = raw;
        let origin = ToolItemOrigin::parse(provider_item_id, call_id)?;
        Ok(Self {
            format,
            canonical_arguments,
            approval,
            id,
            origin,
            name,
            status,
            input,
            output,
            source_sha256,
        })
    }
}

impl From<ToolItem> for RawToolItem {
    fn from(item: ToolItem) -> Self {
        let (provider_item_id, call_id) = item.origin.into_raw();
        Self {
            format: item.format,
            canonical_arguments: item.canonical_arguments,
            approval: item.approval,
            id: item.id,
            provider_item_id,
            call_id,
            name: item.name,
            status: item.status,
            input: item.input,
            output: item.output,
            source_sha256: item.source_sha256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawToolItem", into = "RawToolItem")]
pub struct ToolItem {
    pub(crate) format: ToolRecordFormat,
    pub(crate) canonical_arguments: Option<serde_json::Value>,
    pub(crate) approval: Option<crate::tool::ToolApproval>,
    pub(crate) id: ItemId,
    pub(crate) origin: ToolItemOrigin,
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

/// The tool names that receive bespoke projection or prompt handling.
/// Everything else falls back to `Other`, which also covers MCP/plugin
/// tools registered under names this crate never special-cases — the
/// generic rendering and prompt paths already handle those correctly, so
/// `Other` preserves that fallback exactly rather than being a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Write,
    Edit,
    Shell,
    Todo,
    Skill,
    Question,
    Other,
}

impl ToolKind {
    fn from_name(name: &str) -> Self {
        match name {
            "read" => Self::Read,
            "write" => Self::Write,
            "edit" => Self::Edit,
            "shell" => Self::Shell,
            "todo" => Self::Todo,
            "skill" => Self::Skill,
            "question" => Self::Question,
            _ => Self::Other,
        }
    }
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
            || (self.origin.is_provider()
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
        // `ToolResult` is an outcome enum: each variant can only carry the
        // fields that are actually valid for it (miso-0ff.20), so the only
        // thing left to check here is that the terminal status the tool
        // item claims agrees with the variant its result actually is. The
        // old field-combination re-check (output/code/message agreeing with
        // status) is now enforced by the type itself and can't drift.
        match (expected, &self.output) {
            (None, None) => {}
            (Some(expected), Some(result)) if result.status() == expected => {}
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

    /// The tool's kind, parsed once from its name. Replaces `tool.name ==
    /// "…"` comparisons scattered across the UI and prompt projections with
    /// a typed, exhaustively-matchable value.
    pub fn kind(&self) -> ToolKind {
        ToolKind::from_name(&self.name)
    }

    pub fn provider_item_id(&self) -> Option<&str> {
        self.origin.provider_item_id()
    }

    pub fn call_id(&self) -> Option<&str> {
        self.origin.call_id()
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
                .output()
                .map(|output| output.text.as_str())
                .or(result.message())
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

impl ToolItemStatus {
    /// True while the tool item's lifecycle hasn't reached a terminal state:
    /// it can still be approved, start running, or be cancelled. Replaces
    /// the repeated `Pending | AwaitingApproval | Approved | Running` match
    /// that used to appear at every "is this tool item still open" check.
    pub fn is_open(&self) -> bool {
        matches!(
            self,
            ToolItemStatus::Pending
                | ToolItemStatus::AwaitingApproval
                | ToolItemStatus::Approved
                | ToolItemStatus::Running
        )
    }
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
        self.status.tag()
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn ended_at(&self) -> Option<DateTime<Utc>> {
        self.status.ended_at()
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
            delegation: SessionKind::Root,
            id: Uuid::new_v4(),
            turns: Vec::new(),
            todos: Vec::new(),
            settings: CallSettings::default(),
            accumulation: Accumulation::Closed,
            pending_restorations: Vec::new(),
        }
    }
}

impl Session {
    /// The exhaustive form: `SessionKind::Root` vs `SessionKind::Delegated`.
    /// Prefer this over `delegation()`/`delegation_mut()` wherever the code
    /// needs to branch on root-vs-child, so an unhandled state is a compile
    /// error instead of a runtime `.expect()`/`.unwrap()`.
    pub(crate) fn kind(&self) -> &SessionKind {
        &self.delegation
    }

    /// Mutable counterpart to `kind()`, for the rare call site that needs to
    /// update fields on a confirmed-delegated session's metadata in place.
    pub(crate) fn kind_mut(&mut self) -> &mut SessionKind {
        &mut self.delegation
    }

    /// Constructs a delegated child session in one step, so callers never
    /// need to reach into `delegation` directly to go from root to child.
    pub(crate) fn set_delegation(&mut self, metadata: Box<DelegationMetadata>) {
        self.delegation = SessionKind::Delegated(metadata);
    }

    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        match &self.delegation {
            SessionKind::Root => None,
            SessionKind::Delegated(metadata) => Some(metadata),
        }
    }

    pub fn delegation_mut(&mut self) -> Option<&mut DelegationMetadata> {
        match &mut self.delegation {
            SessionKind::Root => None,
            SessionKind::Delegated(metadata) => Some(metadata),
        }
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
        self.accumulation.turn_id()
    }

    /// Reopens accumulation on an existing turn (e.g. a `Pending` turn found
    /// again after session restore, where the runtime-only pointer was
    /// reset). Session-internal turn creation opens accumulation itself; use
    /// this only to reopen a turn that already exists.
    pub(crate) fn reopen_accumulation(&mut self, turn_id: TurnId) {
        self.accumulation = Accumulation::Open(turn_id);
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status == UserTurnStatus::Pending)
                .map(|user| user.id)
        })
    }

    pub fn has_pending_user_turn(&self) -> bool {
        self.pending_user_turn_id().is_some()
    }

    pub fn has_ready_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status == UserTurnStatus::Ready)
        })
    }

    pub fn has_actionable_user_turn(&self) -> bool {
        self.has_pending_user_turn() || self.has_ready_user_turn()
    }

    pub fn submitting_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status == UserTurnStatus::Submitting)
                .map(|user| user.id)
        })
    }

    pub fn has_submitting_user_turn(&self) -> bool {
        self.submitting_user_turn_id().is_some()
    }

    pub fn submitting_user_turn_ids(&self) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter_map(|turn| {
                turn.as_user()
                    .filter(|user| user.status == UserTurnStatus::Submitting)
                    .map(|user| user.id)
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
                assistant
                    .items
                    .iter()
                    .any(|item| matches!(item, Item::Tool(tool) if tool.status.is_open()))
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
        self.accumulation = Accumulation::Open(id);
        id
    }

    pub fn append_to_user_turn(
        &mut self,
        turn_id: TurnId,
        message: UserMessage,
    ) -> Result<(), UserTurnUpdateError> {
        if !self.accumulation.is_open_for(turn_id) {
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
            .filter_map(|tool| tool.call_id())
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
        let Some(user) = self.turns[index].as_user() else {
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
        self.accumulation.close_if(turn_id);
        self.pending_restorations.push(RestoredUserTurn {
            turn_id,
            items: user.items.iter().map(|item| item.text.clone()).collect(),
        });
        Ok(user.items)
    }

    pub fn select_ready_user_turns(&mut self) -> Vec<TurnId> {
        if self.has_submitting_user_turn() {
            return Vec::new();
        }
        let selected: Vec<_> = self
            .turns
            .iter()
            .filter_map(|turn| {
                turn.as_user()
                    .filter(|user| user.status == UserTurnStatus::Ready)
                    .map(|user| user.id)
            })
            .collect();
        for turn in &mut self.turns {
            if let Some(user) = turn.as_user_mut()
                && selected.contains(&user.id)
            {
                user.status = UserTurnStatus::Submitting;
            }
        }
        self.accumulation.close_if_any(&selected);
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
            if let Some(user) = turn.as_user_mut()
                && user.status == UserTurnStatus::Submitting
            {
                user.status = UserTurnStatus::Ready;
            }
        }
        self.accumulation.close();
    }

    pub(crate) fn recover_materializing_user_turns(&mut self) -> Vec<RestoredUserTurn> {
        let mut restored = Vec::new();
        self.turns.retain(|turn| {
            let Some(user) = turn.as_user() else {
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
            self.accumulation.close();
        }
        self.pending_restorations.extend(restored.iter().cloned());
        restored
    }

    pub fn start_assistant_turn(&mut self) {
        self.turns.push(Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            items: Vec::new(),
            status: AssistantTurnStatus::Streaming,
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
            origin: ToolItemOrigin::Legacy,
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
            matches!(item, Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id.as_str()) || tool.call_id() == Some(call_id.as_str()))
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
            origin: ToolItemOrigin::provider(provider_item_id, call_id),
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
        if !tool.status.is_open() {
            return Err(ToolItemUpdateError::TerminalToolItem);
        }
        let allowed = match result.status() {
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
        settled.status = match result.status() {
            ToolStatus::Completed => ToolItemStatus::Completed,
            ToolStatus::Failed => ToolItemStatus::Failed,
            ToolStatus::Denied => ToolItemStatus::Denied,
            ToolStatus::Cancelled => ToolItemStatus::Cancelled,
            ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        };
        settled.source_sha256 = result
            .output()
            .and_then(|output| output.source_sha256.clone());
        settled.output = Some(result);
        settled
            .validate_result()
            .map_err(|_| ToolItemUpdateError::InvalidToolStatus)?;
        *tool = settled;
        Ok(())
    }

    pub fn provider_tool_item(&self, tool_item_id: ItemId) -> Option<&ToolItem> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Tool(tool) if tool.id == tool_item_id && tool.origin.is_provider() => {
                        Some(tool)
                    }
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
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
                Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id) => Some(tool),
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
                Item::Tool(tool) if tool.id == tool_item_id && tool.origin.is_provider() => {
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
                Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id) => Some(tool),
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
        assistant.status = AssistantTurnStatus::AwaitingToolResponse;
        true
    }

    pub fn resume_assistant_continuation(&mut self) -> bool {
        let Some(assistant) = self.awaiting_assistant_turn_mut() else {
            return false;
        };
        assistant.status = AssistantTurnStatus::Streaming;
        true
    }

    pub fn cancel_running_tool_items(&mut self) -> bool {
        let Some(assistant) = self.open_assistant_turn_mut() else {
            return false;
        };

        let mut cancelled_any = false;
        for item in &mut assistant.items {
            if let Item::Tool(tool) = item
                && tool.status.is_open()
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
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status),
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn tool_item_output(&self, tool_item_id: ItemId) -> Option<&str> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Tool(tool) if tool.id == tool_item_id => tool.output(),
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn finalize_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        assistant.status = AssistantTurnStatus::Finalized {
            ended_at: Utc::now(),
        };
        Ok(())
    }

    pub fn interrupt_assistant_turn(&mut self) {
        if let Some(assistant) = self.open_assistant_turn_mut() {
            assistant.status = AssistantTurnStatus::Interrupted {
                ended_at: Utc::now(),
            };
        }
    }

    pub fn recover_open_tool_response_turns(&mut self) -> bool {
        let mut recovered_any = false;
        for turn in &mut self.turns {
            let Some(assistant) = turn.as_assistant_mut() else {
                continue;
            };
            if !matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            ) {
                continue;
            }

            for item in &mut assistant.items {
                if let Item::Tool(tool) = item
                    && tool.status.is_open()
                {
                    tool.cancel();
                }
            }
            assistant.status = AssistantTurnStatus::Interrupted {
                ended_at: Utc::now(),
            };
            recovered_any = true;
        }
        recovered_any
    }

    pub fn recover_awaiting_tool_response_turns(&mut self) -> bool {
        self.recover_open_tool_response_turns()
    }

    pub fn is_in_flight(&self) -> bool {
        self.turns.iter().rev().any(|turn| {
            turn.as_assistant()
                .is_some_and(|assistant| assistant.status == AssistantTurnStatus::Streaming)
        })
    }

    pub fn last_turn_interrupted(&self) -> bool {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| {
                turn.as_assistant().map(|assistant| {
                    matches!(assistant.status, AssistantTurnStatus::Interrupted { .. })
                })
            })
            .unwrap_or(false)
    }

    /// The single search the five near-identical "find the last/current
    /// assistant turn" helpers below share: scan from the newest turn for
    /// the last one that is an assistant turn matching `predicate`.
    fn last_assistant_turn(
        &self,
        predicate: impl Fn(&AssistantTurn) -> bool,
    ) -> Option<&AssistantTurn> {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| turn.as_assistant().filter(|assistant| predicate(assistant)))
    }

    fn last_assistant_turn_mut(
        &mut self,
        predicate: impl Fn(&AssistantTurn) -> bool,
    ) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| {
            turn.as_assistant_mut()
                .filter(|assistant| predicate(assistant))
        })
    }

    fn streaming_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| assistant.status == AssistantTurnStatus::Streaming)
    }

    fn awaiting_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| {
            assistant.status == AssistantTurnStatus::AwaitingToolResponse
        })
    }

    fn awaiting_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(|assistant| {
            assistant.status == AssistantTurnStatus::AwaitingToolResponse
        })
    }

    fn open_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| {
            matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            )
        })
    }

    fn open_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(|assistant| {
            matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            )
        })
    }

    fn user_turn_index(&self, turn_id: TurnId) -> Result<usize, UserTurnUpdateError> {
        self.turns
            .iter()
            .position(|turn| turn.as_user().is_some_and(|user| user.id == turn_id))
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn user_turn_mut(&mut self, turn_id: TurnId) -> Result<&mut UserTurn, UserTurnUpdateError> {
        self.turns
            .iter_mut()
            .find_map(|turn| turn.as_user_mut().filter(|user| user.id == turn_id))
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.turns.iter().any(|turn| match turn {
            Turn::User(user) => user
                .tool_items
                .iter()
                .any(|tool| tool.call_id() == Some(call_id)),
            Turn::Assistant(assistant) => assistant
                .items
                .iter()
                .any(|item| matches!(item, Item::Tool(tool) if tool.call_id() == Some(call_id))),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        })
    }

    /// `turn_ids` must be exactly the caller's snapshot of
    /// `submitting_user_turn_ids()` at the moment `select_ready_user_turns`
    /// handed it out; that status is recomputed here from `self.turns`
    /// rather than cached, so a batch requested against stale state is
    /// rejected instead of silently transitioning the wrong turns.
    fn transition_submitting_batch(
        &mut self,
        turn_ids: &[TurnId],
        to: UserTurnStatus,
    ) -> Result<(), UserTurnUpdateError> {
        if self.submitting_user_turn_ids() != turn_ids
            || turn_ids.is_empty()
            || turn_ids.iter().any(|&id| {
                !self.turns.iter().any(|turn| {
                    turn.as_user().is_some_and(|user| {
                        user.id == id && user.status == UserTurnStatus::Submitting
                    })
                })
            })
        {
            return Err(UserTurnUpdateError::InvalidUserTurnBatch);
        }
        for turn in &mut self.turns {
            if let Some(user) = turn.as_user_mut()
                && turn_ids.contains(&user.id)
            {
                user.status = to;
            }
        }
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
                        // `tool.origin` (miso-0ff.22) already guarantees a
                        // `UserContext` item's `call_id` is set and
                        // non-empty; a user turn's tool items must all be
                        // `UserContext`-origin, which is a cross-type
                        // placement rule (which turn kind an origin may
                        // appear in), not a fact `ToolItem` alone can
                        // enforce, so it stays here.
                        if !matches!(tool.name.as_str(), "read" | "skill")
                            || tool.status != ToolItemStatus::Completed
                            || tool.output.is_none()
                            || !tool.origin.is_user_context()
                        {
                            return Err(SessionValidationError::InvalidUserToolItem);
                        }
                        if let Some(call_id) = tool.call_id() {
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
                        AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
                    ) {
                        active_assistant_turns += 1;
                    }
                    // The old "status is terminal iff ended_at is set" check
                    // lived here; `AssistantTurnStatus` (miso-0ff.21) now
                    // guarantees it structurally, via `RawAssistantTurn`'s
                    // `TryFrom` at the parse boundary.
                    if let Some(ended_at) = assistant.ended_at()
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
                        // `tool.origin` (miso-0ff.22) can no longer represent
                        // a `provider_item_id` without a `call_id`, or either
                        // id present but empty — both are rejected at the
                        // parse boundary now. A `UserContext`-origin item
                        // (call_id only) is still a real `ToolItemOrigin`,
                        // just not a legal one inside an `AssistantTurn`;
                        // that placement rule is cross-type, so it stays
                        // here rather than folding into the origin type.
                        if tool.origin.is_user_context() {
                            return Err(SessionValidationError::UnpairedToolCorrelation);
                        }
                        if let ToolItemOrigin::Provider {
                            provider_item_id,
                            call_id,
                        } = &tool.origin
                            && (!provider_item_ids.insert(provider_item_id)
                                || !call_ids.insert(call_id)
                                || !tool_call_ids.insert(call_id.as_str()))
                        {
                            return Err(SessionValidationError::DuplicateToolCorrelation);
                        }
                        if tool.status.is_open()
                            && matches!(
                                assistant.status,
                                AssistantTurnStatus::Finalized { .. }
                                    | AssistantTurnStatus::Interrupted { .. }
                            )
                        {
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
        && tool.origin.is_user_context()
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
mod tests;

#[cfg(test)]
mod common_tool_tests;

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
impl TurnStatus {
    /// Builds the lifecycle state this status represents, pairing a
    /// terminal status with the `ended_at` it now carries. Test helpers
    /// across the crate used to compute "does this status carry an
    /// ended_at" by hand (`matches!(status, Finalized | Interrupted)
    /// .then_some(...)`) when constructing fixture turns; this is the one
    /// place that pairing logic lives now.
    pub(crate) fn at(self, ended_at: DateTime<Utc>) -> AssistantTurnStatus {
        match self {
            TurnStatus::Streaming => AssistantTurnStatus::Streaming,
            TurnStatus::AwaitingToolResponse => AssistantTurnStatus::AwaitingToolResponse,
            TurnStatus::Finalized => AssistantTurnStatus::Finalized { ended_at },
            TurnStatus::Interrupted => AssistantTurnStatus::Interrupted { ended_at },
        }
    }
}

#[cfg(test)]
mod delegation_tests;
