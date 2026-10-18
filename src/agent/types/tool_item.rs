use serde::{Deserialize, Serialize};

use super::tool_lifecycle::ToolLifecycle;
use super::{ApprovalNote, ItemId};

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
    approval: crate::tool::ApprovalRequest,
}

impl ToolGate {
    pub(super) fn new(
        arguments: serde_json::Value,
        approval: crate::tool::ApprovalRequest,
    ) -> Self {
        Self {
            arguments,
            approval,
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

/// Who approved a gated call: a permission rule, or the user (with an optional note the model
/// sees in the call's result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Approver {
    Auto,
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

    fn note(&self) -> Option<&ApprovalNote> {
        match &self.by {
            Approver::Manual { note } => note.as_ref(),
            Approver::Auto => None,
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

    fn approval(&self) -> Option<&crate::tool::ApprovalRequest> {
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

    fn approval(&self) -> Option<&crate::tool::ApprovalRequest> {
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
    result: crate::tool::ToolResult,
    clearance: Clearance,
}

impl Settlement {
    fn new(result: crate::tool::ToolResult, clearance: Clearance) -> Result<Self, String> {
        if !Self::agree(&result, &clearance) {
            return Err(
                "a denied tool item requires a denial at its approval prompt, and a call \
                 that never left its approval prompt can only be cancelled or failed"
                    .into(),
            );
        }
        Ok(Self { result, clearance })
    }

    fn agree(result: &crate::tool::ToolResult, clearance: &Clearance) -> bool {
        use crate::tool::ToolStatus;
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
    AwaitingApproval(ToolGate),
    Approved(Approval),
    Running(Admitted),
    Settled(Settlement),
}

impl ToolItemLifecycle {
    /// A fresh, unprepared call.
    pub(super) fn pending() -> Self {
        Self::Pending(ToolPreparation::Unprepared)
    }

    /// A `Running` call with empty canonical arguments, for tests that need
    /// a running provider item without driving the scheduler.
    pub(super) fn running_without_gate() -> Self {
        Self::Running(Admitted::Ungated(serde_json::json!({})))
    }

    /// True for a call that has not been prepared by the scheduler yet.
    pub(super) fn is_unprepared(&self) -> bool {
        matches!(self, Self::Pending(ToolPreparation::Unprepared))
    }

    /// A completed call that was never gated, as the user-context snapshots
    /// (`read`/`skill`) attached ahead of a provider round trip are.
    pub(crate) fn completed_snapshot(output: crate::tool::ToolOutput) -> Self {
        Self::Settled(Settlement {
            result: crate::tool::ToolResult::Completed { output },
            clearance: Clearance::Ungated(ToolPreparation::Unprepared),
        })
    }

    /// The wire/public status tag, derived from the variant rather than
    /// stored redundantly alongside it.
    pub(super) fn status(&self) -> ToolItemStatus {
        match self {
            Self::Pending(_) => ToolItemStatus::Pending,
            Self::AwaitingApproval(_) => ToolItemStatus::AwaitingApproval,
            Self::Approved(_) => ToolItemStatus::Approved,
            Self::Running(_) => ToolItemStatus::Running,
            Self::Settled(settlement) => Self::settled_status(&settlement.result),
        }
    }

    pub(super) fn settled_status(result: &crate::tool::ToolResult) -> ToolItemStatus {
        match result.status() {
            crate::tool::ToolStatus::Completed => ToolItemStatus::Completed,
            crate::tool::ToolStatus::Failed => ToolItemStatus::Failed,
            crate::tool::ToolStatus::Denied => ToolItemStatus::Denied,
            crate::tool::ToolStatus::Cancelled => ToolItemStatus::Cancelled,
            crate::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        }
    }

    /// The settled result, when this lifecycle has reached a terminal state.
    pub(super) fn result(&self) -> Option<&crate::tool::ToolResult> {
        match self {
            Self::Settled(settlement) => Some(&settlement.result),
            Self::Pending(_) | Self::AwaitingApproval(_) | Self::Approved(_) | Self::Running(_) => {
                None
            }
        }
    }

    /// The canonical arguments the call was prepared with, if any.
    pub(super) fn canonical_arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::AwaitingApproval(gate) => Some(&gate.arguments),
            Self::Approved(approval) => Some(&approval.gate.arguments),
            Self::Pending(preparation) => preparation.arguments(),
            Self::Running(admitted) => Some(admitted.arguments()),
            Self::Settled(settlement) => settlement.clearance.arguments(),
        }
    }

    /// The approval prompt the call was gated on, if any.
    pub(super) fn approval(&self) -> Option<&crate::tool::ApprovalRequest> {
        match self {
            Self::AwaitingApproval(gate) => Some(&gate.approval),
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

    /// The note the user attached when approving the call, if any.
    pub(super) fn approval_note(&self) -> Option<&ApprovalNote> {
        match self {
            Self::Approved(approval) | Self::Running(Admitted::Approved(approval)) => {
                approval.note()
            }
            Self::Settled(Settlement {
                clearance: Clearance::Approved(approval),
                ..
            }) => approval.note(),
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
            Self::AwaitingApproval(gate) => Clearance::Unanswered(gate.clone()),
            Self::Approved(approval) => Clearance::Approved(approval.clone()),
            Self::Pending(preparation) => Clearance::Ungated(preparation.clone()),
            Self::Running(admitted) => admitted.clone().into(),
            Self::Settled(settlement) => settlement.clearance.clone(),
        }
    }

    /// Settles this lifecycle with `result`. A `Denied` result is accepted only from
    /// `AwaitingApproval`, where it keeps the gate; every other state refuses it.
    pub(crate) fn settled(&self, result: crate::tool::ToolResult) -> Result<Self, String> {
        let clearance = match (self, result.status()) {
            (Self::AwaitingApproval(gate), crate::tool::ToolStatus::Denied) => {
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
        request: crate::tool::GateRequest,
    ) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::Pending(ToolPreparation::Unprepared) => Ok(match request.approval {
                Some(approval) => {
                    Self::AwaitingApproval(ToolGate::new(request.arguments, approval))
                }
                None => Self::Pending(ToolPreparation::Prepared(request.arguments)),
            }),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Only a call waiting for a decision can be approved; the loop filters to those, so a
    /// decision for any other call never reaches here.
    pub(super) fn approved(&self, by: Approver) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval(gate) => Ok(Self::Approved(Approval::new(gate.clone(), by))),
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
            Self::Pending(_) | Self::AwaitingApproval(_) => {
                Err(ToolItemUpdateError::InvalidToolStatus)
            }
            Self::Running(_) => Err(ToolItemUpdateError::RunningToolItem),
            Self::Settled(_) => Err(ToolItemUpdateError::TerminalToolItem),
        }
    }
}

/// Test-only fixture construction, mirroring `ToolItem::fixture` below.
#[cfg(test)]
impl ToolItemLifecycle {
    /// A `Denied` settlement whose clearance is not a denial, for tests that need a value the
    /// transitions refuse to build.
    pub(super) fn ungated_denial_for_test() -> Self {
        Self::Settled(Settlement {
            result: crate::tool::ToolResult::Denied {
                message: "no".into(),
            },
            clearance: Clearance::Ungated(ToolPreparation::Unprepared),
        })
    }

    /// Builds a lifecycle value directly from a `(status, output)` pair,
    /// panicking if the pairing isn't valid.
    pub(super) fn fixture_lifecycle(
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
    ) -> Self {
        // Approval-gated states cannot exist without their facts, so the
        // fixture supplies a default gate for them; use `fixture_gated` to
        // choose the arguments and prompt.
        let gate = || {
            ToolGate::new(
                serde_json::json!({}),
                crate::tool::ApprovalRequest {
                    shell: None,
                    title: "approve".into(),
                    details: serde_json::json!({}),
                },
            )
        };
        match (status, output) {
            (ToolItemStatus::Pending, None) => Self::pending(),
            (ToolItemStatus::Running, None) => Self::running_without_gate(),
            (ToolItemStatus::AwaitingApproval, None) => Self::AwaitingApproval(gate()),
            (ToolItemStatus::Approved, None) => {
                Self::Approved(Approval::new(gate(), Approver::Auto))
            }
            (status, Some(result)) => {
                assert_eq!(
                    Self::settled_status(&result),
                    status,
                    "fixture status must match its result"
                );
                // A provider call that ran needs canonical arguments; a
                // denial needs its gate.
                let clearance = match status {
                    ToolItemStatus::Denied => Clearance::Denied(gate()),
                    ToolItemStatus::Completed | ToolItemStatus::Interrupted => {
                        Clearance::Ungated(ToolPreparation::Prepared(serde_json::json!({})))
                    }
                    _ => Clearance::Ungated(ToolPreparation::Unprepared),
                };
                Self::Settled(Settlement { result, clearance })
            }
            (status, None) => panic!("fixture status {status:?} needs a result"),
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
        let result = crate::tool::ToolResult::from_execution(
            Err(crate::tool::ToolError::cancelled()),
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
        let content = self.result()?.model_content();
        Some(match self.lifecycle.approval_note() {
            Some(note) => format!("{content}\n\nUser note: {}", note.as_str()),
            None => content,
        })
    }

    pub fn result(&self) -> Option<&crate::tool::ToolResult> {
        self.lifecycle.result()
    }

    pub fn approval(&self) -> Option<&crate::tool::ApprovalRequest> {
        self.lifecycle.approval()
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

/// Test-only fixture construction. Call sites across the crate used to write
/// out `ToolItem`'s full nine-field struct literal by hand at every fixture
/// site; this is the one place that boilerplate lives now, ahead of the
/// `ToolItemLifecycle` fold (miso-0ff.27) collapsing `status`/`output` into a
/// single field the way `ToolItemOrigin` already collapsed
/// `provider_item_id`/`call_id` (miso-0ff.22).
#[cfg(test)]
impl ToolItem {
    /// Builds a fixture with a unique synthetic provider origin and no
    /// canonical_arguments/approval/source_sha256 — the common case at most
    /// call sites. Use the
    /// `with_*` builders below to override any of those.
    pub(crate) fn fixture(
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
    ) -> Self {
        let id = uuid::Uuid::new_v4();
        Self {
            id,
            origin: ToolItemOrigin::provider(
                format!("fc_fixture_{id}"),
                format!("call_fixture_{id}"),
            ),
            name: name.into(),
            lifecycle: ToolItemLifecycle::fixture_lifecycle(status, output).into(),
            input: input.into(),
            source_sha256: None,
            question: QuestionCache::default(),
        }
    }

    pub(crate) fn with_id(mut self, id: ItemId) -> Self {
        self.id = id;
        self
    }

    pub(crate) fn with_origin(mut self, origin: ToolItemOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Builds a fixture gated on approval (`AwaitingApproval` or `Approved`)
    /// carrying its canonical arguments and approval prompt.
    pub(crate) fn fixture_gated(
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
        arguments: serde_json::Value,
        approval: crate::tool::ApprovalRequest,
    ) -> Self {
        let mut item = Self::fixture(name, input, ToolItemStatus::Pending, None);
        let gate = ToolGate::new(arguments, approval);
        item.lifecycle = match status {
            ToolItemStatus::AwaitingApproval => ToolItemLifecycle::AwaitingApproval(gate),
            ToolItemStatus::Approved => {
                ToolItemLifecycle::Approved(Approval::new(gate, Approver::Auto))
            }
            other => panic!("fixture_gated needs a gated status, got {other:?}"),
        }
        .into();
        item
    }

    /// A `question` call waiting for the user's answer.
    pub(crate) fn fixture_asked(input: impl Into<String>) -> Self {
        let mut item = Self::fixture("question", input, ToolItemStatus::Pending, None);
        item.lifecycle = item
            .lifecycle
            .asked()
            .expect("an unprepared call can be asked");
        item
    }

    /// Attaches canonical arguments and an approval prompt to a fixture that
    /// is not itself awaiting approval (`Pending`, `Running` or settled).
    pub(crate) fn with_gate(
        mut self,
        arguments: serde_json::Value,
        approval: crate::tool::ApprovalRequest,
    ) -> Self {
        let gate = ToolGate::new(arguments, approval);
        let approved = || Approval::new(gate.clone(), Approver::Auto);
        let ToolLifecycle::Exec(lifecycle) = self.lifecycle else {
            panic!("with_gate applies to executable calls");
        };
        self.lifecycle = match lifecycle {
            ToolItemLifecycle::Pending(_) => {
                panic!("with_gate needs a call that has been gated (Running or settled)")
            }
            ToolItemLifecycle::Running(_) => {
                ToolItemLifecycle::Running(Admitted::Approved(approved()))
            }
            ToolItemLifecycle::Settled(settlement) => {
                let clearance = match settlement.clearance {
                    Clearance::Denied(_) => Clearance::Denied(gate.clone()),
                    _ => Clearance::Approved(approved()),
                };
                ToolItemLifecycle::Settled(Settlement::new(settlement.result, clearance).unwrap())
            }
            gated @ (ToolItemLifecycle::AwaitingApproval(_) | ToolItemLifecycle::Approved(_)) => {
                gated
            }
        }
        .into();
        self
    }

    pub(crate) fn with_source_sha256(mut self, source_sha256: impl Into<String>) -> Self {
        self.source_sha256 = Some(source_sha256.into());
        self
    }

    /// Overrides the fixture's lifecycle with an already-built `ToolResult`,
    /// settling it directly. Useful when the caller already has a
    /// `ToolResult` in hand (e.g. from `ToolResult::from_execution`) rather
    /// than a bare status/output pair.
    pub(crate) fn with_result(mut self, result: crate::tool::ToolResult) -> Self {
        // A provider call that ran has canonical arguments; prepare an
        // unprepared fixture the way the scheduler would.
        if self.origin.is_provider()
            && matches!(
                self.lifecycle,
                ToolLifecycle::Exec(ToolItemLifecycle::Pending(ToolPreparation::Unprepared))
            )
        {
            self.lifecycle =
                ToolItemLifecycle::Pending(ToolPreparation::Prepared(serde_json::json!({}))).into();
        }
        self.lifecycle = self
            .lifecycle
            .settled(result)
            .expect("fixture result must be settleable (denials need a gate)");
        self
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
mod tests {
    use super::*;
    use crate::tool::{ApprovalRequest, ToolOutput, ToolResult};
    use serde_json::json;

    fn gate() -> ToolGate {
        ToolGate::new(
            json!({"command": "ls"}),
            ApprovalRequest {
                shell: None,
                title: "Run".into(),
                details: json!({}),
            },
        )
    }

    fn note(text: &str) -> ApprovalNote {
        ApprovalNote::parse(text).unwrap()
    }

    fn approval(by: Approver) -> Approval {
        Approval::new(gate(), by)
    }

    fn completed() -> ToolResult {
        ToolResult::Completed {
            output: ToolOutput::from("done"),
        }
    }

    fn denied() -> ToolResult {
        ToolResult::Denied {
            message: "no".into(),
        }
    }

    #[test]
    fn every_lifecycle_variant_round_trips_through_serde() {
        let manual = || Approver::Manual {
            note: Some(note("ok")),
        };
        let settled = |result, clearance| Settlement { result, clearance };
        let lifecycles = [
            ToolItemLifecycle::Pending(ToolPreparation::Unprepared),
            ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({"a": 1}))),
            ToolItemLifecycle::AwaitingApproval(gate()),
            ToolItemLifecycle::Approved(approval(Approver::Auto)),
            ToolItemLifecycle::Approved(approval(manual())),
            ToolItemLifecycle::Running(Admitted::Ungated(json!({}))),
            ToolItemLifecycle::Running(Admitted::Approved(approval(manual()))),
            ToolItemLifecycle::Settled(settled(
                completed(),
                Clearance::Ungated(ToolPreparation::Prepared(json!({}))),
            )),
            ToolItemLifecycle::Settled(settled(
                completed(),
                Clearance::Approved(approval(manual())),
            )),
            ToolItemLifecycle::Settled(settled(denied(), Clearance::Denied(gate()))),
            ToolItemLifecycle::Settled(settled(
                ToolResult::Cancelled { output: None },
                Clearance::Unanswered(gate()),
            )),
            ToolItemLifecycle::Settled(settled(
                ToolResult::Cancelled { output: None },
                Clearance::Ungated(ToolPreparation::Unprepared),
            )),
        ];
        for lifecycle in lifecycles {
            let encoded = serde_json::to_value(&lifecycle).unwrap();
            assert_eq!(
                serde_json::from_value::<ToolItemLifecycle>(encoded.clone()).unwrap(),
                lifecycle,
                "{encoded}"
            );
        }
    }

    #[test]
    fn a_denial_is_legal_only_from_awaiting_approval_and_keeps_the_gate() {
        let waiting = ToolItemLifecycle::AwaitingApproval(gate());
        let settled = waiting.settled(denied()).unwrap();
        assert_eq!(settled.status(), ToolItemStatus::Denied);
        assert_eq!(settled.approval(), Some(&gate().approval));
        assert_eq!(
            settled.canonical_arguments(),
            Some(&json!({"command": "ls"}))
        );

        let approved = waiting.approved(Approver::Auto).unwrap();
        assert!(approved.settled(denied()).is_err());
        assert!(approved.started().unwrap().settled(denied()).is_err());
        assert!(
            ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({})))
                .settled(denied())
                .is_err()
        );
    }

    #[test]
    fn a_cancelled_call_that_was_still_waiting_keeps_its_gate() {
        let cancelled = ToolItemLifecycle::AwaitingApproval(gate())
            .settled(ToolResult::Cancelled { output: None })
            .unwrap();
        assert_eq!(cancelled.approval(), Some(&gate().approval));
    }

    #[test]
    fn the_approval_note_survives_approved_running_and_settled_into_the_model_output() {
        let waiting = ToolItemLifecycle::AwaitingApproval(gate());
        let approved = waiting
            .approved(Approver::Manual {
                note: Some(note("go ahead")),
            })
            .unwrap();
        let running = approved.started().unwrap();
        let settled = running.settled(completed()).unwrap();
        for lifecycle in [&approved, &running, &settled] {
            assert_eq!(lifecycle.approval_note(), Some(&note("go ahead")));
        }
        let mut item = ToolItem::fixture("shell", "{}", ToolItemStatus::Pending, None);
        item.lifecycle = settled.into();
        assert_eq!(item.model_output().unwrap(), "done\n\nUser note: go ahead");
    }

    #[test]
    fn calls_without_a_user_note_have_an_unchanged_model_output() {
        for by in [Approver::Auto, Approver::Manual { note: None }] {
            let settled = ToolItemLifecycle::AwaitingApproval(gate())
                .approved(by)
                .unwrap()
                .started()
                .unwrap()
                .settled(completed())
                .unwrap();
            let mut item = ToolItem::fixture("shell", "{}", ToolItemStatus::Pending, None);
            item.lifecycle = settled.into();
            assert_eq!(item.model_output().unwrap(), "done");
        }
    }

    #[test]
    fn origins_serialize_internally_tagged_and_round_trip() {
        for (origin, expected) in [
            (
                ToolItemOrigin::provider("fc_1", "call_1"),
                json!({"kind": "provider", "provider_item_id": "fc_1", "call_id": "call_1"}),
            ),
            (
                ToolItemOrigin::user_context("call_2"),
                json!({"kind": "user_context", "call_id": "call_2"}),
            ),
        ] {
            let encoded = serde_json::to_value(&origin).unwrap();
            assert_eq!(encoded, expected);
            assert_eq!(
                serde_json::from_value::<ToolItemOrigin>(encoded).unwrap(),
                origin
            );
        }
    }

    #[test]
    fn a_provider_origin_without_a_call_id_is_rejected() {
        serde_json::from_value::<ToolItemOrigin>(
            json!({"kind": "provider", "provider_item_id": "fc_1"}),
        )
        .unwrap_err();
    }
}
