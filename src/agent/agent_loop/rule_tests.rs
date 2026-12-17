//! Shell Permission Rule handling at the loop boundary: the unscoped rule commands, the live
//! handle's resync on session activation, and the write path.
use super::harness::{ChannelProvider, LoopHarness, seed};
use super::root_subagent_tests::{ChildProvider, RootProvider};
use super::tests::rejection_of;
use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::shell_permissions::Verdict;
use crate::agent::shell_permissions::{
    LoopRules, MAX_SESSION_PERMISSION_RULES, PermissionRule, ShellPermissions, ShellRules,
};
use crate::agent::types::ItemId;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::Turn;
use crate::agent::types::apply_decider;
use crate::project::Project;
use crate::provider::types::ProviderEvent;
use crate::session_store::SessionStore;
use crate::tool::{
    ApprovalRequest, GateRequest, ShellApproval, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use std::sync::Mutex;

/// What a snapshot shows of one gated call's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalDecision {
    Awaiting,
    Approved,
    Denied,
}

/// A call a snapshot offers for the user's decision.
struct Offered {
    tool_item_id: ItemId,
    request: ApprovalRequest,
}

/// The calls a snapshot offers for approval, once the response is complete.
fn offered(event: &Session) -> Option<Vec<Offered>> {
    let session = event;
    let calls: Vec<Offered> = session
        .awaiting_approvals()
        .into_iter()
        .filter_map(|tool| {
            Some(Offered {
                tool_item_id: tool.id(),
                request: tool.approval()?.clone(),
            })
        })
        .collect();
    (!calls.is_empty()).then_some(calls)
}

/// Whether the child's own Session has `item` settled past approval.
fn child_settled_call(child: &Session, item: ItemId) -> bool {
    child
        .provider_tool_item(item)
        .is_some_and(|tool| tool.status() != ToolItemStatus::AwaitingApproval)
}

fn rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).unwrap()
}

fn rules(texts: &[&str]) -> ShellRules {
    ShellRules::try_from(texts.iter().map(|text| rule(text)).collect::<Vec<_>>()).unwrap()
}

fn permits(permissions: &ShellPermissions, command: &[&str]) -> bool {
    permissions.evaluate(&command.join(" ")) == Verdict::Permitted
}

fn inert() -> (
    ChannelProvider,
    mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    (ChannelProvider(tx), rx)
}

/// A root loop with a live handle and its writer, and a clone of the handle for assertions.
fn root_with_rules(config: ShellRules, session: ShellRules) -> (LoopHarness, ShellPermissions) {
    let (permissions, writer) = ShellPermissions::new(
        config,
        session,
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    (harness, permissions)
}

/// A store holding a persisted root session that already carries `stored` rules.
fn seeded_store(stored: &[&str]) -> (tempfile::TempDir, SessionStore, uuid::Uuid) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = runtime.session().clone();
    let stored: Vec<_> = stored.iter().map(|text| rule(text)).collect();
    apply_decider(&mut session, |s| s.add_shell_rules(&stored)).unwrap();
    seed(&store, &session);
    let id = session.id();
    (dir, store, id)
}

fn snapshot_with_rules(count: usize) -> impl FnMut(&Session) -> bool {
    move |session| session.shell_rules().iter().count() == count
}

/// A root loop whose model has just delegated to a running child, plus the child's id.
async fn root_with_running_child() -> (LoopHarness, ShellPermissions, uuid::Uuid) {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (launched, mut launches) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_rules(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(ChildProvider(launched)),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("delegate").into(),
    });
    let (child, _, _) = tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
        .await
        .expect("the child launches")
        .expect("launch notice");
    (harness, permissions, child)
}

/// A stand-in for a tool whose calls need approval: it gates on the `command` argument it was
/// given (as the real shell tool does) and records what actually ran.
struct GatedTool {
    definition: ToolDefinition,
    executed: Arc<Mutex<Vec<String>>>,
    offer: Vec<PermissionRule>,
}

impl GatedTool {
    fn new(name: &str) -> (Arc<Self>, Arc<Mutex<Vec<String>>>) {
        Self::offering(name, &[])
    }

    /// A tool whose approval offers `offer` for "don't ask again".
    fn offering(name: &str, offer: &[&str]) -> (Arc<Self>, Arc<Mutex<Vec<String>>>) {
        let executed = Arc::new(Mutex::new(Vec::new()));
        let tool = Arc::new(Self {
            definition: ToolDefinition {
                name: name.into(),
                description: "test".into(),
                parameters: serde_json::json!({"type": "object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            executed: Arc::clone(&executed),
            offer: offer.iter().map(|text| rule(text)).collect(),
        });
        (tool, executed)
    }
}

#[async_trait::async_trait]
impl Tool for GatedTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let command = arguments["command"].as_str().unwrap_or_default().to_owned();
        // As the real shell tool does, a call carrying `unsandboxed` is an Unsandboxed Request:
        // user only, with no offer.
        let justification = arguments["unsandboxed"]
            .as_str()
            .map(|reason| Box::new(reason.to_owned().try_into().unwrap()));
        context
            .permission(GateRequest {
                approval: Some(ApprovalRequest {
                    subject: if self.definition.name == "shell" {
                        crate::tool::ApprovalSubject::Shell(ShellApproval {
                            command: command.clone(),
                            offer: if justification.is_some() {
                                Vec::new()
                            } else {
                                self.offer.clone()
                            },
                            justification,
                        })
                    } else {
                        crate::tool::ApprovalSubject::Other
                    },
                    title: "Run".into(),
                    details: serde_json::json!({"command": command}),
                }),
                ..GateRequest::new(arguments)
            })
            .await?;
        self.executed.lock().unwrap().push(command);
        Ok("ran".into())
    }
}

type StreamHandle = mpsc::UnboundedSender<ProviderEvent>;

fn call_events(stream: &StreamHandle, calls: &[(&str, &str)]) {
    for (index, (tool, command)) in calls.iter().enumerate() {
        stream
            .send(ProviderEvent::ToolCallStarted {
                item_id: format!("item-{index}"),
                call_id: format!("call-{index}"),
                name: (*tool).into(),
            })
            .unwrap();
        stream
            .send(ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("item-{index}"),
                arguments: serde_json::json!({ "command": command }).to_string(),
            })
            .unwrap();
    }
}

fn done(stream: &StreamHandle) {
    stream
        .send(ProviderEvent::Done {
            stop_reason: crate::provider::types::StopReason::EndTurn,
        })
        .unwrap();
}

/// Every gated call of the latest response a snapshot shows, with the command and where its
/// decision stands. A call approved by a rule counts as `Approved` even once it started.
fn decisions(event: &Session) -> Option<Vec<(String, ApprovalDecision)>> {
    let session = event;
    let turn = session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .rev()
        .find_map(Turn::as_assistant)?;
    if turn.status() == crate::agent::types::TurnStatus::Streaming {
        return None;
    }
    let calls: Vec<_> = turn
        .items()
        .iter()
        .filter_map(|item| match &**item {
            crate::agent::types::Item::Tool(tool) => {
                let approval = tool.approval()?;
                let decision = match tool.status() {
                    ToolItemStatus::AwaitingApproval => ApprovalDecision::Awaiting,
                    ToolItemStatus::Denied => ApprovalDecision::Denied,
                    _ => ApprovalDecision::Approved,
                };
                Some((
                    approval.details["command"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    decision,
                ))
            }
            _ => None,
        })
        .collect();
    (!calls.is_empty()).then_some(calls)
}

/// Whether any call for `command` in the Session has left the approval wait without being
/// denied, wherever its turn has got to.
fn call_was_approved(session: &Session, command: &str) -> bool {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .any(|item| match &**item {
            crate::agent::types::Item::Tool(tool) => {
                tool.approval()
                    .is_some_and(|approval| approval.details["command"] == command)
                    && !matches!(
                        tool.status(),
                        ToolItemStatus::AwaitingApproval | ToolItemStatus::Denied
                    )
            }
            _ => false,
        })
}

/// The status of the shell call whose command is `command`, from a snapshot.
fn shell_status(session: &Session, command: &str) -> Option<ToolItemStatus> {
    shell_item(session, command).map(crate::agent::types::ToolItem::status)
}

fn shell_item<'a>(
    session: &'a Session,
    command: &str,
) -> Option<&'a crate::agent::types::ToolItem> {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(turn) => turn.items().iter().find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool)
                    if tool.name() == "shell"
                        && tool
                            .canonical_arguments()
                            .is_some_and(|args| args["command"] == command) =>
                {
                    Some(tool)
                }
                _ => None,
            }),
            _ => None,
        })
}

mod child_session_rules;
mod mcp_calls;
mod mixed_shell_calls;
mod remember_decisions;
mod rule_commands_and_resync;
mod rule_writes;
mod shared_rules;
mod unsandboxed_requests;
mod waiting_approval_recheck;
mod yolo;
