use serde::{Deserialize, Serialize};

use super::ItemId;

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

    pub(crate) fn as_str(&self) -> &str {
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

    fn as_raw(&self) -> (Option<&str>, Option<&str>) {
        (self.provider_item_id(), self.call_id())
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

/// The approval gate a tool call was prepared with: the canonical arguments
/// the scheduler resolved plus the approval prompt shown to the user. The two
/// always travel together: an approval prompt without canonical arguments is
/// not a state the type can represent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolGate {
    arguments: serde_json::Value,
    approval: crate::tool::ToolApproval,
}

impl ToolGate {
    pub(crate) fn new(arguments: serde_json::Value, approval: crate::tool::ToolApproval) -> Self {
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolPreparation {
    /// Not yet prepared: neither canonical arguments nor an approval prompt.
    Unprepared,
    /// Canonical arguments resolved; the call needs no approval.
    Prepared(serde_json::Value),
    /// Canonical arguments resolved and the call is gated on approval.
    Gated(ToolGate),
}

impl ToolPreparation {
    /// Parses the raw on-disk `(canonical_arguments, approval)` pair.
    fn parse(
        arguments: Option<serde_json::Value>,
        approval: Option<crate::tool::ToolApproval>,
    ) -> Result<Self, String> {
        match (arguments, approval) {
            (None, None) => Ok(Self::Unprepared),
            (Some(arguments), None) => Ok(Self::Prepared(arguments)),
            (Some(arguments), Some(approval)) => {
                Ok(Self::Gated(ToolGate::new(arguments, approval)))
            }
            (None, Some(_)) => {
                Err("tool item carries an approval without canonical_arguments".to_string())
            }
        }
    }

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

    fn into_gate(self) -> Option<ToolGate> {
        match self {
            Self::Gated(gate) => Some(gate),
            Self::Unprepared | Self::Prepared(_) => None,
        }
    }
}

/// A settled tool call: its terminal result plus the preparation it settled
/// with. A `Denied` result is only constructible with a `Gated` preparation
/// (a call can only be denied at its approval prompt).
#[derive(Debug, Clone, PartialEq, Eq)]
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
/// `status()` computed from it. The on-disk shape (a `status` tag plus
/// separate `output`, `approval` and `canonical_arguments` keys) is preserved
/// exactly via `RawToolItem` below.
///
/// One rule stays outside the type because it depends on the item's origin,
/// which lives in a sibling field: a provider-origin call may only be
/// `Running`/`Completed`/`Interrupted` with canonical arguments. It is
/// enforced at the parse boundary (`parse`) and at the only transition into
/// `Running` (`started`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolItemLifecycle {
    Pending(ToolPreparation),
    AwaitingApproval(ToolGate),
    Approved(ToolGate),
    Running(ToolPreparation),
    Settled(Settlement),
}

impl ToolItemLifecycle {
    /// A fresh, unprepared call.
    pub(crate) fn pending() -> Self {
        Self::Pending(ToolPreparation::Unprepared)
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
    pub(crate) fn status(&self) -> ToolItemStatus {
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
    pub(crate) fn result(&self) -> Option<&crate::tool::ToolResult> {
        match self {
            Self::Settled(settlement) => Some(&settlement.result),
            Self::Pending(_) | Self::AwaitingApproval(_) | Self::Approved(_) | Self::Running(_) => {
                None
            }
        }
    }

    /// The canonical arguments the call was prepared with, if any.
    pub(crate) fn canonical_arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::AwaitingApproval(gate) | Self::Approved(gate) => Some(&gate.arguments),
            Self::Pending(preparation) | Self::Running(preparation) => preparation.arguments(),
            Self::Settled(settlement) => settlement.preparation.arguments(),
        }
    }

    /// The approval prompt the call was gated on, if any.
    pub(crate) fn approval(&self) -> Option<&crate::tool::ToolApproval> {
        match self {
            Self::AwaitingApproval(gate) | Self::Approved(gate) => Some(&gate.approval),
            Self::Pending(preparation) | Self::Running(preparation) => preparation.approval(),
            Self::Settled(settlement) => settlement.preparation.approval(),
        }
    }

    /// True while the lifecycle hasn't reached a terminal state: it can
    /// still be approved, start running, or be cancelled. Mirrors
    /// `ToolItemStatus::is_open`.
    pub(crate) fn is_open(&self) -> bool {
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

    /// Parses the raw on-disk `(status, output, canonical_arguments,
    /// approval)` tuple, rejecting any combination that doesn't match a known
    /// lifecycle shape: status/output disagreement, an approval without
    /// canonical arguments, an approval-requiring status (`AwaitingApproval`,
    /// `Approved`, `Denied`) without both, and, for provider-origin calls, a
    /// `Running`/`Completed`/`Interrupted` status without canonical
    /// arguments. `pub(crate)` because `Session::append_tool_call` also needs
    /// it.
    pub(crate) fn parse(
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
        canonical_arguments: Option<serde_json::Value>,
        approval: Option<crate::tool::ToolApproval>,
        provider_origin: bool,
    ) -> Result<Self, String> {
        let preparation = ToolPreparation::parse(canonical_arguments, approval)?;
        let requires_gate =
            || format!("tool item status {status:?} requires an approval and canonical arguments");
        let lifecycle = match (status, output) {
            (ToolItemStatus::Pending, None) => Self::Pending(preparation),
            (ToolItemStatus::AwaitingApproval, None) => {
                Self::AwaitingApproval(preparation.into_gate().ok_or_else(requires_gate)?)
            }
            (ToolItemStatus::Approved, None) => {
                Self::Approved(preparation.into_gate().ok_or_else(requires_gate)?)
            }
            (ToolItemStatus::Running, None) => Self::Running(preparation),
            // Any output makes the item settled; it only parses if the settled
            // status (derived from the result) is the status that was stored.
            // A non-terminal status can never equal a settled one.
            (_, Some(result)) => {
                if Self::settled_status(&result) != status {
                    return Err(Self::mismatch(status, Some(&result)));
                }
                Self::Settled(Settlement::new(result, preparation).map_err(|_| requires_gate())?)
            }
            (_, None) => return Err(Self::mismatch(status, None)),
        };
        if provider_origin
            && matches!(
                status,
                ToolItemStatus::Running | ToolItemStatus::Completed | ToolItemStatus::Interrupted
            )
            && lifecycle.canonical_arguments().is_none()
        {
            return Err(format!(
                "provider tool item status {status:?} requires canonical arguments"
            ));
        }
        Ok(lifecycle)
    }

    fn mismatch(status: ToolItemStatus, output: Option<&crate::tool::ToolResult>) -> String {
        format!(
            "tool item status {status:?} disagrees with its output {output:?}: non-terminal \
             statuses (Pending, AwaitingApproval, Approved, Running) require no output, and \
             each terminal status requires output whose own status matches"
        )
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
    pub(crate) fn prepared(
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

    pub(crate) fn approved(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval(gate) => Ok(Self::Approved(gate.clone())),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Moves a prepared ungated call or an approved call to `Running`. A
    /// provider call must have canonical arguments before it runs, so an
    /// unprepared call cannot start.
    pub(crate) fn started(&self) -> Result<Self, ToolItemUpdateError> {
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

    fn as_raw(
        &self,
    ) -> (
        ToolItemStatus,
        Option<&crate::tool::ToolResult>,
        Option<&serde_json::Value>,
        Option<&crate::tool::ToolApproval>,
    ) {
        (
            self.status(),
            self.result(),
            self.canonical_arguments(),
            self.approval(),
        )
    }
}

/// Test-only fixture construction, mirroring `ToolItem::fixture` below.
#[cfg(test)]
impl ToolItemLifecycle {
    /// Builds a lifecycle value directly from a `(status, output)` pair,
    /// panicking if the pairing isn't valid. Convenience for tests that want
    /// a `ToolItemLifecycle` without handling `parse`'s `Result` themselves.
    pub(crate) fn fixture_lifecycle(
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
    ) -> Self {
        // Approval-gated states cannot exist without their facts, so the
        // fixture supplies a default gate for them; use `fixture_gated` to
        // choose the arguments and prompt.
        let gated = matches!(
            status,
            ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved | ToolItemStatus::Denied
        );
        Self::parse(
            status,
            output,
            gated.then(|| serde_json::json!({})),
            gated.then(|| crate::tool::ToolApproval {
                title: "approve".into(),
                details: serde_json::json!({}),
            }),
            false,
        )
        .expect("fixture status/output must be a valid lifecycle pairing")
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn parse_and_into_raw_round_trip_every_valid_pairing() {
        let cases = [
            (ToolItemStatus::Pending, None),
            (ToolItemStatus::Running, None),
            (
                ToolItemStatus::Completed,
                Some(crate::tool::ToolResult::Completed {
                    output: crate::tool::ToolOutput::from("done"),
                }),
            ),
            (
                ToolItemStatus::Failed,
                Some(crate::tool::ToolResult::Failed {
                    code: "e".into(),
                    message: "bad".into(),
                }),
            ),
            (
                ToolItemStatus::Cancelled,
                Some(crate::tool::ToolResult::Cancelled { output: None }),
            ),
            (
                ToolItemStatus::Interrupted,
                Some(crate::tool::ToolResult::Interrupted {
                    output: Some(crate::tool::ToolOutput::from("partial")),
                }),
            ),
        ];
        for (status, output) in cases {
            let lifecycle = ToolItemLifecycle::parse(status, output.clone(), None, None, false)
                .unwrap_or_else(|error| panic!("expected {status:?}/{output:?} to parse: {error}"));
            assert_eq!(lifecycle.status(), status);
            assert_eq!(lifecycle.as_raw(), (status, output.as_ref(), None, None));
        }
    }

    #[test]
    fn parse_rejects_mismatched_status_and_output_pairings() {
        let malformed = [
            (ToolItemStatus::Pending, {
                Some(crate::tool::ToolResult::Completed {
                    output: crate::tool::ToolOutput::from("done"),
                })
            }),
            (ToolItemStatus::Running, {
                Some(crate::tool::ToolResult::Completed {
                    output: crate::tool::ToolOutput::from("done"),
                })
            }),
            (ToolItemStatus::Completed, None),
            (ToolItemStatus::Failed, None),
            (
                ToolItemStatus::Completed,
                Some(crate::tool::ToolResult::Denied {
                    message: "no".into(),
                }),
            ),
        ];
        for (status, output) in malformed {
            let error = ToolItemLifecycle::parse(status, output.clone(), None, None, false)
                .expect_err(&format!("expected {status:?}/{output:?} to be rejected"));
            assert!(
                error.contains("disagrees with its output"),
                "unexpected error for {status:?}/{output:?}: {error}"
            );
        }
    }
}

#[cfg(test)]
mod approval_fact_tests {
    use super::*;
    use crate::tool::{ToolApproval, ToolResult};
    use serde_json::json;

    fn approval() -> ToolApproval {
        ToolApproval {
            title: "approve".into(),
            details: json!({}),
        }
    }

    fn denied() -> ToolResult {
        ToolResult::Denied {
            message: "no".into(),
        }
    }

    fn completed() -> ToolResult {
        ToolResult::Completed {
            output: crate::tool::ToolOutput::from("done"),
        }
    }

    fn parse(
        status: ToolItemStatus,
        output: Option<ToolResult>,
        arguments: bool,
        approval: bool,
        provider: bool,
    ) -> Result<ToolItemLifecycle, String> {
        ToolItemLifecycle::parse(
            status,
            output,
            arguments.then(|| json!({"k": 1})),
            approval.then(self::approval),
            provider,
        )
    }

    #[test]
    fn gated_statuses_require_both_approval_and_canonical_arguments() {
        for status in [ToolItemStatus::AwaitingApproval, ToolItemStatus::Approved] {
            assert!(parse(status, None, true, true, true).is_ok());
            assert!(parse(status, None, true, false, true).is_err());
            assert!(parse(status, None, false, false, false).is_err());
        }
        assert!(parse(ToolItemStatus::Denied, Some(denied()), true, true, false).is_ok());
        assert!(parse(ToolItemStatus::Denied, Some(denied()), true, false, false).is_err());
        assert!(parse(ToolItemStatus::Denied, Some(denied()), false, false, false).is_err());
    }

    #[test]
    fn an_approval_without_canonical_arguments_is_rejected_in_every_status() {
        for status in [ToolItemStatus::Pending, ToolItemStatus::Running] {
            assert!(parse(status, None, false, true, false).is_err());
        }
        assert!(
            parse(
                ToolItemStatus::Completed,
                Some(completed()),
                false,
                true,
                false
            )
            .is_err()
        );
    }

    #[test]
    fn provider_calls_need_canonical_arguments_to_run_or_finish() {
        assert!(parse(ToolItemStatus::Running, None, false, false, true).is_err());
        assert!(parse(ToolItemStatus::Running, None, true, false, true).is_ok());
        assert!(
            parse(
                ToolItemStatus::Completed,
                Some(completed()),
                false,
                false,
                true
            )
            .is_err()
        );
        // Non-provider origins and non-running statuses keep the facts optional.
        assert!(parse(ToolItemStatus::Running, None, false, false, false).is_ok());
        assert!(parse(ToolItemStatus::Pending, None, false, false, true).is_ok());
    }

    #[test]
    fn preparation_round_trips_through_the_raw_shape() {
        let lifecycle =
            parse(ToolItemStatus::Approved, None, true, true, true).expect("approved parses");
        let (status, output, arguments, approval) = lifecycle.as_raw();
        assert_eq!(status, ToolItemStatus::Approved);
        assert!(output.is_none());
        assert_eq!(arguments, Some(&json!({"k": 1})));
        assert!(approval.is_some());
    }
}

/// Mirrors `ToolItem`'s on-disk shape exactly: separate `provider_item_id`
/// and `call_id` fields, parsed once at the storage boundary into
/// `ToolItemOrigin` via `TryFrom` rather than re-derived at every call site
/// that needs to know which kind of correlation (or none) a tool item
/// carries.
#[derive(Deserialize)]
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
        let lifecycle = ToolItemLifecycle::parse(
            status,
            output,
            canonical_arguments,
            approval,
            origin.is_provider(),
        )?;
        Ok(Self {
            format,
            id,
            origin,
            name,
            lifecycle,
            input,
            source_sha256,
        })
    }
}

/// Borrowed serialization view of `ToolItem`: same field names, order and
/// skip behavior as `RawToolItem`, without cloning the item.
#[derive(Serialize)]
struct RawToolItemRef<'a> {
    format: ToolRecordFormat,
    canonical_arguments: Option<&'a serde_json::Value>,
    approval: Option<&'a crate::tool::ToolApproval>,
    id: ItemId,
    provider_item_id: Option<&'a str>,
    call_id: Option<&'a str>,
    name: &'a str,
    status: ToolItemStatus,
    input: &'a str,
    output: Option<&'a crate::tool::ToolResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_sha256: Option<&'a str>,
}

impl Serialize for ToolItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (provider_item_id, call_id) = self.origin.as_raw();
        let (status, output, canonical_arguments, approval) = self.lifecycle.as_raw();
        RawToolItemRef {
            format: self.format,
            canonical_arguments,
            approval,
            id: self.id,
            provider_item_id,
            call_id,
            name: &self.name,
            status,
            input: &self.input,
            output,
            source_sha256: self.source_sha256.as_deref(),
        }
        .serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawToolItem")]
pub struct ToolItem {
    pub(crate) format: ToolRecordFormat,
    pub(crate) id: ItemId,
    pub(crate) origin: ToolItemOrigin,
    pub(crate) name: String,
    pub(crate) lifecycle: ToolItemLifecycle,
    pub(crate) input: String,
    #[serde(default)]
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
    pub(crate) fn cancel(&mut self) {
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

    pub fn call_id(&self) -> Option<&str> {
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
    /// Builds a fixture with Legacy origin and no canonical_arguments/
    /// approval/source_sha256 — the common case at most call sites. Use the
    /// `with_*` builders below to override any of those.
    pub(crate) fn fixture(
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
    ) -> Self {
        Self {
            format: ToolRecordFormat::V1,
            id: uuid::Uuid::new_v4(),
            origin: ToolItemOrigin::Legacy,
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
