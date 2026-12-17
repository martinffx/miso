//! An Unsandboxed Request is the user's alone: no Permission Rule, however it arrives, clears it.
use super::*;
use crate::agent::protocol::Decision;

/// A root loop whose one shell tool offers `cargo publish *`. The model issues each of `calls`
/// (a command and whether it asks as an Unsandboxed Request) in one response and finishes it.
/// Returns once the ordinary call waits, so every call that is going to wait has been gated.
async fn waiting(calls: &[(&str, bool)]) -> (LoopHarness, ShellPermissions, Vec<ItemId>) {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let (shell, _ran) = GatedTool::offering("shell", &["cargo publish *"]);
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![shell as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = streams.recv().await.expect("a provider call starts");
    for (index, (command, unsandboxed)) in calls.iter().enumerate() {
        let mut arguments = serde_json::json!({ "command": command });
        if *unsandboxed {
            arguments["unsandboxed"] = "needs the network".into();
        }
        stream
            .send(ProviderEvent::ToolCallStarted {
                item_id: format!("item-{index}"),
                call_id: format!("call-{index}"),
                name: "shell".into(),
            })
            .unwrap();
        stream
            .send(ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("item-{index}"),
                arguments: arguments.to_string(),
            })
            .unwrap();
    }
    done(&stream);
    let ordinary = calls
        .iter()
        .find(|(_, unsandboxed)| !unsandboxed)
        .unwrap()
        .0;
    let event = harness
        .session_until(|event| {
            offered(event).is_some_and(|waiting| {
                waiting
                    .iter()
                    .any(|call| call.request.details["command"] == ordinary)
            })
        })
        .await;
    let ids = calls
        .iter()
        .map(|(command, _)| shell_item(&event, command).unwrap().id())
        .collect();
    (harness, permissions, ids)
}

#[tokio::test]
async fn a_default_rule_does_not_clear_an_unsandboxed_request() {
    // `cat *` is a Default rule, which would permit `cat Cargo.toml` as an ordinary call.
    let (harness, permissions, ids) =
        waiting(&[("cat Cargo.toml", true), ("cargo publish a", false)]).await;
    assert!(permits(&permissions, &["cat", "Cargo.toml"]));
    let session = harness.session();
    assert_eq!(
        session.tool_item_status(ids[0]),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert!(
        session.awaiting_approvals()[0]
            .approval()
            .and_then(|approval| approval.subject.shell())
            .is_some_and(ShellApproval::user_only)
    );
}

#[tokio::test]
async fn a_rule_added_later_clears_the_ordinary_call_but_never_the_unsandboxed_request() {
    let (mut harness, _permissions, ids) =
        waiting(&[("cargo publish a", true), ("cargo publish b", false)]).await;

    harness.send(Action::AddSessionShellRules(vec![rule("cargo publish *")]));
    let event = harness
        .session_until(|event| {
            event
                .tool_item_status(ids[1])
                .is_some_and(|status| status != ToolItemStatus::AwaitingApproval)
        })
        .await;
    assert_eq!(
        event.tool_item_status(ids[0]),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert!(call_was_approved(&event, "cargo publish b"));
}

#[tokio::test]
async fn dont_ask_again_on_another_call_leaves_the_unsandboxed_request_waiting() {
    let (mut harness, permissions, ids) =
        waiting(&[("cargo publish a", true), ("cargo publish b", false)]).await;

    harness.send(Action::ToolApproval {
        tool_item_id: ids[1],
        decision: Decision::Remember { note: None },
    });
    let event = harness
        .session_until(|event| event.shell_rules().iter().count() == 1)
        .await;
    assert!(permits(&permissions, &["cargo", "publish", "a"]));
    assert_eq!(
        event.tool_item_status(ids[0]),
        Some(ToolItemStatus::AwaitingApproval)
    );

    // The user can still decide it.
    let reply = harness.request(Action::ToolApproval {
        tool_item_id: ids[0],
        decision: Decision::Approve { note: None },
    });
    assert_eq!(rejection_of(reply).await, None);
}
