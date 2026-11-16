use super::*;
use crate::agent::protocol::Decision;
use crate::agent::protocol::DecisionRejection;
use crate::agent::types::ApprovalNote;
use crate::agent::types::ItemId;
use crate::provider::types::ProviderEvent;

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
        .session_until(|event| offered(event).is_some_and(|calls| calls.len() == 2))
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
        .session_until(|event| {
            assert!(
                event.live().prompt_failures().is_empty(),
                "{:?}",
                event.live().prompt_failures()
            );
            decisions(event).is_some_and(|calls| {
                calls
                    .iter()
                    .all(|(_, decision)| *decision == ApprovalDecision::Approved)
            })
        })
        .await;
    let session = event;

    // A rule's approval is not a user's decision, so nothing was rejected.
    assert!(harness.view().observe().live().prompt_failures().is_empty());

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
    assert!(harness.view().observe().live().error().is_none());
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
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn remember_on_a_call_that_offers_no_rules_is_rejected_and_the_call_keeps_waiting() {
    let (mut harness, ids, _ran, permissions) = root_with_two_waiting_calls(&[]).await;

    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Remember { note: None },
    });
    let root = harness.id;
    harness
        .session_until(|session| {
            rejection_of(session, root, ids[0]) == Some(DecisionRejection::RulesRefused)
        })
        .await;
    assert!(!permits(&permissions, &["cargo", "publish", "a"]));

    // Still waiting: a plain approval is accepted afterwards.
    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Approve { note: None },
    });
    harness
        .session_until(|event| {
            decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Approved)
        })
        .await;
    // The entry goes when the call stops waiting.
    let root = harness.id;
    harness
        .session_until(|session| rejection_of(session, root, ids[0]).is_none())
        .await;
    harness.send(Command::Shutdown);
    harness.run_ended().await.unwrap();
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
        .session_until(snapshot_with_rules(MAX_SESSION_PERMISSION_RULES))
        .await;

    harness.send(Command::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Remember { note: None },
    });
    let root = harness.id;
    harness
        .session_until(|session| {
            rejection_of(session, root, ids[0]) == Some(DecisionRejection::RulesRefused)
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
    harness.run_ended().await.unwrap();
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
    let session = harness
        .session_until(|session| {
            session
                .live()
                .children()
                .iter()
                .any(|(_, child)| !child.awaiting_approvals().is_empty())
        })
        .await;
    let (child, item) = session
        .live()
        .children()
        .iter()
        .find_map(|(id, child)| Some((*id, child.awaiting_approvals().first()?.id())))
        .unwrap();
    (harness, child, item)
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

    // The child's settled call and the root's rules are both published; either may come first.
    let published = harness
        .session_until(|session| {
            child_settled_call(session, child, item) && session.shell_rules().iter().count() == 1
        })
        .await;
    let (_, child_session) = published
        .live()
        .children()
        .iter()
        .find(|(id, _)| *id == child)
        .unwrap();
    let record = serde_json::to_string(child_session.provider_tool_item(item).unwrap()).unwrap();
    assert!(!record.contains("\"Auto\""), "{record}");
    assert!(
        record.contains("Manual") && record.contains(note.as_str()),
        "{record}"
    );
    assert!(child_session.live().prompt_failures().is_empty());
    // Neither an error nor a refusal of the child's decision reached the root's live state.
    let published = harness.view().observe();
    assert!(published.live().error().is_none());
    assert!(published.live().prompt_failures().is_empty());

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
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn child_remember_with_a_full_root_reports_an_error_and_the_call_stays_approved() {
    let (mut harness, child, item) = root_with_child_awaiting_approval().await;
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();
    harness.send(Command::AddSessionShellRules(full));
    harness
        .session_until(snapshot_with_rules(MAX_SESSION_PERMISSION_RULES))
        .await;

    harness.send(Command::SessionCommand {
        session_id: child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: item,
            decision: Decision::Remember { note: None },
        }),
    });

    harness
        .session_until(|session| child_settled_call(session, child, item))
        .await;
    harness
        .session_until(|session| session.live().error().is_some())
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
    harness.run_ended().await.unwrap();
}
