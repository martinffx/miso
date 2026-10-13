use serde::{Deserialize, Serialize};

use super::ItemId;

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
    approval: crate::tool::ToolApproval,
}

impl ToolGate {
    pub(super) fn new(arguments: serde_json::Value, approval: crate::tool::ToolApproval) -> Self {
        Self {
            arguments,
            approval,
        }
    }
}

/// What the scheduler has resolved about a tool call before it settles,
/// replacing the sibling `canonical_arguments: Option<Value>` and
/// `approval: Option<ToolApproval>` fields. The invalid combination
/// (`approval` present without `canonical_arguments`) cannot be built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToolPreparation {
    /// Not yet prepared: neither canonical arguments nor an approval prompt.
    Unprepared,
    /// Canonical arguments resolved; the call needs no approval.
    Prepared(serde_json::Value),
    /// Canonical arguments resolved and the call is gated on approval.
    Gated(ToolGate),
}

impl ToolPreparation {
    fn arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unprepared => None,
            Self::Prepared(arguments) => Some(arguments),
            Self::Gated(gate) => Some(&gate.arguments),
        }
    }

    fn approval(&self) -> Option<&crate::tool::ToolApproval> {
        match self {
            Self::Unprepared | Self::Prepared(_) => None,
            Self::Gated(gate) => Some(&gate.approval),
        }
    }
}

/// A settled tool call: its terminal result plus the preparation it settled
/// with. A `Denied` result is only constructible with a `Gated` preparation
/// (a call can only be denied at its approval prompt): `Settlement::new`
/// refuses it for transitions, and `Session::validate()` refuses it for parsed
/// input, since derived deserialization cannot express the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Settlement {
    result: crate::tool::ToolResult,
    preparation: ToolPreparation,
}

impl Settlement {
    fn new(result: crate::tool::ToolResult, preparation: ToolPreparation) -> Result<Self, String> {
        if result.status() == crate::tool::ToolStatus::Denied
            && !matches!(preparation, ToolPreparation::Gated(_))
        {
            return Err("a denied tool item requires an approval and canonical arguments".into());
        }
        Ok(Self {
            result,
            preparation,
        })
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
/// which lives in a sibling field), and a `Denied` result needs a `Gated`
/// preparation. `Session::validate()` enforces both on parsed input; the
/// transitions (`started`, `settled`, `Session::complete_tool_item`) refuse
/// them at runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToolItemLifecycle {
    Pending(ToolPreparation),
    AwaitingApproval(ToolGate),
    Approved(ToolGate),
    Running(ToolPreparation),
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
        Self::Running(ToolPreparation::Prepared(serde_json::json!({})))
    }

    /// A completed call that was never gated, as the user-context snapshots
    /// (`read`/`skill`) attached ahead of a provider round trip are.
    pub(crate) fn completed_snapshot(output: crate::tool::ToolOutput) -> Self {
        Self::Settled(Settlement {
            result: crate::tool::ToolResult::Completed { output },
            preparation: ToolPreparation::Unprepared,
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

    fn settled_status(result: &crate::tool::ToolResult) -> ToolItemStatus {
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
            Self::AwaitingApproval(gate) | Self::Approved(gate) => Some(&gate.arguments),
            Self::Pending(preparation) | Self::Running(preparation) => preparation.arguments(),
            Self::Settled(settlement) => settlement.preparation.arguments(),
        }
    }

    /// The approval prompt the call was gated on, if any.
    pub(super) fn approval(&self) -> Option<&crate::tool::ToolApproval> {
        match self {
            Self::AwaitingApproval(gate) | Self::Approved(gate) => Some(&gate.approval),
            Self::Pending(preparation) | Self::Running(preparation) => preparation.approval(),
            Self::Settled(settlement) => settlement.preparation.approval(),
        }
    }

    /// A `Denied` result on a call that was never gated: not constructible
    /// through `settled`, but derived deserialization can produce it.
    pub(super) fn is_denied_without_gate(&self) -> bool {
        matches!(
            self,
            Self::Settled(Settlement {
                result: crate::tool::ToolResult::Denied { .. },
                preparation: ToolPreparation::Unprepared | ToolPreparation::Prepared(_),
            })
        )
    }

    /// True while the lifecycle hasn't reached a terminal state: it can
    /// still be approved, start running, or be cancelled. Mirrors
    /// `ToolItemStatus::is_open`.
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::Settled(_))
    }

    /// The preparation carried by any variant, cloned.
    fn preparation(&self) -> ToolPreparation {
        match self {
            Self::AwaitingApproval(gate) | Self::Approved(gate) => {
                ToolPreparation::Gated(gate.clone())
            }
            Self::Pending(preparation) | Self::Running(preparation) => preparation.clone(),
            Self::Settled(settlement) => settlement.preparation.clone(),
        }
    }

    /// Settles this lifecycle with `result`, keeping its preparation. Fails
    /// only for a `Denied` result on a call that was never gated.
    pub(crate) fn settled(&self, result: crate::tool::ToolResult) -> Result<Self, String> {
        Settlement::new(result, self.preparation()).map(Self::Settled)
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

    /// Approving an already-approved call is a no-op, so a permission rule that approved it
    /// automatically cannot turn the user's own approval into an error.
    pub(super) fn approved(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval(gate) => Ok(Self::Approved(gate.clone())),
            Self::Approved(_) => Ok(self.clone()),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Moves a prepared ungated call or an approved call to `Running`. A
    /// provider call must have canonical arguments before it runs, so an
    /// unprepared call cannot start.
    pub(super) fn started(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::Pending(preparation @ ToolPreparation::Prepared(_)) => {
                Ok(Self::Running(preparation.clone()))
            }
            Self::Approved(gate) => Ok(Self::Running(ToolPreparation::Gated(gate.clone()))),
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
    /// A `Denied` settlement without the approval gate `settled` requires,
    /// for tests that need a value the transitions refuse to build.
    pub(super) fn ungated_denial_for_test() -> Self {
        Self::Settled(Settlement {
            result: crate::tool::ToolResult::Denied {
                message: "no".into(),
            },
            preparation: ToolPreparation::Unprepared,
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
                crate::tool::ToolApproval {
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
            (ToolItemStatus::Approved, None) => Self::Approved(gate()),
            (status, Some(result)) => {
                assert_eq!(
                    Self::settled_status(&result),
                    status,
                    "fixture status must match its result"
                );
                // A provider call that ran needs canonical arguments; a
                // denial needs its gate.
                let preparation = match status {
                    ToolItemStatus::Denied => ToolPreparation::Gated(gate()),
                    ToolItemStatus::Completed | ToolItemStatus::Interrupted => {
                        ToolPreparation::Prepared(serde_json::json!({}))
                    }
                    _ => ToolPreparation::Unprepared,
                };
                Self::Settled(Settlement {
                    result,
                    preparation,
                })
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
    pub(crate) lifecycle: ToolItemLifecycle,
    pub(crate) input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_sha256: Option<String>,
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
    /// The rules between a tool item's own fields that derived
    /// deserialization cannot express: a provider-origin call that is
    /// `Running`/`Completed`/`Interrupted` needs canonical arguments, and a
    /// `Denied` result needs a `Gated` preparation.
    pub(super) fn lifecycle_agrees_with_origin(&self) -> bool {
        let needs_arguments = self.origin.is_provider()
            && matches!(
                self.status(),
                ToolItemStatus::Running | ToolItemStatus::Completed | ToolItemStatus::Interrupted
            )
            && self.canonical_arguments().is_none();
        !needs_arguments && !self.lifecycle.is_denied_without_gate()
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

    pub fn model_output(&self) -> Option<String> {
        self.result().map(|result| result.model_content())
    }

    pub fn result(&self) -> Option<&crate::tool::ToolResult> {
        self.lifecycle.result()
    }

    pub fn approval(&self) -> Option<&crate::tool::ToolApproval> {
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
            lifecycle: ToolItemLifecycle::fixture_lifecycle(status, output),
            input: input.into(),
            source_sha256: None,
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
        approval: crate::tool::ToolApproval,
    ) -> Self {
        let mut item = Self::fixture(name, input, ToolItemStatus::Pending, None);
        let gate = ToolGate::new(arguments, approval);
        item.lifecycle = match status {
            ToolItemStatus::AwaitingApproval => ToolItemLifecycle::AwaitingApproval(gate),
            ToolItemStatus::Approved => ToolItemLifecycle::Approved(gate),
            other => panic!("fixture_gated needs a gated status, got {other:?}"),
        };
        item
    }

    /// Attaches canonical arguments and an approval prompt to a fixture that
    /// is not itself awaiting approval (`Pending`, `Running` or settled).
    pub(crate) fn with_gate(
        mut self,
        arguments: serde_json::Value,
        approval: crate::tool::ToolApproval,
    ) -> Self {
        let gate = ToolPreparation::Gated(ToolGate::new(arguments, approval));
        self.lifecycle = match self.lifecycle {
            ToolItemLifecycle::Pending(_) => ToolItemLifecycle::Pending(gate),
            ToolItemLifecycle::Running(_) => ToolItemLifecycle::Running(gate),
            ToolItemLifecycle::Settled(settlement) => {
                ToolItemLifecycle::Settled(Settlement::new(settlement.result, gate).unwrap())
            }
            gated @ (ToolItemLifecycle::AwaitingApproval(_) | ToolItemLifecycle::Approved(_)) => {
                gated
            }
        };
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
                ToolItemLifecycle::Pending(ToolPreparation::Unprepared)
            )
        {
            self.lifecycle =
                ToolItemLifecycle::Pending(ToolPreparation::Prepared(serde_json::json!({})));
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
    use crate::tool::{ToolApproval, ToolOutput, ToolResult};
    use serde_json::json;

    fn gate() -> ToolGate {
        ToolGate::new(
            json!({"command": "ls"}),
            ToolApproval {
                shell: None,
                title: "Run".into(),
                details: json!({}),
            },
        )
    }

    #[test]
    fn every_lifecycle_variant_round_trips_through_serde() {
        let settled = |result, preparation| Settlement {
            result,
            preparation,
        };
        let lifecycles = [
            ToolItemLifecycle::Pending(ToolPreparation::Unprepared),
            ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({"a": 1}))),
            ToolItemLifecycle::Pending(ToolPreparation::Gated(gate())),
            ToolItemLifecycle::AwaitingApproval(gate()),
            ToolItemLifecycle::Approved(gate()),
            ToolItemLifecycle::Running(ToolPreparation::Prepared(json!({}))),
            ToolItemLifecycle::Settled(settled(
                ToolResult::Completed {
                    output: ToolOutput::from("done"),
                },
                ToolPreparation::Prepared(json!({})),
            )),
            ToolItemLifecycle::Settled(settled(
                ToolResult::Denied {
                    message: "no".into(),
                },
                ToolPreparation::Gated(gate()),
            )),
            ToolItemLifecycle::Settled(settled(
                ToolResult::Cancelled { output: None },
                ToolPreparation::Unprepared,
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
