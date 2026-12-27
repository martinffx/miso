use super::ToolFailure;
use super::protocol::ToolError;
use crate::config::ToolLimits;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const ACTIVE: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

/// Cancellation preserves an atomic file mutation once it has begun committing.
#[derive(Clone)]
pub struct ToolCancellation {
    state: Arc<AtomicU8>,
    token: CancellationToken,
}

impl Default for ToolCancellation {
    fn default() -> Self {
        Self {
            state: Arc::new(AtomicU8::new(ACTIVE)),
            token: CancellationToken::new(),
        }
    }
}

impl ToolCancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if self
            .state
            .compare_exchange(ACTIVE, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.token.cancel();
        }
    }

    pub fn check(&self) -> Result<(), ToolFailure> {
        (self.state.load(Ordering::Acquire) != CANCELLED)
            .then_some(())
            .ok_or(ToolFailure::Cancelled)
    }

    pub fn begin_commit(&self) -> Result<(), ToolFailure> {
        self.state
            .compare_exchange(ACTIVE, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| ToolFailure::Cancelled)
    }

    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

/// What the user is asked to approve. Stored and sent as `title`, `details` and at most one of the
/// keys `shell` and `mcp`: neither means [`ApprovalSubject::Other`], both is a parse error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawApprovalRequest", into = "RawApprovalRequest")]
pub struct ApprovalRequest {
    pub title: String,
    /// What the approval panel shows. Decisions never read it back: typed data goes in `subject`.
    pub details: Value,
    pub subject: ApprovalSubject,
}

/// The one kind of call an approval is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalSubject {
    /// Set by the shell tool: the command that was evaluated against the Permission Rules and
    /// the rules "don't ask again" would add for it.
    Shell(ShellApproval),
    /// Set by an MCP tool: the server, the tool and the arguments of the call.
    /// Boxed so the approval does not widen every `Item::Tool`.
    Mcp(Box<McpApproval>),
    /// Any other gated call, drawn from `details`.
    Other,
}

impl ApprovalSubject {
    pub fn shell(&self) -> Option<&ShellApproval> {
        match self {
            Self::Shell(shell) => Some(shell),
            Self::Mcp(_) | Self::Other => None,
        }
    }
}

/// The MCP-specific part of an [`ApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpApproval {
    pub server: crate::mcp_permissions::ServerName,
    /// The tool's own name on the server, not the cleaned name the model sees.
    pub tool: String,
    pub arguments: Value,
}

#[derive(Serialize, Deserialize)]
struct RawApprovalRequest {
    title: String,
    details: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shell: Option<ShellApproval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp: Option<McpApproval>,
}

impl TryFrom<RawApprovalRequest> for ApprovalRequest {
    type Error = String;

    fn try_from(raw: RawApprovalRequest) -> Result<Self, Self::Error> {
        let subject = match (raw.shell, raw.mcp) {
            (Some(shell), None) => ApprovalSubject::Shell(shell),
            (None, Some(mcp)) => ApprovalSubject::Mcp(Box::new(mcp)),
            (None, None) => ApprovalSubject::Other,
            (Some(_), Some(_)) => {
                return Err("an approval has a `shell` or an `mcp` subject, not both".into());
            }
        };
        Ok(Self {
            title: raw.title,
            details: raw.details,
            subject,
        })
    }
}

impl From<ApprovalRequest> for RawApprovalRequest {
    fn from(request: ApprovalRequest) -> Self {
        let (shell, mcp) = match request.subject {
            ApprovalSubject::Shell(shell) => (Some(shell), None),
            ApprovalSubject::Mcp(mcp) => (None, Some(*mcp)),
            ApprovalSubject::Other => (None, None),
        };
        Self {
            title: request.title,
            details: request.details,
            shell,
            mcp,
        }
    }
}

/// The shell-specific part of a [`ApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellApproval {
    pub command: String,
    /// Empty when no rule could help (the command could not be read, or it leaves the workspace).
    pub offer: Vec<crate::shell_permissions::PermissionRule>,
    /// Set on an Unsandboxed Request: why the model asked to leave the Sandbox.
    /// Boxed so the approval does not widen every `Item::Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<Box<crate::shell::Justification>>,
}

impl ShellApproval {
    /// Default rules never clear an Unsandboxed Request.
    pub fn default_rules(&self) -> crate::shell_permissions::DefaultRules {
        use crate::shell_permissions::DefaultRules;
        match self.justification {
            None => DefaultRules::Apply,
            Some(_) => DefaultRules::Ignore,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRequest {
    pub arguments: Value,
    pub approval: Option<ApprovalRequest>,
    pub exclusive_resource: Option<PathBuf>,
}

impl GateRequest {
    pub fn new(arguments: Value) -> Self {
        Self {
            arguments,
            approval: None,
            exclusive_resource: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolProgress {
    pub text: String,
    pub data: Option<Box<Value>>,
    /// When the tool started running, for a timer. Live state: published with the progress and
    /// never stored in a Session Log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Runtime side of the execution gate. Acknowledgement follows approval and checkpointing.
pub struct GateMessage {
    pub request: GateRequest,
    pub decision: oneshot::Sender<Result<(), ToolError>>,
}

pub struct ToolRuntime {
    pub requests: mpsc::Receiver<GateMessage>,
    pub progress: mpsc::Receiver<ToolProgress>,
    pub cancellation: ToolCancellation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOrigin {
    Model,
    User,
}

pub struct ToolContext {
    origin: ToolOrigin,
    pub item_id: Uuid,
    cancellation: ToolCancellation,
    requests: mpsc::Sender<GateMessage>,
    progress: mpsc::Sender<ToolProgress>,
    requested: bool,
    progress_text_bytes: usize,
    progress_data_bytes: usize,
}

impl ToolContext {
    #[cfg(any(test, feature = "test-support"))]
    pub fn channel(item_id: Uuid) -> (Self, ToolRuntime) {
        Self::channel_with_limits(
            item_id,
            &ToolLimits::default(),
            ToolOrigin::Model,
            ToolCancellation::new(),
        )
    }

    pub fn channel_with_limits(
        item_id: Uuid,
        limits: &ToolLimits,
        origin: ToolOrigin,
        cancellation: ToolCancellation,
    ) -> (Self, ToolRuntime) {
        let (requests, receiver) = mpsc::channel(1);
        let (progress, progress_receiver) = mpsc::channel(limits.progress_queue_capacity.get());
        (
            Self {
                origin,
                item_id,
                cancellation: cancellation.clone(),
                requests,
                progress,
                requested: false,
                progress_text_bytes: limits.progress_text_bytes.get(),
                progress_data_bytes: limits.progress_data_bytes.get(),
            },
            ToolRuntime {
                requests: receiver,
                progress: progress_receiver,
                cancellation,
            },
        )
    }

    pub fn origin(&self) -> ToolOrigin {
        self.origin
    }

    /// The cancellation the tool shares with its scheduler.
    pub fn cancellation(&self) -> &ToolCancellation {
        &self.cancellation
    }

    pub fn check_cancelled(&self) -> Result<(), ToolError> {
        self.cancellation
            .check()
            .map_err(|_| ToolError::cancelled())
    }

    pub async fn cancelled(&self) {
        self.cancellation.token.cancelled().await;
    }

    pub async fn permission(&mut self, request: GateRequest) -> Result<(), ToolError> {
        if std::mem::replace(&mut self.requested, true) {
            return Err(ToolError::failure(
                "protocol_error",
                "execution permission requested twice",
            ));
        }
        self.check_cancelled()?;
        let (decision, response) = oneshot::channel();
        self.requests
            .try_send(GateMessage { request, decision })
            .map_err(|_| ToolError::failure("runtime_unavailable", "execution gate is closed"))?;
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(ToolError::cancelled()),
            result = response => {
                result.map_err(|_| ToolError::failure("runtime_unavailable", "execution gate was dropped"))??;
                self.check_cancelled()
            }
        }
    }

    /// Progress is best-effort and bounded; implementations return durable output separately.
    pub fn report_progress(&self, text: String) {
        self.report_progress_with_data(text, None);
    }

    /// Structured snapshots exceeding the configured byte limit are dropped.
    pub fn report_progress_with_data(&self, mut text: String, data: Option<Value>) {
        if data
            .as_ref()
            .is_some_and(|value| value.to_string().len() > self.progress_data_bytes)
        {
            return;
        }
        let mut boundary = text.len().min(self.progress_text_bytes);
        while !text.is_char_boundary(boundary) {
            boundary -= 1;
        }
        text.truncate(boundary);
        let _ = self.progress.try_send(ToolProgress {
            text,
            data: data.map(Box::new),
            started_at: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::protocol::{ToolError, ToolOutput, ToolResult, ToolStatus};
    use serde_json::json;
    use std::num::NonZeroUsize;

    #[tokio::test]
    async fn configured_progress_limits_bound_queue_utf8_and_structured_data() {
        let limits = crate::config::ToolLimits {
            progress_queue_capacity: NonZeroUsize::new(1).unwrap(),
            progress_text_bytes: NonZeroUsize::new(3).unwrap(),
            progress_data_bytes: NonZeroUsize::new(4).unwrap(),
            ..Default::default()
        };
        let (context, mut runtime) = ToolContext::channel_with_limits(
            uuid::Uuid::new_v4(),
            &limits,
            ToolOrigin::Model,
            ToolCancellation::new(),
        );
        context.report_progress_with_data("ignored".into(), Some(json!("long")));
        assert!(runtime.progress.try_recv().is_err());
        context.report_progress_with_data("éé".into(), Some(json!(1)));
        context.report_progress("dropped".into());
        let progress = runtime.progress.recv().await.unwrap();
        assert_eq!(progress.text, "é");
        assert_eq!(progress.data.as_deref(), Some(&json!(1)));
        assert!(runtime.progress.try_recv().is_err());
    }

    #[tokio::test]
    async fn gate_waits_for_runtime_acknowledgement_and_accepts_only_one_request() {
        let (mut context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            context
                .permission(GateRequest::new(json!({"path": "a"})))
                .await?;
            context.permission(GateRequest::new(json!({}))).await
        });
        let request = runtime.requests.recv().await.unwrap();
        assert_eq!(request.request.arguments, json!({"path": "a"}));
        assert!(!task.is_finished());
        request.decision.send(Ok(())).unwrap();
        assert!(
            matches!(task.await.unwrap(), Err(ToolError::Failure { code, .. }) if code == "protocol_error")
        );
    }

    #[tokio::test]
    async fn cancellation_releases_a_waiting_gate_without_admission() {
        let (mut context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { context.permission(GateRequest::new(json!({}))).await });
        let _request = runtime.requests.recv().await.unwrap();
        runtime.cancellation.cancel();
        assert_eq!(task.await.unwrap(), Err(ToolError::cancelled()));
    }

    #[test]
    fn cancellation_does_not_replace_a_committed_success() {
        let (context, runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        context.cancellation.begin_commit().unwrap();
        runtime.cancellation.cancel();
        assert!(context.cancellation.check().is_ok());
        let result = ToolResult::from_execution(Ok(ToolOutput::from("committed")), true);
        assert_eq!(result.status(), ToolStatus::Completed);
    }

    #[tokio::test]
    async fn denial_or_runtime_loss_never_opens_the_gate() {
        let (mut context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { context.permission(GateRequest::new(json!({}))).await });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Err(ToolError::denied("declined")))
            .unwrap();
        assert_eq!(task.await.unwrap(), Err(ToolError::denied("declined")));

        let (mut context, runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        drop(runtime);
        assert!(
            matches!(context.permission(GateRequest::new(json!({}))).await,
            Err(ToolError::Failure { code, .. }) if code == "runtime_unavailable")
        );
    }

    #[test]
    fn progress_is_bounded_without_blocking_the_tool() {
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        for _ in 0..ToolLimits::default().progress_queue_capacity.get() * 2 {
            context.report_progress("界".repeat(ToolLimits::default().progress_text_bytes.get()));
        }
        let mut received = 0;
        while let Ok(progress) = runtime.progress.try_recv() {
            assert!(progress.text.len() <= ToolLimits::default().progress_text_bytes.get());
            assert!(progress.text.chars().all(|c| c == '界'));
            received += 1;
        }
        assert_eq!(
            received,
            ToolLimits::default().progress_queue_capacity.get()
        );
    }

    #[test]
    fn structured_progress_drops_oversized_snapshots() {
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        context.report_progress_with_data(String::new(), Some(json!({"text":"x".repeat(16*1024)})));
        assert!(runtime.progress.try_recv().is_err());
        context.report_progress_with_data("update".into(), Some(json!({"stdout":"partial"})));
        assert_eq!(
            runtime.progress.try_recv().unwrap().data.unwrap()["stdout"],
            "partial"
        );
    }

    fn request(subject: ApprovalSubject) -> ApprovalRequest {
        ApprovalRequest {
            title: "Run".into(),
            details: serde_json::json!({}),
            subject,
        }
    }

    fn mcp() -> McpApproval {
        McpApproval {
            server: "docs".to_owned().try_into().unwrap(),
            tool: "search".into(),
            arguments: serde_json::json!({"q": "rust"}),
        }
    }

    #[test]
    fn shell_approval_round_trips_and_is_omitted_when_absent() {
        use crate::shell_permissions::PermissionRule;

        let plain = request(ApprovalSubject::Other);
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("shell").is_none() && json.get("mcp").is_none());
        assert_eq!(
            serde_json::from_value::<ApprovalRequest>(json).unwrap(),
            plain
        );

        let shell = request(ApprovalSubject::Shell(ShellApproval {
            command: "cargo publish".into(),
            offer: vec![PermissionRule::try_from("cargo publish".to_owned()).unwrap()],
            justification: None,
        }));
        let json = serde_json::to_value(&shell).unwrap();
        assert_eq!(json["shell"]["offer"], serde_json::json!(["cargo publish"]));
        assert!(json.get("mcp").is_none());
        assert_eq!(
            serde_json::from_value::<ApprovalRequest>(json).unwrap(),
            shell
        );
    }

    #[test]
    fn a_stored_shell_approval_loads_as_the_shell_subject_and_is_written_back_unchanged() {
        let stored = serde_json::json!({
            "title": "Run",
            "details": {"command": "ls"},
            "shell": {"command": "ls", "offer": ["ls *"]}
        });
        let loaded = serde_json::from_value::<ApprovalRequest>(stored.clone()).unwrap();
        assert!(matches!(loaded.subject, ApprovalSubject::Shell(_)));
        assert_eq!(serde_json::to_value(&loaded).unwrap(), stored);
    }

    #[test]
    fn an_mcp_approval_round_trips_under_the_mcp_key() {
        let approval = request(ApprovalSubject::Mcp(Box::new(mcp())));
        let json = serde_json::to_value(&approval).unwrap();
        assert_eq!(json["mcp"]["server"], "docs");
        assert_eq!(json["mcp"]["tool"], "search");
        assert!(json.get("shell").is_none());
        assert_eq!(
            serde_json::from_value::<ApprovalRequest>(json).unwrap(),
            approval
        );
    }

    #[test]
    fn both_subject_keys_are_rejected() {
        let mut json =
            serde_json::to_value(request(ApprovalSubject::Mcp(Box::new(mcp())))).unwrap();
        json["shell"] = serde_json::json!({"command": "ls", "offer": []});
        assert!(serde_json::from_value::<ApprovalRequest>(json).is_err());
    }

    #[test]
    fn an_mcp_server_name_that_is_not_valid_is_rejected_on_load() {
        let mut json =
            serde_json::to_value(request(ApprovalSubject::Mcp(Box::new(mcp())))).unwrap();
        json["mcp"]["server"] = serde_json::json!("a__b");
        assert!(serde_json::from_value::<ApprovalRequest>(json).is_err());
    }

    #[test]
    fn a_justification_round_trips_as_a_plain_string_and_an_old_line_still_loads() {
        let unsandboxed = ShellApproval {
            command: "cargo fetch".into(),
            offer: Vec::new(),
            justification: Some(Box::new("needs network".to_owned().try_into().unwrap())),
        };
        let json = serde_json::to_value(&unsandboxed).unwrap();
        assert_eq!(json["justification"], serde_json::json!("needs network"));
        assert_eq!(
            serde_json::from_value::<ShellApproval>(json).unwrap(),
            unsandboxed
        );

        let ordinary = ShellApproval {
            justification: None,
            ..unsandboxed
        };
        let json = serde_json::to_value(&ordinary).unwrap();
        assert!(json.get("justification").is_none());
        let old = serde_json::json!({"command": "cargo fetch", "offer": []});
        assert_eq!(
            serde_json::from_value::<ShellApproval>(old).unwrap(),
            ordinary
        );
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn tool_progress_round_trips() {
        for progress in [
            ToolProgress {
                started_at: None,
                text: "running".into(),
                data: None,
            },
            ToolProgress {
                started_at: None,
                text: "50%".into(),
                data: Some(Box::new(serde_json::json!({"done": [1, 2]}))),
            },
            ToolProgress {
                started_at: chrono::DateTime::from_timestamp(1_700_000_000, 0),
                text: String::new(),
                data: None,
            },
        ] {
            let wire = serde_json::to_string(&progress).unwrap();
            assert_eq!(
                serde_json::from_str::<ToolProgress>(&wire).unwrap(),
                progress
            );
        }
    }

    #[test]
    fn tool_progress_without_a_start_time_still_decodes() {
        let progress = serde_json::from_str::<ToolProgress>(r#"{"text":"x","data":null}"#).unwrap();
        assert_eq!(progress.started_at, None);
        assert!(
            !serde_json::to_string(&progress)
                .unwrap()
                .contains("started_at")
        );
    }

    #[test]
    fn tool_progress_without_text_is_rejected() {
        assert!(serde_json::from_str::<ToolProgress>(r#"{"data":null}"#).is_err());
    }
}
