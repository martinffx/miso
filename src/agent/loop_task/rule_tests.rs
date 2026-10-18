//! Shell Permission Rule handling at the loop boundary: the unscoped rule commands, the live
//! handle's resync on session activation, and the persist-then-swap write path.
use super::harness::{ChannelProvider, LoopHarness};
use super::root_subagent_tests::{ChildProvider, RootProvider};
use super::root_subagents::root_scoped_command;
use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::shell_permissions::{
    LoopRules, MAX_SESSION_PERMISSION_RULES, PermissionRule, ShellPermissions, ShellRules,
};
use crate::project::Project;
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
fn offered(event: &AgentEvent) -> Option<Vec<Offered>> {
    let AgentEvent::SessionSnapshot(session) = event else {
        return None;
    };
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
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut runtime, session_view) =
        LiveSession::start(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let stored: Vec<_> = stored.iter().map(|text| rule(text)).collect();
    session.add_shell_rules(&stored).unwrap();
    runtime.persist(&session).unwrap();
    let id = session.id();
    (dir, store, id)
}

fn snapshot_with_rules(count: usize) -> impl FnMut(&AgentEvent) -> bool {
    move |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.shell_rules().iter().count() == count)
}

// --- T13: the unscoped rule commands -------------------------------------------------------

#[test]
fn session_rule_commands_are_not_wrapped_by_root_scoping() {
    let root = uuid::Uuid::new_v4();
    for command in [
        Command::AddSessionShellRules(vec![rule("make *")]),
        Command::RemoveSessionShellRule(rule("make *")),
    ] {
        // Scoping only carries cancel and approval commands, so a rule command routed through a
        // `SessionCommand` wrapper is dropped rather than applied to some other session.
        assert_eq!(root_scoped_command(root, root, command.clone()), None);
        assert_eq!(
            root_scoped_command(root, uuid::Uuid::new_v4(), command),
            None
        );
    }
}

#[tokio::test]
async fn children_reject_session_rule_commands() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        permissions.clone(),
    );

    child.send(Command::AddSessionShellRules(vec![rule("just *")]));
    child.send(Command::RemoveSessionShellRule(rule("make *")));
    child.send(Command::Shutdown);
    let finished = child.finish().await.expect("child loop ends cleanly");

    assert!(
        finished.shell_rules().is_empty(),
        "a child never stores rules"
    );
    assert!(child.record(child.id).await.shell_rules().is_empty());
    assert!(
        permits(&permissions, &["make", "all"]),
        "live rules are untouched"
    );
    assert!(!permits(&permissions, &["just", "build"]));
    drop(writer);
}

// --- T14: resyncing the live handle ----------------------------------------------------------

#[tokio::test]
async fn resumed_session_rules_are_live_before_first_call() {
    let (dir, store, id) = seeded_store(&["make *"]);
    // A handle built without the stored rules, as if it had gone stale.
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    assert!(!permits(&permissions, &["make", "all"]));
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );

    // Any command that produces a snapshot proves the loop is running past activation.
    harness.send(Command::SetModel("probe".into()));
    harness
        .events_until(|event| matches!(event, AgentEvent::SessionSnapshot(_)))
        .await;
    assert!(permits(&permissions, &["make", "all"]));
}

#[tokio::test]
async fn new_session_clears_live_session_rules() {
    let (dir, store, id) = seeded_store(&["make *"]);
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SetModel("probe".into()));
    harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    let fresh = harness
        .events_until(
            |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.id() != id),
        )
        .await;
    let AgentEvent::SessionSnapshot(fresh) = fresh else {
        unreachable!()
    };
    assert!(fresh.shell_rules().is_empty());
    assert!(
        !permits(&permissions, &["make", "all"]),
        "rules from the previous session must not leak into the new one"
    );
}

#[tokio::test]
async fn child_loop_never_overwrites_live_rules() {
    let (permissions, _writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        permissions.clone(),
    );
    // The child's own session has no rules; starting it must not clear the root's live rules.
    child.send(Command::SetModel("probe".into()));
    child
        .events_until(|event| matches!(event, AgentEvent::SessionSnapshot(_)))
        .await;
    assert!(permits(&permissions, &["make", "all"]));
    child.send(Command::Shutdown);
    child.finish().await.unwrap();
    assert!(permits(&permissions, &["make", "all"]));
}

// --- T15: the write path ----------------------------------------------------------------------

#[tokio::test]
async fn add_rules_persists_and_permits_next_call() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    assert!(!permits(&permissions, &["make", "all"]));

    harness.send(Command::AddSessionShellRules(vec![
        rule("make *"),
        rule("make  *"),
    ]));
    harness.events_until(snapshot_with_rules(1)).await;

    assert!(permits(&permissions, &["make", "all"]));
    let stored = harness.record(harness.id).await;
    let texts: Vec<_> = stored
        .shell_rules()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        texts,
        ["make *"],
        "the durable record carries the deduplicated rule"
    );

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness.events_until(snapshot_with_rules(0)).await;
    assert!(!permits(&permissions, &["make", "all"]));
    assert!(harness.record(harness.id).await.shell_rules().is_empty());
}

#[tokio::test]
async fn removing_an_absent_rule_changes_nothing() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), rules(&["make *"]));
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;

    harness.send(Command::RemoveSessionShellRule(rule("make")));
    // The no-op sends no snapshot; a following change proves the loop is still serving commands.
    harness.send(Command::AddSessionShellRules(vec![rule("just *")]));
    harness.events_until(snapshot_with_rules(2)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert!(permits(&permissions, &["just", "build"]));
}

#[tokio::test]
async fn over_bound_add_reports_error_and_keeps_loop_running() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    let too_many: Vec<_> = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();

    harness.send(Command::AddSessionShellRules(too_many));
    let error = harness
        .events_until(|event| matches!(event, AgentEvent::Error(_)))
        .await;
    let AgentEvent::Error(error) = error else {
        unreachable!()
    };
    assert!(error.to_string().contains("permission rules"), "{error}");
    assert!(!permits(&permissions, &["cmd0"]));

    // The loop is still serving commands, and nothing was stored.
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        1
    );
}

#[tokio::test]
async fn failed_persist_leaves_rules_unchanged() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;

    // Break persistence: replace the session's directory with a regular file.
    let directory = harness
        .store
        .session_path(harness.id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    std::fs::rename(&directory, &backup).unwrap();
    std::fs::write(&directory, "block persistence").unwrap();

    harness.send(Command::AddSessionShellRules(vec![rule("just *")]));
    harness
        .events_until(|event| matches!(event, AgentEvent::Error(_)))
        .await;
    assert!(permits(&permissions, &["make", "all"]));
    assert!(
        !permits(&permissions, &["just", "build"]),
        "a rule that could not be stored must not be live"
    );

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness
        .events_until(|event| matches!(event, AgentEvent::Error(_)))
        .await;
    assert!(
        permits(&permissions, &["make", "all"]),
        "a removal that could not be stored must not take effect"
    );

    // Persistence recovers and the loop carries on.
    std::fs::remove_file(&directory).unwrap();
    std::fs::rename(&backup, &directory).unwrap();
    harness.send(Command::AddSessionShellRules(vec![rule("just *")]));
    harness.events_until(snapshot_with_rules(2)).await;
    assert!(permits(&permissions, &["just", "build"]));
}

#[tokio::test]
async fn add_and_remove_session_rule_while_streaming() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("hello").into(),
    });
    // The provider call is open and nothing has been streamed: the loop is mid-stream.
    let _stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");

    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        1
    );

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness.events_until(snapshot_with_rules(0)).await;
    assert!(!permits(&permissions, &["make", "all"]));

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

// --- T16: "don't ask again" from a child's approval ---------------------------------------------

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
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("delegate").into(),
    });
    let (child, _, _) = tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
        .await
        .expect("the child launches")
        .expect("launch notice");
    (harness, permissions, child)
}

#[tokio::test]
async fn child_add_rules_persist_to_root_record_not_child() {
    let (mut harness, permissions, child) = root_with_running_child().await;

    // The unscoped add the UI sends when "don't ask again" is chosen on the child's approval.
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;

    assert!(permits(&permissions, &["make", "all"]));
    let root_record = harness.record(harness.id).await;
    assert_eq!(root_record.shell_rules().iter().count(), 1);
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(
        child_record.shell_rules().is_empty(),
        "a delegated record never carries rules"
    );
    child_record.assert_round_trips_for_test();

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn child_approval_still_routes_after_rules_added() {
    let (mut harness, _permissions, child) = root_with_running_child().await;
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;

    // The ordinary owner-scoped approval still reaches the child. This child has no paused
    // call, so it answers with its own error, which proves the command was delivered to it.
    harness.send(Command::SessionCommand {
        session_id: child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: uuid::Uuid::new_v4(),
            decision: Decision::Approve { note: None },
        }),
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionEvent { session_id, event, .. }
                if *session_id == child
                    && matches!(**event, AgentEvent::DecisionRejected { .. }))
        })
        .await;

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn a_decision_for_an_unknown_child_is_rejected_with_a_wrapped_event() {
    let (mut harness, _permissions, _child) = root_with_running_child().await;
    let unknown_child = uuid::Uuid::new_v4();
    let call = uuid::Uuid::new_v4();
    harness.send(Command::SessionCommand {
        session_id: unknown_child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: call,
            decision: Decision::Deny { note: None },
        }),
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionEvent { session_id, event, .. }
                if *session_id == unknown_child
                    && matches!(**event, AgentEvent::DecisionRejected {
                        tool_item_id,
                        reason: DecisionRejection::NotWaiting,
                    } if tool_item_id == call))
        })
        .await;

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

// --- T18: re-checking waiting approvals when the rules change -----------------------------------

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
        context
            .permission(GateRequest {
                approval: Some(ApprovalRequest {
                    shell: (self.definition.name == "shell").then(|| ShellApproval {
                        command: command.clone(),
                        offer: self.offer.clone(),
                    }),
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

struct Waiting {
    harness: LoopHarness,
    permissions: ShellPermissions,
    stream: StreamHandle,
    shell_ran: Arc<Mutex<Vec<String>>>,
    other_ran: Arc<Mutex<Vec<String>>>,
}

/// A root loop whose model has issued `calls` and finished its response, so every call is
/// waiting for a decision. `calls` are `(tool name, command)`.
async fn waiting_on(calls: &[(&str, &str)], stream_done: bool) -> Waiting {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let (shell, shell_ran) = GatedTool::new("shell");
    let (other, other_ran) = GatedTool::new("fetch");
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![shell as Arc<dyn Tool>, other as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");
    call_events(&stream, calls);
    if stream_done {
        done(&stream);
        harness
            .events_until(|event| {
                offered(event).is_some_and(|waiting| waiting.len() == calls.len())
            })
            .await;
    }
    Waiting {
        harness,
        permissions,
        stream,
        shell_ran,
        other_ran,
    }
}

/// Every gated call of the latest response a snapshot shows, with the command and where its
/// decision stands. A call approved by a rule counts as `Approved` even once it started.
fn decisions(event: &AgentEvent) -> Option<Vec<(String, ApprovalDecision)>> {
    let AgentEvent::SessionSnapshot(session) = event else {
        return None;
    };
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

#[tokio::test]
async fn rule_change_auto_approves_own_awaiting_siblings() {
    let mut waiting = waiting_on(
        &[
            ("shell", "make build"),
            ("shell", "just test"),
            ("shell", "rm -rf x"),
        ],
        true,
    )
    .await;

    waiting.harness.send(Command::AddSessionShellRules(vec![
        rule("make *"),
        rule("just *"),
    ]));
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| {
                calls
                    .iter()
                    .filter(|(_, d)| *d == ApprovalDecision::Approved)
                    .count()
                    == 2
            })
        })
        .await;
    assert_eq!(
        decisions(&event).unwrap(),
        [
            ("make build".to_owned(), ApprovalDecision::Approved),
            ("just test".to_owned(), ApprovalDecision::Approved),
            ("rm -rf x".to_owned(), ApprovalDecision::Awaiting),
        ]
    );
    assert!(permits(&waiting.permissions, &["make", "build"]));
}

#[tokio::test]
async fn rule_change_does_not_approve_a_call_that_leaves_the_workspace() {
    // Both calls match `touch *`, but only the first stays inside the workspace.
    let mut waiting = waiting_on(
        &[
            ("shell", "touch notes.txt"),
            ("shell", "touch /etc/notes.txt"),
        ],
        true,
    )
    .await;
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("touch *")]));
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Approved)
        })
        .await;
    assert_eq!(
        decisions(&event).unwrap(),
        [
            ("touch notes.txt".to_owned(), ApprovalDecision::Approved),
            (
                "touch /etc/notes.txt".to_owned(),
                ApprovalDecision::Awaiting
            ),
        ]
    );
}

#[tokio::test]
async fn auto_approval_starts_the_call_while_siblings_keep_waiting() {
    let mut waiting = waiting_on(&[("shell", "make build"), ("shell", "rm -rf x")], true).await;
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("make *")]));

    // The rule approves the first call, which starts at once.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while waiting.shell_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a rule-approved call starts without any further command");
    assert_eq!(*waiting.shell_ran.lock().unwrap(), ["make build"]);

    // The remaining call still waits for a decision of its own.
    let event = waiting
        .harness
        .events_until(|event| {
            offered(event).is_some_and(|calls| {
                calls.len() == 1 && calls[0].request.details["command"] == "rm -rf x"
            })
        })
        .await;
    let rm_id = offered(&event).unwrap()[0].tool_item_id;
    waiting.harness.send(Command::ToolApproval {
        tool_item_id: rm_id,
        decision: Decision::Deny { note: None },
    });
    waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| calls[1].1 == ApprovalDecision::Denied)
        })
        .await;
    assert_eq!(*waiting.shell_ran.lock().unwrap(), ["make build"]);
}

#[tokio::test]
async fn a_stale_denial_after_a_rule_approved_the_call_changes_nothing() {
    let mut waiting = waiting_on(&[("shell", "make build")], true).await;
    let saved = waiting.harness.record(waiting.harness.id).await;
    let id = saved.awaiting_approvals()[0].id();
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("make *")]));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while waiting.shell_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rule-approved call starts");

    // The user's denial arrives after the rule already approved and started the call.
    waiting.harness.send(Command::ToolApproval {
        tool_item_id: id,
        decision: Decision::Deny { note: None },
    });
    // Commands are handled in order: the snapshot for this one comes after the denial's.
    waiting.harness.send(Command::SetModel("probe".into()));
    let event = waiting
        .harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(session)
                if session.settings().model == "probe".into())
        })
        .await;
    let AgentEvent::SessionSnapshot(session) = event else {
        unreachable!()
    };
    assert_ne!(session.tool_item_status(id), Some(ToolItemStatus::Denied));
    assert_eq!(*waiting.shell_ran.lock().unwrap(), ["make build"]);
}

#[tokio::test]
async fn non_shell_approvals_are_never_auto_approved() {
    let mut waiting = waiting_on(&[("fetch", "make build"), ("shell", "make build")], true).await;
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("make *")]));
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| calls[1].1 == ApprovalDecision::Approved)
        })
        .await;
    // The `fetch` call carries the same command text but is not a shell call.
    assert_eq!(decisions(&event).unwrap()[0].1, ApprovalDecision::Awaiting);
    assert!(waiting.other_ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn change_during_stream_applies_after_stream() {
    let mut waiting = waiting_on(&[("shell", "make build")], false).await;
    // The response is still streaming: the rule is stored and live, but approvals are not
    // accepted yet.
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("make *")]));
    waiting.harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&waiting.permissions, &["make", "build"]));
    assert!(waiting.shell_ran.lock().unwrap().is_empty());

    done(&waiting.stream);
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Approved)
        })
        .await;
    assert_eq!(
        decisions(&event).unwrap(),
        [("make build".to_owned(), ApprovalDecision::Approved)]
    );
    // A rule added while streaming started nothing then; it applies once the response is done.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while waiting.shell_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rule-approved call starts once the response is complete");
}

#[tokio::test]
async fn dropped_writer_does_not_busy_loop() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );

    // The watch reports a change once, then the dropped writer disables it for good.
    let mut watch = RuleWatch::new(Some(&permissions));
    assert!(watch.is_active());
    drop(writer);
    assert!(!watch.changed().await);
    assert!(!watch.is_active());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), watch.changed())
            .await
            .is_err(),
        "a disabled watch must stay pending instead of returning immediately"
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            RuleWatch::new(None).changed()
        )
        .await
        .is_err()
    );

    // A loop that reads the dead handle keeps serving commands.
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        permissions,
    );
    child.send(Command::SetModel("probe".into()));
    child
        .events_until(|event| matches!(event, AgentEvent::SessionSnapshot(_)))
        .await;
    child.send(Command::Shutdown);
    child.finish().await.unwrap();
}

// --- T23: a response mixing permitted and prompted shell calls, through the real shell tool -----------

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

/// A root loop running the production shell tool against a scratch workspace, with the default
/// rules, and a model that has just issued `commands` as one response.
async fn real_shell_calls(commands: &[&str]) -> (LoopHarness, tempfile::TempDir, StreamHandle) {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let shell = crate::agent::tools::shell::ShellTool::with_permissions(
        workspace.path().to_path_buf(),
        "/bin/sh".into(),
        &ToolLimits::default(),
        permissions.clone(),
    );
    let (provider, mut streams) = inert();
    let harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![Arc::new(shell) as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");
    let calls: Vec<_> = commands.iter().map(|command| ("shell", *command)).collect();
    call_events(&stream, &calls);
    done(&stream);
    (harness, workspace, stream)
}

#[tokio::test]
async fn permitted_and_prompted_calls_are_offered_separately_without_blocking() {
    let (mut harness, workspace, _stream) =
        real_shell_calls(&["echo permitted", "cargo publish"]).await;

    // The user is only ever offered the prompted call.
    let event = harness.events_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    assert_eq!(waiting.len(), 1, "only the prompted call is offered");
    assert_eq!(waiting[0].request.details["command"], "cargo publish");
    assert_eq!(
        waiting[0]
            .request
            .shell
            .as_ref()
            .map(|shell| shell.offer.clone()),
        Some(vec![rule("cargo publish")])
    );

    // The permitted call ran, and finished, while the prompted one is still undecided.
    let event = harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(session)
                if shell_status(session, "echo permitted") == Some(ToolItemStatus::Completed)
                    && shell_status(session, "cargo publish") == Some(ToolItemStatus::AwaitingApproval))
        })
        .await;
    let AgentEvent::SessionSnapshot(snapshot) = event else {
        unreachable!()
    };
    let permitted = shell_item(&snapshot, "echo permitted").unwrap();
    let permitted_output = permitted
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .clone()
        .unwrap();
    assert_eq!(permitted_output["stdout"], "permitted\n");

    // Denying the prompted call leaves the permitted result intact, and nothing was published.
    harness.send(Command::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    let event = harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(session)
                if shell_status(session, "cargo publish") == Some(ToolItemStatus::Denied))
        })
        .await;
    let AgentEvent::SessionSnapshot(after) = event else {
        unreachable!()
    };
    assert_eq!(
        shell_status(&after, "echo permitted"),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(
        shell_item(&after, "echo permitted")
            .unwrap()
            .result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .clone()
            .unwrap()["stdout"],
        "permitted\n"
    );
    assert!(
        workspace.path().read_dir().unwrap().next().is_none(),
        "nothing was run in the workspace"
    );

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn one_unmatched_segment_prompts_whole_call() {
    let (mut harness, workspace, _stream) = real_shell_calls(&["git status; rm -rf x"]).await;

    let event = harness.events_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    // `git status` alone is a Default rule, but the call as a whole is not covered.
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        waiting[0].request.details["command"],
        "git status; rm -rf x"
    );
    // Only the unmatched segment is offered, never the matched one.
    assert_eq!(
        waiting[0]
            .request
            .shell
            .as_ref()
            .map(|shell| shell.offer.clone()),
        Some(vec![rule("rm -rf x")])
    );

    harness.send(Command::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionSnapshot(session)
                if shell_status(session, "git status; rm -rf x") == Some(ToolItemStatus::Denied))
        })
        .await;
    assert!(workspace.path().read_dir().unwrap().next().is_none());

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

// --- T24: rules shared between a root and its children ----------------------------------------------

fn real_shell(workspace: &std::path::Path, permissions: &ShellPermissions) -> Arc<dyn Tool> {
    Arc::new(crate::agent::tools::shell::ShellTool::with_permissions(
        workspace.to_path_buf(),
        "/bin/sh".into(),
        &ToolLimits::default(),
        permissions.clone(),
    ))
}

/// A child loop reading `permissions`, running the production shell tool in `workspace`, and the
/// handle to drive its model response.
async fn child_with_real_shell(
    workspace: &std::path::Path,
    permissions: &ShellPermissions,
) -> (LoopHarness, StreamHandle) {
    let (provider, mut streams) = inert();
    let child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        vec![real_shell(workspace, permissions)],
        ToolLimits::default(),
        permissions.clone(),
    );
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("the child's provider call starts")
        .expect("stream handle");
    (child, stream)
}

fn is_completed(session: &Session, command: &str) -> bool {
    shell_status(session, command) == Some(ToolItemStatus::Completed)
}

#[tokio::test]
async fn child_inherits_root_rules_live() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (mut child, stream) = child_with_real_shell(workspace.path(), &permissions).await;

    // The rule is added after the child is already running, by the root.
    writer.replace(
        ShellRules::default()
            .with_added(&[rule("touch *")])
            .unwrap(),
    );
    call_events(&stream, &[("shell", "touch made_by_child")]);
    done(&stream);

    let mut prompted = false;
    child
        .events_until(|event| {
            prompted |= offered(event).is_some();
            matches!(event, AgentEvent::SessionSnapshot(session) if is_completed(session, "touch made_by_child"))
        })
        .await;
    assert!(!prompted, "a call covered by a root rule must not ask");
    assert!(workspace.path().join("made_by_child").exists());
    assert!(
        child.record(child.id).await.shell_rules().is_empty(),
        "the child record carries no rules"
    );

    // The assignment is complete, so the child ends on its own.
    child.finish().await.unwrap();
}

#[tokio::test]
async fn child_remember_scopes_to_root() {
    let (mut harness, permissions, child) = root_with_running_child().await;

    // "Don't ask again" on the child's approval: the unscoped add reaches the root.
    harness.send(Command::AddSessionShellRules(vec![rule("touch *")]));
    harness.events_until(snapshot_with_rules(1)).await;

    // The rule is in the reloaded root record, not the child's, and the root's own next
    // matching command is now permitted.
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["touch *"]
    );
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(child_record.shell_rules().is_empty());
    assert!(permits(&permissions, &["touch", "next"]));

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn rule_change_auto_approves_across_sessions() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );

    // A root loop and a child loop, each with its own call waiting on `cargo test`.
    let (root_tool, root_ran) = GatedTool::new("shell");
    let (root_provider, mut root_streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        root_provider,
        Arc::new(inert().0),
        vec![root_tool as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let root_stream = root_streams.recv().await.expect("root stream");
    call_events(&root_stream, &[("shell", "cargo test")]);
    done(&root_stream);

    let (child_tool, child_ran) = GatedTool::new("shell");
    let (child_provider, mut child_streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        child_provider,
        vec![child_tool as Arc<dyn Tool>],
        ToolLimits::default(),
        permissions.clone(),
    );
    let child_stream = child_streams.recv().await.expect("child stream");
    call_events(&child_stream, &[("shell", "cargo test")]);
    done(&child_stream);

    for harness in [&mut root, &mut child] {
        harness
            .events_until(|event| {
                decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Awaiting)
            })
            .await;
    }

    // Remembering in the root flips the child's waiting call too, and each session's
    // rule-approved call starts on its own.
    root.send(Command::AddSessionShellRules(vec![rule("cargo test *")]));
    for harness in [&mut root, &mut child] {
        harness
            .events_until(|event| {
                // A rule's approval is not a user's decision, so nothing is ever rejected.
                assert!(
                    !matches!(event, AgentEvent::DecisionRejected { .. }),
                    "{event:?}"
                );
                decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Approved)
            })
            .await;
    }
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while child_ran.lock().unwrap().is_empty() || root_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both sessions' approved calls start");
    assert!(child.record(child.id).await.shell_rules().is_empty());
}

#[tokio::test]
async fn session_rule_removal_reaches_running_child() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (root_provider, _root_streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        root_provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Command::AddSessionShellRules(vec![rule("touch *")]));
    root.events_until(snapshot_with_rules(1)).await;
    let (mut child, stream) = child_with_real_shell(workspace.path(), &permissions).await;

    // The user removes the rule in /permissions while the child is already running.
    root.send(Command::RemoveSessionShellRule(rule("touch *")));
    root.events_until(snapshot_with_rules(0)).await;

    // The child's very next call is no longer covered, so it asks.
    call_events(&stream, &[("shell", "touch made_after_removal")]);
    done(&stream);
    let event = child.events_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    assert!(!workspace.path().join("made_after_removal").exists());

    child.send(Command::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    child.send(Command::Shutdown);
    child.finish().await.unwrap();
}

#[tokio::test]
async fn new_session_isolates_rules() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![real_shell(workspace.path(), &permissions)],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Command::AddSessionShellRules(vec![rule("touch *")]));
    root.events_until(snapshot_with_rules(1)).await;
    let first = root.id;

    root.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    root.events_until(
        |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.id() != first),
    )
    .await;

    // A call in the new session is not covered by the old session's rule.
    root.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts in the new session")
        .expect("stream handle");
    call_events(&stream, &[("shell", "touch made_in_new_session")]);
    done(&stream);
    let event = root.events_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    assert!(!workspace.path().join("made_in_new_session").exists());
    assert!(!permits(&permissions, &["touch", "anything"]));

    root.send(Command::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    root.send(Command::Shutdown);
    root.finish().await.unwrap();
}

// --- Decision::Remember on the root session -------------------------------------------------

/// A root loop whose `shell` calls wait for approval and offer `offer`, with two calls waiting.
async fn root_with_two_waiting_calls(
    offer: &[&str],
) -> (
    LoopHarness,
    Vec<ItemId>,
    Arc<Mutex<Vec<String>>>,
    ShellPermissions,
) {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (tool, ran) = GatedTool::offering("shell", offer);
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![tool as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = streams.recv().await.expect("root stream");
    call_events(
        &stream,
        &[("shell", "cargo publish a"), ("shell", "cargo publish b")],
    );
    done(&stream);
    let event = harness
        .events_until(|event| offered(event).is_some_and(|calls| calls.len() == 2))
        .await;
    let ids = offered(&event)
        .unwrap()
        .into_iter()
        .map(|call| call.tool_item_id)
        .collect();
    (harness, ids, ran, permissions)
}

/// Whether the call was cleared by a rule (`Auto`) or by the user, read from the session record.
fn cleared_by_rule(session: &Session, id: ItemId) -> bool {
    let tool = session.provider_tool_item(id).unwrap();
    serde_json::to_string(tool).unwrap().contains("\"Auto\"")
}

#[tokio::test]
async fn remember_approves_manually_with_the_note_stores_the_rules_and_covers_the_next_call() {
    let (mut harness, ids, ran, permissions) =
        root_with_two_waiting_calls(&["cargo publish *"]).await;
    let note = ApprovalNote::parse("fine").unwrap();

    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Remember {
            note: Some(note.clone()),
        },
    });
    let event = harness
        .events_until(|event| {
            assert!(
                !matches!(event, AgentEvent::DecisionRejected { .. }),
                "{event:?}"
            );
            decisions(event).is_some_and(|calls| {
                calls
                    .iter()
                    .all(|(_, decision)| *decision == ApprovalDecision::Approved)
            })
        })
        .await;
    let AgentEvent::SessionSnapshot(session) = event else {
        unreachable!()
    };

    // The user's own call is Manual with the note; the covered call was cleared by the rule.
    assert!(!cleared_by_rule(&session, ids[0]));
    let record = serde_json::to_string(session.provider_tool_item(ids[0]).unwrap()).unwrap();
    assert!(
        record.contains("Manual") && record.contains(note.as_str()),
        "{record}"
    );
    assert!(cleared_by_rule(&session, ids[1]));
    assert_eq!(
        session
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["cargo publish *"]
    );
    assert!(permits(&permissions, &["cargo", "publish", "elsewhere"]));
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["cargo publish *"]
    );
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while ran.lock().unwrap().len() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both calls start");

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn remember_on_a_call_that_offers_no_rules_is_rejected_and_the_call_keeps_waiting() {
    let (mut harness, ids, _ran, permissions) = root_with_two_waiting_calls(&[]).await;

    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Remember { note: None },
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::DecisionRejected {
                tool_item_id,
                reason: DecisionRejection::RulesRefused,
            } if *tool_item_id == ids[0])
        })
        .await;
    assert!(!permits(&permissions, &["cargo", "publish", "a"]));

    // Still waiting: a plain approval is accepted afterwards.
    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Approve { note: None },
    });
    harness
        .events_until(|event| {
            decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Approved)
        })
        .await;
    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn remember_past_the_rule_limit_is_rejected_and_the_call_keeps_waiting() {
    let (mut harness, ids, _ran, _permissions) =
        root_with_two_waiting_calls(&["cargo publish *"]).await;
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();
    harness.send(Command::AddSessionShellRules(full));
    harness
        .events_until(snapshot_with_rules(MAX_SESSION_PERMISSION_RULES))
        .await;

    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Remember { note: None },
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::DecisionRejected {
                tool_item_id,
                reason: DecisionRejection::RulesRefused,
            } if *tool_item_id == ids[0])
        })
        .await;
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        MAX_SESSION_PERMISSION_RULES
    );

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

// --- Decision::Remember on a child session --------------------------------------------------

/// A child provider whose single response is one gated `shell` call.
struct GatedCallProvider;

impl Provider for GatedCallProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "child-item".into(),
                call_id: "child-call".into(),
                name: "shell".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "child-item".into(),
                arguments: serde_json::json!({"command": "cargo publish child"}).to_string(),
            },
            ProviderEvent::Done {
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

/// A root that delegates to a child whose `cargo publish child` call waits for approval.
async fn root_with_child_awaiting_approval() -> (LoopHarness, uuid::Uuid, ItemId) {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (tool, _ran) = GatedTool::offering("shell", &["cargo publish *"]);
    let mut harness = LoopHarness::root_with_rules(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(GatedCallProvider),
        vec![tool as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("delegate").into(),
    });
    let event = harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionEvent { event, .. }
                if offered(event).is_some_and(|calls| !calls.is_empty()))
        })
        .await;
    let AgentEvent::SessionEvent {
        session_id, event, ..
    } = event
    else {
        unreachable!()
    };
    let item = offered(&event).unwrap()[0].tool_item_id;
    (harness, session_id, item)
}

/// Fails if the event, or the event it wraps, is the root-only rules request.
fn assert_not_remember_rules(event: &AgentEvent) {
    let inner = match event {
        AgentEvent::SessionEvent { event, .. } => event,
        other => other,
    };
    assert!(
        !matches!(inner, AgentEvent::RememberRules(_)),
        "RememberRules must not reach the UI: {event:?}"
    );
}

#[tokio::test]
async fn child_remember_approves_manually_and_the_root_stores_the_rules() {
    let (mut harness, child, item) = root_with_child_awaiting_approval().await;
    let note = ApprovalNote::parse("fine").unwrap();

    harness.send(Command::SessionCommand {
        session_id: child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: item,
            decision: Decision::Remember {
                note: Some(note.clone()),
            },
        }),
    });

    // The child's snapshot and the root's rules can arrive in either order.
    let mut child_approved_manually = false;
    let mut root_rules = false;
    harness
        .events_until(|event| {
            assert_not_remember_rules(event);
            assert!(
                !matches!(
                    event,
                    AgentEvent::DecisionRejected { .. } | AgentEvent::Error(_)
                ),
                "{event:?}"
            );
            match event {
                AgentEvent::SessionEvent {
                    event: inner,
                    session_id,
                    ..
                } if *session_id == child => {
                    if let AgentEvent::SessionSnapshot(session) = &**inner
                        && let Some(tool) = session.provider_tool_item(item)
                        && tool.status() != ToolItemStatus::AwaitingApproval
                    {
                        let record = serde_json::to_string(tool).unwrap();
                        assert!(!record.contains("\"Auto\""), "{record}");
                        assert!(
                            record.contains("Manual") && record.contains(note.as_str()),
                            "{record}"
                        );
                        child_approved_manually = true;
                    }
                }
                AgentEvent::SessionSnapshot(session)
                    if session.shell_rules().iter().count() == 1 =>
                {
                    root_rules = true;
                }
                _ => {}
            }
            child_approved_manually && root_rules
        })
        .await;

    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["cargo publish *"]
    );
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(child_record.shell_rules().is_empty());

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

#[tokio::test]
async fn child_remember_with_a_full_root_reports_an_error_and_the_call_stays_approved() {
    let (mut harness, child, item) = root_with_child_awaiting_approval().await;
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();
    harness.send(Command::AddSessionShellRules(full));
    harness
        .events_until(snapshot_with_rules(MAX_SESSION_PERMISSION_RULES))
        .await;

    harness.send(Command::SessionCommand {
        session_id: child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: item,
            decision: Decision::Remember { note: None },
        }),
    });

    let mut error = false;
    let mut approved = false;
    harness
        .events_until(|event| {
            assert_not_remember_rules(event);
            match event {
                AgentEvent::Error(_) => error = true,
                AgentEvent::SessionEvent {
                    event: inner,
                    session_id,
                    ..
                } if *session_id == child => {
                    if let AgentEvent::SessionSnapshot(session) = &**inner
                        && session
                            .provider_tool_item(item)
                            .is_some_and(|tool| tool.status() != ToolItemStatus::AwaitingApproval)
                    {
                        approved = true;
                    }
                }
                _ => {}
            }
            error && approved
        })
        .await;
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        MAX_SESSION_PERMISSION_RULES
    );

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}
