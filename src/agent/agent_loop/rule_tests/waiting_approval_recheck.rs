use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::ToolItemStatus;

// --- T18: re-checking waiting approvals when the rules change -----------------------------------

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
    harness.send(Action::SubmitComposer {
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
            .session_until(|event| {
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

    waiting.harness.send(Action::AddSessionShellRules(vec![
        rule("make *"),
        rule("just *"),
    ]));
    let event = waiting
        .harness
        .session_until(|event| {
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
        .send(Action::AddSessionShellRules(vec![rule("touch *")]));
    let event = waiting
        .harness
        .session_until(|event| {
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
        .send(Action::AddSessionShellRules(vec![rule("make *")]));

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
        .session_until(|event| {
            offered(event).is_some_and(|calls| {
                calls.len() == 1 && calls[0].request.details["command"] == "rm -rf x"
            })
        })
        .await;
    let rm_id = offered(&event).unwrap()[0].tool_item_id;
    waiting.harness.send(Action::ToolApproval {
        tool_item_id: rm_id,
        decision: Decision::Deny { note: None },
    });
    waiting
        .harness
        .session_until(|event| {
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
        .send(Action::AddSessionShellRules(vec![rule("make *")]));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while waiting.shell_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rule-approved call starts");

    // The user's denial arrives after the rule already approved and started the call.
    waiting.harness.send(Action::ToolApproval {
        tool_item_id: id,
        decision: Decision::Deny { note: None },
    });
    // Commands are handled in order: the snapshot for this one comes after the denial's.
    waiting
        .harness
        .send(Action::SetModel("openai/probe".parse().unwrap()));
    let event = waiting
        .harness
        .session_until(|session| {
            crate::agent::agent_loop::harness::shown_model(session)
                .is_some_and(|model| model.model() == "probe")
        })
        .await;
    let session = event;
    assert_ne!(session.tool_item_status(id), Some(ToolItemStatus::Denied));
    assert_eq!(*waiting.shell_ran.lock().unwrap(), ["make build"]);
}

#[tokio::test]
async fn non_shell_approvals_are_never_auto_approved() {
    let mut waiting = waiting_on(&[("fetch", "make build"), ("shell", "make build")], true).await;
    waiting
        .harness
        .send(Action::AddSessionShellRules(vec![rule("make *")]));
    let event = waiting
        .harness
        .session_until(|event| {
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
        .send(Action::AddSessionShellRules(vec![rule("make *")]));
    waiting.harness.session_until(snapshot_with_rules(1)).await;
    assert!(permits(&waiting.permissions, &["make", "build"]));
    assert!(waiting.shell_ran.lock().unwrap().is_empty());

    done(&waiting.stream);
    let event = waiting
        .harness
        .session_until(|event| {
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
    child.send(Action::SetModel("openai/probe".parse().unwrap()));
    child.session_until(|_| true).await;
    child.send_command(Command::Shutdown);
    child.run_ended().await.unwrap();
}
