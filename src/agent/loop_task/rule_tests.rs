//! Shell Permission Rule handling at the loop boundary: the unscoped rule commands, the live
//! handle's resync on session activation, and the persist-then-swap write path.
use super::harness::{ChannelProvider, LoopHarness};
use super::root_subagent_tests::{ChildProvider, RootProvider};
use super::root_subagents::root_scoped_command;
use super::*;
use crate::agent::protocol::ApprovalDecision;
use crate::agent::session_runtime::StartupSessionMode;
use crate::agent::shell_permissions::{
    LoopRules, MAX_SESSION_PERMISSION_RULES, PermissionRule, ShellPermissions, ShellRules,
};
use crate::agent::shell_segments::Segment;
use crate::project::Project;
use crate::session_store::SessionStore;
use crate::tool::{
    GateRequest, Tool, ToolApproval, ToolContext, ToolDefinition, ToolEligibility, ToolError,
    ToolOutput, ToolScope,
};
use std::sync::Mutex;

fn rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).unwrap()
}

fn rules(texts: &[&str]) -> ShellRules {
    ShellRules::try_from(texts.iter().map(|text| rule(text)).collect::<Vec<_>>()).unwrap()
}

fn permits(permissions: &ShellPermissions, command: &[&str]) -> bool {
    permissions.permits(&[Segment {
        words: command.iter().map(|word| (*word).to_owned()).collect(),
    }])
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
    let (permissions, writer) = ShellPermissions::new(config, session);
    let (provider, _streams) = inert();
    let harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::root(permissions.clone(), writer),
    );
    (harness, permissions)
}

/// A store holding a persisted root session that already carries `stored` rules.
fn seeded_store(stored: &[&str]) -> (tempfile::TempDir, SessionStore, uuid::Uuid) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut runtime, mut session) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let stored: Vec<_> = stored.iter().map(|text| rule(text)).collect();
    session.add_shell_rules(&stored).unwrap();
    runtime.persist(&session).unwrap();
    let id = session.id();
    (dir, store, id)
}

fn snapshot_with_rules(count: usize) -> impl FnMut(&AgentEvent) -> bool {
    move |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.shell_rules().len() == count)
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
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), rules(&["make *"]));
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        Some(permissions.clone()),
    );

    child.send(Command::AddSessionShellRules(vec![rule("just *")]));
    child.send(Command::RemoveSessionShellRule(rule("make *")));
    child.send(Command::Shutdown);
    let finished = child.finish().await.expect("child loop ends cleanly");

    assert!(
        finished.shell_rules().is_empty(),
        "a child never stores rules"
    );
    assert!(child.record(child.id).shell_rules().is_empty());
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
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), ShellRules::default());
    assert!(!permits(&permissions, &["make", "all"]));
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::root(permissions.clone(), writer),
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
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), rules(&["make *"]));
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::root(permissions.clone(), writer),
    );
    harness.send(Command::SetModel("probe".into()));
    harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));

    harness.send(Command::NewSession);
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
    let (permissions, _writer) = ShellPermissions::new(ShellRules::default(), rules(&["make *"]));
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        Some(permissions.clone()),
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
    let stored = harness.record(harness.id);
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
    assert!(harness.record(harness.id).shell_rules().is_empty());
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
    assert_eq!(harness.record(harness.id).shell_rules().len(), 1);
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
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), ShellRules::default());
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::root(permissions.clone(), writer),
    );
    harness.send(Command::Enqueue {
        submission_id: uuid::Uuid::new_v4(),
        message: UserMessage::new("hello"),
    });
    // The provider call is open and nothing has been streamed: the loop is mid-stream.
    let _stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");

    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.events_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert_eq!(harness.record(harness.id).shell_rules().len(), 1);

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness.events_until(snapshot_with_rules(0)).await;
    assert!(!permits(&permissions, &["make", "all"]));

    harness.send(Command::Shutdown);
    harness.finish().await.unwrap();
}

// --- T16: "don't ask again" from a child's approval ---------------------------------------------

/// A root loop whose model has just delegated to a running child, plus the child's id.
async fn root_with_running_child() -> (LoopHarness, ShellPermissions, uuid::Uuid) {
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), ShellRules::default());
    let (launched, mut launches) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_rules(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(ChildProvider(launched)),
        Vec::new(),
        LoopRules::root(permissions.clone(), writer),
    );
    harness.send(Command::Enqueue {
        submission_id: uuid::Uuid::new_v4(),
        message: UserMessage::new("delegate"),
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
    let root_record = harness.record(harness.id);
    assert_eq!(root_record.shell_rules().len(), 1);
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
            approved: true,
        }),
    });
    harness
        .events_until(|event| {
            matches!(event, AgentEvent::SessionEvent { session_id, event, .. }
                if *session_id == child && matches!(**event, AgentEvent::Error(_)))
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
}

impl GatedTool {
    fn new(name: &str) -> (Arc<Self>, Arc<Mutex<Vec<String>>>) {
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
                approval: Some(ToolApproval {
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
/// waiting in one approval batch. `calls` are `(tool name, command)`.
async fn waiting_on(calls: &[(&str, &str)], stream_done: bool) -> Waiting {
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), ShellRules::default());
    let (provider, mut streams) = inert();
    let (shell, shell_ran) = GatedTool::new("shell");
    let (other, other_ran) = GatedTool::new("fetch");
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![shell as Arc<dyn Tool>, other as Arc<dyn Tool>],
        LoopRules::root(permissions.clone(), writer),
    );
    harness.send(Command::Enqueue {
        submission_id: uuid::Uuid::new_v4(),
        message: UserMessage::new("go"),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");
    call_events(&stream, calls);
    if stream_done {
        done(&stream);
        harness
            .events_until(|event| matches!(event, AgentEvent::ApprovalBatch(Some(batch)) if batch.calls.len() == calls.len()))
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

fn decisions(event: &AgentEvent) -> Option<Vec<(String, ApprovalDecision)>> {
    let AgentEvent::ApprovalBatch(Some(batch)) = event else {
        return None;
    };
    Some(
        batch
            .calls
            .iter()
            .map(|call| {
                (
                    call.request.details["command"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    call.decision,
                )
            })
            .collect(),
    )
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
            decisions(event).is_some_and(|batch| {
                batch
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
    assert!(waiting.permissions.permits(&[Segment {
        words: vec!["make".into(), "build".into()]
    }]));
}

#[tokio::test]
async fn auto_approval_still_requires_execute() {
    let mut waiting = waiting_on(&[("shell", "make build"), ("shell", "rm -rf x")], true).await;
    waiting
        .harness
        .send(Command::AddSessionShellRules(vec![rule("make *")]));
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|batch| batch[0].1 == ApprovalDecision::Approved)
        })
        .await;
    let AgentEvent::ApprovalBatch(Some(batch)) = event else {
        unreachable!()
    };
    let rm_id = batch.calls[1].tool_item_id;

    // Approved is not started: nothing runs without an explicit execute.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(waiting.shell_ran.lock().unwrap().is_empty());

    // The remaining call is decided by hand, and only then does anything run.
    waiting.harness.send(Command::ToolApproval {
        tool_item_id: rm_id,
        approved: false,
    });
    waiting.harness.send(Command::ExecuteApprovedTools);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while waiting.shell_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("execute starts the approved call");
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
            decisions(event).is_some_and(|batch| batch[1].1 == ApprovalDecision::Approved)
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
    assert!(waiting.permissions.permits(&[Segment {
        words: vec!["make".into(), "build".into()]
    }]));

    done(&waiting.stream);
    let event = waiting
        .harness
        .events_until(|event| {
            decisions(event).is_some_and(|batch| batch[0].1 == ApprovalDecision::Approved)
        })
        .await;
    assert_eq!(
        decisions(&event).unwrap(),
        [("make build".to_owned(), ApprovalDecision::Approved)]
    );
    assert!(waiting.shell_ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn dropped_writer_does_not_busy_loop() {
    let (permissions, writer) = ShellPermissions::new(ShellRules::default(), ShellRules::default());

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
        Some(permissions),
    );
    child.send(Command::SetModel("probe".into()));
    child
        .events_until(|event| matches!(event, AgentEvent::SessionSnapshot(_)))
        .await;
    child.send(Command::Shutdown);
    child.finish().await.unwrap();
}
