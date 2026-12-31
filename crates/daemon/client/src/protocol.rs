//! The Protocol between Clients and the Daemon: JSON-RPC 2.0, one message per line (ADR-0015).
//!
//! The messages are Miso's own (`Action`, `Reply`, `LogLine`, `LiveDelta`, `LiveChange`),
//! serialised. A socket line is parsed once, here, into a typed message or a `Fault`; nothing
//! past this module sees raw JSON. No IO beyond framing a byte stream: the server and the Client
//! own the sockets.
//!
//! The Protocol is a tolerant reader. A receiver ignores what it does not know (a field, a
//! variant, a method) and defaults what is missing (`#[serde(default)]` on a field added later). A
//! sender may add or remove fields, variants and methods. The one forbidden change is changing the
//! meaning or shape of an existing message: add a new name instead. A line a build cannot read is
//! never fatal: the Daemon answers an unknown method `RpcError::MethodNotFound` (and a variant it
//! does not know, `InvalidParams`), both naming the request, so a caller never waits. The Client
//! logs at warn and ignores a notification or result it cannot read, and settles the request that
//! line answers as refused. An error code or `ServerError` the Client does not know is still an
//! error answer, `RpcError::Other`, with the sender's message. The wire enums are externally
//! tagged and carry data, which `#[serde(other)]` cannot catch, so the envelope catches them:
//! `Incoming::parse` turns an unreadable line into a `Fault`.

mod codec;
mod encode;
mod error;
mod message;

/// A build id for tests. The real one is the binary's (`main.rs`), so that no library code
/// depends on the git commit.
#[cfg(any(test, feature = "test-support"))]
pub(crate) const TEST_BUILD_ID: &str = concat!(env!("CARGO_PKG_VERSION"), "+test");

#[cfg(any(test, feature = "test-support"))]
pub fn test_build_id() -> semver::Version {
    TEST_BUILD_ID.parse().expect("the test build id is semver")
}

/// The oldest package version this build still talks to, as `hello` carries it. A release that
/// removes something a supported peer still needs raises it to its own version (US-4a), as does a
/// release shipping new Session data an older peer cannot read (`Approver::Model`,
/// `SessionField::AutoApproval` and the call's review state).
/// The first plan-tool release must cover `SessionField::ActivePlan` and
/// `QuestionLifecycle::PlanReview` in Session Logs and Snapshots. Older Clients cannot decode
/// these variants. Older Daemons reject `Action::PlanDecision` and ignore `AttachParams::plan_reviews`.
/// Older logs default to no active draft. An omitted review capability defaults to false.
/// The first release after v0.1.0 must cover `PlanDecision::{Approve, Revise, Refresh}`, which replace
/// `BuildHere`, `BuildFresh` and `Feedback`: an older peer cannot read the new variants, nor a new
/// one the old, so the decision is refused. It must also cover `ApprovedPlan`, on a tool output
/// and as the User Item's optional approved plan: an older Miso ignores the latter, so it never
/// shows the plan.
/// A release shipping
/// `ShellApproval::justification` (an Unsandboxed Request) must raise it too: an older Client
/// would ignore the field and show the request as an ordinary prompt, without its reason or that
/// it needs full access. The same release must cover an MCP subject on an approval
/// (`ApprovalRequest`'s `mcp` key): an older Client would not find the `shell` key and would draw
/// the call from its title and details. The same release must cover `Setting::ProjectTrust` and
/// `SavedDefaults::projects`: an older Client cannot decode the setting, and never asks the
/// Directory Trust question. It must also cover the `claude-agent` provider kind: an older Client
/// cannot decode `ProviderStatus.kind` "claude-agent". It must cover `Setting::ProjectServers` and
/// `SavedDefaults::project_servers` too: an older Client cannot decode the setting and never asks
/// whether to start a repo's servers. The same release must cover `SessionField::McpRules`: a
/// Session Log that holds it cannot be read by an older build. The same release must cover
/// `LiveChange::Mcp` and `Snapshot::mcp`: an older Client ignores the update it cannot read and
/// the field it does not know, so it never shows the MCP servers of a root. The same release must
/// cover `Snapshot::project_servers`: an older Client ignores the field and never asks whether to
/// start a repo's servers, and it ignores the `LiveChange::ProjectServers` that replaces or clears
/// it. The same release must cover
/// `Snapshot::sandbox`: an older Client ignores the field and keeps the Sandbox status it opened
/// with after `/clear`. The same release must cover `Action::RemoveSessionMcpRule` and
/// `PermissionsOverview::config_mcp`: an older Daemon answers the action `InvalidParams`, so the
/// Client settles the request as refused and the Session MCP Rule stays, and an older Client
/// ignores the field and never lists the Config MCP Rules. The same release must cover
/// `McpServerState::{source, summary, tools, pending}` and `McpStatus::Disabled`: an older Client
/// ignores the new fields and an update it cannot decode, but it cannot decode a Snapshot that
/// holds a disabled server, so it cannot attach to that root. The same release must cover
/// `Setting::McpServerEnabled`: an older Daemon answers it `InvalidParams` and saves nothing. It
/// must cover `SettingKey::McpServers` too, which an older Client cannot decode in a `save_error`,
/// and `SavedDefaults::disabled_servers`, which it ignores. It must also cover a
/// `ProjectServersSummary` that is now published for an answered file too (with `answer`): an older
/// Client would ask again about a file that is answered. The same release must cover
/// `Action::McpServer`: an older Daemon answers it `InvalidParams`, so the Client settles the
/// request as refused and the server is not reconnected. The same release must cover
/// `Setting::FlushOnExit` in the same three ways: the setting, `SettingKey::FlushOnExit` and
/// `SavedDefaults::flush_on_exit`. The same applies to `Setting::Verbosity`, `SettingKey::Verbosity`
/// and `SavedDefaults::verbosity`. A Client reads an omitted level as normal. It applies to
/// `Setting::{Cursor, CursorBlink}`, their `SettingKey`s and `SavedDefaults::cursor` too: a Client
/// reads an omitted cursor as a blinking block.
/// The same release must cover `UsageRecorded::model` and
/// `SessionUsage::by_model`: an older peer ignores or omits them, so that usage is unattributed.
/// The same release must cover `Action::SubmitPiped` and the User Item's `piped` field: an older
/// Daemon answers the action `InvalidParams` and submits nothing, and an older Miso ignores the
/// field, so it opens the Session but neither shows the piped text nor sends it to the model.
/// The same release must cover `Action::SendQueued`: an older Daemon answers it `InvalidParams`,
/// so the Client settles the request as refused and the queued messages wait as before.
/// The same release must cover `LiveChange::ProviderPause`, `Snapshot::provider_pause` and
/// `ChildSnapshot::provider_pause`: an older Client ignores the update it cannot read and the
/// fields it does not know, so it shows no wait and follows the Session as before.
/// The same release must cover `LiveChange::ContextBreakdown` and the `context_breakdown` fields
/// on root and child Snapshots. An older Client ignores both the unknown update and the fields.
/// The same release must cover `SessionField::Continuation` and the Session's `continuation`
/// field: an older Client ignores both, but an older Miso cannot open a log that holds the event.
/// The same release must cover `SessionField::Mode` and the Session's `mode` field, on the same
/// terms.
/// The same release must cover `ToolResult::InterruptedByRestart`: an older Client cannot decode
/// an update holding it, and an older Miso cannot open a log that does.
/// The same release must cover where a reply is drawn: above a message its call did not take. An
/// older peer draws that message above the reply until its next Snapshot.
/// It is kept at `"0.1.0"` while `CARGO_PKG_VERSION` is `"0.1.0"` in dev builds.
pub(crate) const MIN_SUPPORTED: &str = "0.1.0";

pub use codec::{Incoming, MAX_LINE_BYTES, Reader, SendError, Writer};
pub use encode::{Unfollowable, progress};
pub use error::{Fault, RpcError, ServerError};
pub use message::MAX_TITLE_CHARS;
pub use message::{
    AttachParams, Catalogs, ChildSnapshot, ClientCall, ClientMessage, FilesParams, GitParams,
    HelloParams, HelloResult, OpenParams, OpenStart, Opened, ReloadParams, RequestParams,
    SandboxBackend, SandboxStatus, ServerMessage, ServerResult, SessionEntry, SessionsParams,
    ShutdownParams, Snapshot, Update,
};

#[cfg(test)]
mod tests;
