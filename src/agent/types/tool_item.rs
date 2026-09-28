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

/// A tool item's lifecycle state, replacing a `status: ToolItemStatus` field
/// plus an independently-optional `output: Option<ToolResult>` field whose
/// agreement (terminal status iff output present, and the output's own
/// status matching) was re-checked by `ToolItem::validate_result` on every
/// load (miso-0ff.27, the same shape `AssistantTurnStatus`/`ended_at`
/// removed for assistant turns in 69c510b). The terminal variant now carries
/// its `ToolResult` directly, so the two can no longer drift out of sync —
/// there is no separate field to drift from.
///
/// A single `Settled(ToolResult)` variant (not one variant per terminal
/// status) is correct here: `ToolResult` (miso-0ff.20) already has one
/// variant per terminal status with `status()` computed from it, so
/// per-status variants would let e.g. a `Completed` tag wrap a `Denied`
/// result — reintroducing the exact mismatch being removed. The on-disk
/// shape (a `status` tag plus a separate `output` key) is preserved exactly
/// via `RawToolItem` below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolItemLifecycle {
    Pending,
    AwaitingApproval,
    Approved,
    Running,
    Settled(crate::tool::ToolResult),
}

impl ToolItemLifecycle {
    /// The wire/public status tag, derived from the variant rather than
    /// stored redundantly alongside it.
    pub(crate) fn status(&self) -> ToolItemStatus {
        match self {
            Self::Pending => ToolItemStatus::Pending,
            Self::AwaitingApproval => ToolItemStatus::AwaitingApproval,
            Self::Approved => ToolItemStatus::Approved,
            Self::Running => ToolItemStatus::Running,
            Self::Settled(result) => match result.status() {
                crate::tool::ToolStatus::Completed => ToolItemStatus::Completed,
                crate::tool::ToolStatus::Failed => ToolItemStatus::Failed,
                crate::tool::ToolStatus::Denied => ToolItemStatus::Denied,
                crate::tool::ToolStatus::Cancelled => ToolItemStatus::Cancelled,
                crate::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
            },
        }
    }

    /// The settled result, when this lifecycle has reached a terminal state.
    pub(crate) fn result(&self) -> Option<&crate::tool::ToolResult> {
        match self {
            Self::Settled(result) => Some(result),
            Self::Pending | Self::AwaitingApproval | Self::Approved | Self::Running => None,
        }
    }

    /// True while the lifecycle hasn't reached a terminal state: it can
    /// still be approved, start running, or be cancelled. Mirrors
    /// `ToolItemStatus::is_open`.
    pub(crate) fn is_open(&self) -> bool {
        !matches!(self, Self::Settled(_))
    }

    /// Parses the raw on-disk `(status, output)` pair, rejecting any
    /// combination that doesn't match a known lifecycle shape — the same
    /// mismatch `ToolItem::validate_result` used to reject later, now caught
    /// once at the parse boundary. `pub(crate)` (unlike `ToolItemOrigin::
    /// parse`) because `Session::append_tool_call` also needs it, to reject
    /// a terminal status at that boundary rather than the type disallowing
    /// it structurally.
    pub(crate) fn parse(
        status: ToolItemStatus,
        output: Option<crate::tool::ToolResult>,
    ) -> Result<Self, String> {
        fn terminal_tag(status: ToolItemStatus) -> Option<crate::tool::ToolStatus> {
            match status {
                ToolItemStatus::Completed => Some(crate::tool::ToolStatus::Completed),
                ToolItemStatus::Failed => Some(crate::tool::ToolStatus::Failed),
                ToolItemStatus::Denied => Some(crate::tool::ToolStatus::Denied),
                ToolItemStatus::Cancelled => Some(crate::tool::ToolStatus::Cancelled),
                ToolItemStatus::Interrupted => Some(crate::tool::ToolStatus::Interrupted),
                ToolItemStatus::Pending
                | ToolItemStatus::AwaitingApproval
                | ToolItemStatus::Approved
                | ToolItemStatus::Running => None,
            }
        }
        match (terminal_tag(status), output) {
            (None, None) => Ok(match status {
                ToolItemStatus::Pending => Self::Pending,
                ToolItemStatus::AwaitingApproval => Self::AwaitingApproval,
                ToolItemStatus::Approved => Self::Approved,
                ToolItemStatus::Running => Self::Running,
                ToolItemStatus::Completed
                | ToolItemStatus::Failed
                | ToolItemStatus::Denied
                | ToolItemStatus::Cancelled
                | ToolItemStatus::Interrupted => {
                    unreachable!("terminal_tag returned None only for non-terminal statuses")
                }
            }),
            (Some(expected), Some(result)) if result.status() == expected => {
                Ok(Self::Settled(result))
            }
            (terminal, output) => Err(format!(
                "tool item status {status:?} disagrees with its output {output:?} \
                 (terminal tag: {terminal:?}): non-terminal statuses (Pending, \
                 AwaitingApproval, Approved, Running) require no output, and each terminal \
                 status requires output whose own status matches"
            )),
        }
    }

    fn into_raw(self) -> (ToolItemStatus, Option<crate::tool::ToolResult>) {
        let status = self.status();
        match self {
            Self::Settled(result) => (status, Some(result)),
            Self::Pending | Self::AwaitingApproval | Self::Approved | Self::Running => {
                (status, None)
            }
        }
    }
}

impl From<crate::tool::ToolResult> for ToolItemLifecycle {
    fn from(result: crate::tool::ToolResult) -> Self {
        Self::Settled(result)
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
        Self::parse(status, output)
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
            (ToolItemStatus::AwaitingApproval, None),
            (ToolItemStatus::Approved, None),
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
                ToolItemStatus::Denied,
                Some(crate::tool::ToolResult::Denied {
                    message: "no".into(),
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
            let lifecycle = ToolItemLifecycle::parse(status, output.clone())
                .unwrap_or_else(|error| panic!("expected {status:?}/{output:?} to parse: {error}"));
            assert_eq!(lifecycle.status(), status);
            assert_eq!(lifecycle.into_raw(), (status, output));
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
            let error = ToolItemLifecycle::parse(status, output.clone())
                .expect_err(&format!("expected {status:?}/{output:?} to be rejected"));
            assert!(
                error.contains("disagrees with its output"),
                "unexpected error for {status:?}/{output:?}: {error}"
            );
        }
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
        let lifecycle = ToolItemLifecycle::parse(status, output)?;
        Ok(Self {
            format,
            canonical_arguments,
            approval,
            id,
            origin,
            name,
            lifecycle,
            input,
            source_sha256,
        })
    }
}

impl From<ToolItem> for RawToolItem {
    fn from(item: ToolItem) -> Self {
        let (provider_item_id, call_id) = item.origin.into_raw();
        let (status, output) = item.lifecycle.into_raw();
        Self {
            format: item.format,
            canonical_arguments: item.canonical_arguments,
            approval: item.approval,
            id: item.id,
            provider_item_id,
            call_id,
            name: item.name,
            status,
            input: item.input,
            output,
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
    pub(crate) lifecycle: ToolItemLifecycle,
    pub(crate) input: String,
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
    pub(crate) fn cancel(&mut self) {
        let result = crate::tool::ToolResult::from_execution(
            Err(crate::tool::ToolError::cancelled()),
            self.lifecycle.status() == ToolItemStatus::Running,
        );
        self.lifecycle = result.into();
    }

    pub fn model_output(&self) -> Option<String> {
        self.result().map(|result| result.model_content())
    }

    /// Checks that `approval`/`canonical_arguments` agree with this item's
    /// status and origin. Renamed from `validate_result`: the terminal-
    /// status/output agreement half of that check is gone now that
    /// `ToolItemLifecycle` (miso-0ff.27) guarantees it structurally, so all
    /// that's left to check here is these two genuinely-cross-field facts
    /// (`canonical_arguments` depends jointly on status AND origin, `approval`
    /// depends on status alone) that the type can't express on its own.
    pub(crate) fn validate_approval_facts(&self) -> Result<(), super::SessionValidationError> {
        let status = self.lifecycle.status();
        let approval_required = matches!(
            status,
            ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved | ToolItemStatus::Denied
        );
        let canonical_required = approval_required
            || self.approval.is_some()
            || (self.origin.is_provider()
                && matches!(
                    status,
                    ToolItemStatus::Running
                        | ToolItemStatus::Completed
                        | ToolItemStatus::Interrupted
                ));
        if (approval_required && self.approval.is_none())
            || (canonical_required && self.canonical_arguments.is_none())
        {
            return Err(super::SessionValidationError::InvalidToolLifecycle);
        }
        Ok(())
    }

    pub fn result(&self) -> Option<&crate::tool::ToolResult> {
        self.lifecycle.result()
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
            canonical_arguments: None,
            approval: None,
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

    pub(crate) fn with_approval(mut self, approval: crate::tool::ToolApproval) -> Self {
        self.approval = Some(approval);
        self
    }

    pub(crate) fn with_canonical_arguments(mut self, arguments: serde_json::Value) -> Self {
        self.canonical_arguments = Some(arguments);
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
        self.lifecycle = result.into();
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
