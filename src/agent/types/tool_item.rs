use serde::{Deserialize, Serialize};

use super::tool_lifecycle::ToolLifecycle;
use super::{ApprovalNote, ItemId};

mod review;

pub use review::{GateReview, ReviewReason, ReviewReasonError};

/// A tool call's provider-assigned correlation id (`provider_item_id` on
/// disk): the id the model provider assigns a function-call item, paired
/// with its `call_id`. Never empty: an empty id is rejected at parse.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct ProviderItemId(String);

impl ProviderItemId {
    fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProviderItemId {
    type Error = String;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.is_empty() {
            Err("tool item provider_item_id is present but empty".to_string())
        } else {
            Ok(Self(id))
        }
    }
}

/// A tool call's client-assigned correlation id (`call_id` on disk): set by
/// whichever side originated the call — the provider (paired with a
/// `ProviderItemId`) or this crate's own user-context tooling (`read`/
/// `skill` snapshots attached ahead of a user turn). Never empty: an empty id
/// is rejected at parse.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct CallId(String);

impl CallId {
    fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CallId {
    type Error = String;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.is_empty() {
            Err("tool item call_id is present but empty".to_string())
        } else {
            Ok(Self(id))
        }
    }
}

/// Where a `ToolItem`'s correlation ids came from. The two real origins carry
/// exactly the ids they have, so a `provider_item_id` without a `call_id`
/// cannot be constructed. Serialized internally tagged by `kind`; unknown keys
/// are rejected at parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToolItemOrigin {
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

    pub(super) fn provider_item_id(&self) -> Option<&str> {
        match self {
            Self::Provider {
                provider_item_id, ..
            } => Some(provider_item_id.as_str()),
            Self::UserContext { .. } => None,
        }
    }

    pub(super) fn call_id(&self) -> &str {
        match self {
            Self::Provider { call_id, .. } | Self::UserContext { call_id } => call_id.as_str(),
        }
    }

    pub(crate) fn is_provider(&self) -> bool {
        matches!(self, Self::Provider { .. })
    }

    pub(super) fn is_user_context(&self) -> bool {
        matches!(self, Self::UserContext { .. })
    }
}

/// The approval gate a tool call was prepared with: the canonical arguments
/// the scheduler resolved plus the approval prompt shown to the user. The two
/// always travel together: an approval prompt without canonical arguments is
/// not a state the type can represent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToolGate {
    arguments: serde_json::Value,
    /// Boxed so the approval does not widen every `Item::Tool`.
    approval: Box<crate::miso_core::tool::ApprovalRequest>,
}

impl ToolGate {
    pub(super) fn new(
        arguments: serde_json::Value,
        approval: crate::miso_core::tool::ApprovalRequest,
    ) -> Self {
        Self {
            arguments,
            approval: Box::new(approval),
        }
    }
}

/// What the scheduler has resolved about an ungated tool call: nothing yet, or its canonical
/// arguments. A call gated on approval carries a `ToolGate` instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToolPreparation {
    /// Not yet prepared: no canonical arguments.
    Unprepared,
    /// Canonical arguments resolved; the call needs no approval.
    Prepared(serde_json::Value),
}

impl ToolPreparation {
    fn arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unprepared => None,
            Self::Prepared(arguments) => Some(arguments),
        }
    }
}

/// Who approved a gated call: a permission rule, the decision model, or the user (with an
/// optional note the model sees in the call's result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Approver {
    Auto,
    Model,
    Manual { note: Option<ApprovalNote> },
}

/// A gated call that has been approved. The gate and the approver travel together from
/// `Approved` through `Running` to `Settled`, so the note survives until the result is built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Approval {
    gate: Box<ToolGate>,
    by: Approver,
}

impl Approval {
    fn new(gate: ToolGate, by: Approver) -> Self {
        Self {
            gate: Box::new(gate),
            by,
        }
    }
}

/// What a running call was cleared by: nothing (it needed no approval, so it carries just its
/// canonical arguments) or an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Admitted {
    Ungated(serde_json::Value),
    Approved(Approval),
}

impl Admitted {
    fn arguments(&self) -> &serde_json::Value {
        match self {
            Self::Ungated(arguments) => arguments,
            Self::Approved(approval) => &approval.gate.arguments,
        }
    }

    fn approval(&self) -> Option<&crate::miso_core::tool::ApprovalRequest> {
        match self {
            Self::Ungated(_) => None,
            Self::Approved(approval) => Some(&approval.gate.approval),
        }
    }
}

/// How a settled call related to approval. `Denied` is only built from `AwaitingApproval` and
/// only paired with a `Denied` result; `Unanswered` is a call cancelled (or failed) while it
/// still waited, so it only pairs with a `Cancelled` or `Failed` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Clearance {
    Ungated(ToolPreparation),
    Approved(Approval),
    Denied(ToolGate),
    Unanswered(ToolGate),
}

impl Clearance {
    fn arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Ungated(preparation) => preparation.arguments(),
            Self::Approved(approval) => Some(&approval.gate.arguments),
            Self::Denied(gate) | Self::Unanswered(gate) => Some(&gate.arguments),
        }
    }

    fn approval(&self) -> Option<&crate::miso_core::tool::ApprovalRequest> {
        match self {
            Self::Ungated(_) => None,
            Self::Approved(approval) => Some(&approval.gate.approval),
            Self::Denied(gate) | Self::Unanswered(gate) => Some(&gate.approval),
        }
    }
}

impl From<Admitted> for Clearance {
    fn from(admitted: Admitted) -> Self {
        match admitted {
            Admitted::Ungated(arguments) => Self::Ungated(ToolPreparation::Prepared(arguments)),
            Admitted::Approved(approval) => Self::Approved(approval),
        }
    }
}

/// A settled tool call: its terminal result plus the clearance it settled with. A `Denied`
/// result is only constructible with a `Denied` clearance (a call can only be denied at its
/// approval prompt): `Settlement::new` refuses any other pairing for transitions, and
/// `Session::validate()` refuses it for parsed input, since derived deserialization cannot
/// express the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Settlement {
    result: crate::miso_core::tool::ToolResult,
    clearance: Clearance,
}

impl Settlement {
    fn new(
        result: crate::miso_core::tool::ToolResult,
        clearance: Clearance,
    ) -> Result<Self, String> {
        if !Self::agree(&result, &clearance) {
            return Err(
                "a denied tool item requires a denial at its approval prompt, and a call \
                 that never left its approval prompt can only be cancelled or failed"
                    .into(),
            );
        }
        Ok(Self { result, clearance })
    }

    fn agree(result: &crate::miso_core::tool::ToolResult, clearance: &Clearance) -> bool {
        use crate::miso_core::tool::ToolStatus;
        let denied = result.status() == ToolStatus::Denied;
        if denied != matches!(clearance, Clearance::Denied(_)) {
            return false;
        }
        // A call that never left its prompt never ran, so it cannot have completed or been
        // interrupted mid-run.
        !matches!(clearance, Clearance::Unanswered(_))
            || matches!(result.status(), ToolStatus::Cancelled | ToolStatus::Failed)
    }
}

/// A tool item's lifecycle state, replacing a `status: ToolItemStatus` field
/// plus independently-optional `output`, `approval` and `canonical_arguments`
/// fields whose agreement was re-checked on every load (miso-0ff.27, the same
/// shape `AssistantTurnStatus`/`ended_at` removed for assistant turns in
/// 69c510b). Each variant now carries exactly the facts its state can have:
/// awaiting-approval and approved calls carry their `ToolGate`, a settled call
/// carries its `ToolResult` and preparation, and the terminal result cannot
/// drift from the status because there is no separate field to drift from.
///
/// A single `Settled` variant (not one per terminal status) is correct here:
/// `ToolResult` (miso-0ff.20) already has one variant per terminal status with
/// `status()` computed from it. Serialized externally tagged by variant.
///
/// Two rules stay outside the type because derived deserialization cannot
/// express them: a provider-origin call may only be `Running`/`Completed`/
/// `Interrupted` with canonical arguments (it depends on the item's origin,
/// which lives in a sibling field), and a `Denied` result needs a `Denied`
/// clearance. `Session::validate()` enforces both on parsed input; the
/// transitions (`started`, `settled`, `Session::complete_tool_item`) refuse
/// them at runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToolItemLifecycle {
    Pending(ToolPreparation),
    AwaitingApproval {
        #[serde(flatten)]
        gate: ToolGate,
        #[serde(default, skip_serializing_if = "GateReview::is_manual")]
        review: GateReview,
    },
    Approved(Approval),
    Running(Admitted),
    Settled(Settlement),
}

impl ToolItemLifecycle {
    /// A fresh, unprepared call.
    pub(super) fn pending() -> Self {
        Self::Pending(ToolPreparation::Unprepared)
    }

    /// True for a call that has not been prepared by the scheduler yet.
    pub(super) fn is_unprepared(&self) -> bool {
        matches!(self, Self::Pending(ToolPreparation::Unprepared))
    }

    /// A `Running` call with empty canonical arguments, for fixtures that need a running provider
    /// item without driving the scheduler.
    #[cfg(test)]
    pub(super) fn running_without_gate() -> Self {
        Self::Running(Admitted::Ungated(serde_json::json!({})))
    }

    /// A completed call that was never gated, as the user-context snapshots
    /// (`read`/`skill`) attached ahead of a provider round trip are.
    pub(crate) fn completed_snapshot(output: crate::miso_core::tool::ToolOutput) -> Self {
        Self::Settled(Settlement {
            result: crate::miso_core::tool::ToolResult::Completed { output },
            clearance: Clearance::Ungated(ToolPreparation::Unprepared),
        })
    }

    /// The wire/public status tag, derived from the variant rather than
    /// stored redundantly alongside it.
    pub(super) fn status(&self) -> ToolItemStatus {
        match self {
            Self::Pending(_) => ToolItemStatus::Pending,
            Self::AwaitingApproval { .. } => ToolItemStatus::AwaitingApproval,
            Self::Approved(_) => ToolItemStatus::Approved,
            Self::Running(_) => ToolItemStatus::Running,
            Self::Settled(settlement) => Self::settled_status(&settlement.result),
        }
    }

    pub(super) fn settled_status(result: &crate::miso_core::tool::ToolResult) -> ToolItemStatus {
        match result.status() {
            crate::miso_core::tool::ToolStatus::Completed => ToolItemStatus::Completed,
            crate::miso_core::tool::ToolStatus::Failed => ToolItemStatus::Failed,
            crate::miso_core::tool::ToolStatus::Denied => ToolItemStatus::Denied,
            crate::miso_core::tool::ToolStatus::Cancelled => ToolItemStatus::Cancelled,
            crate::miso_core::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        }
    }

    /// The settled result, when this lifecycle has reached a terminal state.
    pub(super) fn result(&self) -> Option<&crate::miso_core::tool::ToolResult> {
        match self {
            Self::Settled(settlement) => Some(&settlement.result),
            Self::Pending(_)
            | Self::AwaitingApproval { .. }
            | Self::Approved(_)
            | Self::Running(_) => None,
        }
    }

    /// The canonical arguments the call was prepared with, if any.
    pub(super) fn canonical_arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::AwaitingApproval { gate, .. } => Some(&gate.arguments),
            Self::Approved(approval) => Some(&approval.gate.arguments),
            Self::Pending(preparation) => preparation.arguments(),
            Self::Running(admitted) => Some(admitted.arguments()),
            Self::Settled(settlement) => settlement.clearance.arguments(),
        }
    }

    /// The approval prompt the call was gated on, if any.
    pub(super) fn approval(&self) -> Option<&crate::miso_core::tool::ApprovalRequest> {
        match self {
            Self::AwaitingApproval { gate, .. } => Some(&gate.approval),
            Self::Approved(approval) => Some(&approval.gate.approval),
            Self::Pending(_) => None,
            Self::Running(admitted) => admitted.approval(),
            Self::Settled(settlement) => settlement.clearance.approval(),
        }
    }

    /// A result that its clearance cannot have produced (`Denied` without a `Denied` clearance
    /// or the reverse, or a call that never left its prompt but completed): not constructible
    /// through `settled`, but derived deserialization can produce it.
    pub(super) fn result_disagrees_with_clearance(&self) -> bool {
        matches!(self, Self::Settled(s) if !Settlement::agree(&s.result, &s.clearance))
    }

    /// The approver that cleared this call, if it was approved.
    pub(super) fn approver(&self) -> Option<&Approver> {
        match self {
            Self::Approved(approval) | Self::Running(Admitted::Approved(approval)) => {
                Some(&approval.by)
            }
            Self::Settled(Settlement {
                clearance: Clearance::Approved(approval),
                ..
            }) => Some(&approval.by),
            _ => None,
        }
    }

    /// The note the user attached when approving the call, if any.
    pub(super) fn approval_note(&self) -> Option<&ApprovalNote> {
        match self.approver() {
            Some(Approver::Manual { note }) => note.as_ref(),
            _ => None,
        }
    }

    /// True while the lifecycle hasn't reached a terminal state: it can
    /// still be approved, start running, or be cancelled. Mirrors
    /// `ToolItemStatus::is_open`.
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::Settled(_))
    }

    /// The clearance a call settles with from its current state, cloned.
    fn clearance(&self) -> Clearance {
        match self {
            Self::AwaitingApproval { gate, .. } => Clearance::Unanswered(gate.clone()),
            Self::Approved(approval) => Clearance::Approved(approval.clone()),
            Self::Pending(preparation) => Clearance::Ungated(preparation.clone()),
            Self::Running(admitted) => admitted.clone().into(),
            Self::Settled(settlement) => settlement.clearance.clone(),
        }
    }

    /// Settles this lifecycle with `result`. A `Denied` result is accepted only from
    /// `AwaitingApproval`, where it keeps the gate; every other state refuses it.
    pub(crate) fn settled(
        &self,
        result: crate::miso_core::tool::ToolResult,
    ) -> Result<Self, String> {
        let clearance = match (self, result.status()) {
            (Self::AwaitingApproval { gate, .. }, crate::miso_core::tool::ToolStatus::Denied) => {
                Clearance::Denied(gate.clone())
            }
            _ => self.clearance(),
        };
        Settlement::new(result, clearance).map(Self::Settled)
    }

    /// Applies the scheduler's gate request to an unprepared call: it becomes
    /// `AwaitingApproval` when the request carries an approval, otherwise it
    /// stays `Pending` with canonical arguments. Only an unprepared call can
    /// be prepared.
    pub(super) fn prepared(
        &self,
        request: crate::miso_core::tool::GateRequest,
    ) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::Pending(ToolPreparation::Unprepared) => Ok(match request.approval {
                Some(approval) => Self::AwaitingApproval {
                    gate: ToolGate::new(request.arguments, approval),
                    review: GateReview::Manual,
                },
                None => Self::Pending(ToolPreparation::Prepared(request.arguments)),
            }),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Only a call waiting for a decision can be approved; the loop filters to those, so a
    /// decision for any other call never reaches here.
    pub(super) fn approved(&self, by: Approver) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval { gate, .. } => {
                Ok(Self::Approved(Approval::new(gate.clone(), by)))
            }
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Moves a prepared ungated call or an approved call to `Running`. A
    /// provider call must have canonical arguments before it runs, so an
    /// unprepared call cannot start.
    pub(super) fn started(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::Pending(ToolPreparation::Prepared(arguments)) => {
                Ok(Self::Running(Admitted::Ungated(arguments.clone())))
            }
            Self::Approved(approval) => Ok(Self::Running(Admitted::Approved(approval.clone()))),
            Self::Pending(_) | Self::AwaitingApproval { .. } => {
                Err(ToolItemUpdateError::InvalidToolStatus)
            }
            Self::Running(_) => Err(ToolItemUpdateError::RunningToolItem),
            Self::Settled(_) => Err(ToolItemUpdateError::TerminalToolItem),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolItem {
    pub(crate) id: ItemId,
    pub(crate) origin: ToolItemOrigin,
    pub(crate) name: String,
    pub(crate) lifecycle: ToolLifecycle,
    pub(crate) input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_sha256: Option<String>,
    /// The `question` request parsed from `input`, filled on first use. Never stored; reset
    /// whenever `input` changes.
    #[serde(skip)]
    question: QuestionCache,
}

/// A parse result cached beside the input it came from. Equality ignores it: it is derived
/// from `input`, which is compared.
#[derive(Debug, Clone, Default)]
struct QuestionCache(std::sync::OnceLock<Option<crate::agent::question::ValidatedQuestionRequest>>);

impl PartialEq for QuestionCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for QuestionCache {}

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
    /// The rules between a tool item's own fields that derived
    /// deserialization cannot express: a provider-origin call that is
    /// `Running`/`Completed`/`Interrupted` needs canonical arguments, and a
    /// `Denied` result needs a `Denied` clearance.
    pub(super) fn lifecycle_agrees_with_origin(&self) -> bool {
        // A question lifecycle belongs to the provider's `question` call alone.
        if self.lifecycle.is_question()
            && (self.kind() != ToolKind::Question || !self.origin.is_provider())
        {
            return false;
        }
        let needs_arguments = !self.lifecycle.is_question()
            && self.origin.is_provider()
            && matches!(
                self.status(),
                ToolItemStatus::Running | ToolItemStatus::Completed | ToolItemStatus::Interrupted
            )
            && self.canonical_arguments().is_none();
        !needs_arguments && self.lifecycle.result_agrees()
    }

    /// The request of a `question` call, parsed from its input and validated against the
    /// current limits.
    pub(crate) fn question_request(
        &self,
    ) -> Option<crate::agent::question::ValidatedQuestionRequest> {
        self.question
            .0
            .get_or_init(|| crate::agent::question::parse_request(&self.input).ok())
            .clone()
    }

    pub(crate) fn new(
        id: ItemId,
        origin: ToolItemOrigin,
        name: String,
        lifecycle: ToolLifecycle,
        input: String,
        source_sha256: Option<String>,
    ) -> Self {
        Self {
            id,
            origin,
            name,
            lifecycle,
            input,
            source_sha256,
            question: QuestionCache::default(),
        }
    }

    /// Replaces the call's input, dropping anything parsed from the old one.
    pub(super) fn set_input(&mut self, input: String) {
        self.input = input;
        self.question = QuestionCache::default();
    }

    pub(super) fn cancel(&mut self) {
        let result = crate::miso_core::tool::ToolResult::from_execution(
            Err(crate::miso_core::tool::ToolError::cancelled()),
            self.lifecycle.status() == ToolItemStatus::Running,
        );
        // A cancelled/interrupted result is never `Denied`, so settling can't
        // fail; if it somehow did, leave the lifecycle untouched.
        if let Ok(settled) = self.lifecycle.settled(result) {
            self.lifecycle = settled;
        }
    }

    /// The result as the model sees it. A call the user approved with a note carries
    /// `User note: <note>` after its output.
    pub fn model_output(&self) -> Option<String> {
        let result = self.result()?;
        let content = (self.kind() == ToolKind::Shell)
            .then(|| crate::miso_core::shell::ShellResult::parse(result))
            .flatten()
            .map_or_else(|| result.model_content(), |shell| shell.model_text());
        Some(match self.lifecycle.approval_note() {
            Some(note) => format!("{content}\n\nUser note: {}", note.as_str()),
            None => content,
        })
    }

    pub fn result(&self) -> Option<&crate::miso_core::tool::ToolResult> {
        self.lifecycle.result()
    }

    pub fn approval(&self) -> Option<&crate::miso_core::tool::ApprovalRequest> {
        self.lifecycle.approval()
    }

    pub(crate) fn approver(&self) -> Option<&Approver> {
        self.lifecycle.approver()
    }

    pub fn review(&self) -> Option<&GateReview> {
        self.lifecycle.review()
    }

    pub fn is_reviewing(&self) -> bool {
        matches!(self.review(), Some(GateReview::Reviewing))
    }

    /// The canonical arguments the scheduler resolved for this call, once
    /// prepared.
    pub fn canonical_arguments(&self) -> Option<&serde_json::Value> {
        self.lifecycle.canonical_arguments()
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

    pub fn call_id(&self) -> &str {
        self.origin.call_id()
    }

    pub fn status(&self) -> ToolItemStatus {
        self.lifecycle.status()
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn output(&self) -> Option<&str> {
        self.result().and_then(|result| {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolItemUpdateError {
    NoActiveAssistantTurn,
    UnknownToolItem,
    RunningToolItem,
    TerminalToolItem,
    InvalidToolStatus,
}

#[cfg(test)]
mod fixtures;

#[cfg(test)]
mod tests;
