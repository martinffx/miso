use super::*;

/// An inert placeholder provider for a `LoopHarness::root`/`root_resumed`
/// argument the test never drives (its `stream()` is invoked but fed no
/// events, so it just blocks -- harmless for tests that finish before a
/// provider call would matter).
pub(super) fn inert_provider() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

pub(super) fn shell_approval() -> crate::tool::ApprovalRequest {
    crate::tool::ApprovalRequest {
        shell: None,
        title: "Run shell command".into(),
        details: serde_json::json!({}),
    }
}

/// The first provider-owned tool item named `name` in `session`.
pub(super) fn provider_tool<'a>(
    session: &'a Session,
    name: &str,
) -> Option<&'a crate::agent::types::ToolItem> {
    session
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool) if tool.name() == name => Some(tool),
                _ => None,
            }),
            _ => None,
        })
}

/// Starts a provider call that issues one approval-gated `shell` tool call and
/// leaves its stream open, then returns the sender driving that stream and the
/// shell item's id once it is awaiting approval.
pub(super) async fn open_stream_awaiting_shell_approval(
    harness: &mut LoopHarness,
    calls: &mut mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) -> (mpsc::UnboundedSender<ProviderEvent>, uuid::Uuid) {
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "first".into(),
    });
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "shell-item".into(),
        call_id: "shell-call".into(),
        name: "shell".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "shell-item".into(),
        arguments: r#"{"command":"pwd"}"#.into(),
    })
    .unwrap();
    let awaiting = harness
        .session_until(|session| {
            provider_tool(session, "shell")
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
        })
        .await;
    let session = awaiting;
    (call, provider_tool(&session, "shell").unwrap().id)
}
