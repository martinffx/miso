use super::*;
use miso_core::tool::{ToolEligibility, ToolScope};
use rmcp::model::CallToolRequestParams;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use tokio::io::AsyncWriteExt;

fn launch() -> (Relay, Delegation) {
    listen(
        "miso".into(),
        ToolDefinition {
            name: "subagent".into(),
            description: "Delegate a task".into(),
            parameters: json!({"type": "object"}),
            scope: ToolScope::RootOnly,
            eligibility: ToolEligibility::AllModes,
        },
    )
    .unwrap()
}

async fn refused(path: &Path, key: &[u8]) {
    let Ok(mut stream) = UnixStream::connect(path).await else {
        return;
    };
    let _ = stream.write_all(key).await;
    stream.shutdown().await.ok();
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply).await;
    assert!(reply.is_empty());
}

#[tokio::test]
async fn a_session_accepts_only_its_own_relay_once_and_closes_it_on_revocation() {
    let (main, mut delegation) = launch();
    let (other, _other_session) = launch();
    assert_eq!(
        main.socket
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(!*delegation.available.borrow());
    refused(&main.socket, b"").await;
    refused(&main.socket, &[0; 32]).await;
    refused(&main.socket, other.secret.as_bytes()).await;
    assert!(!*delegation.available.borrow());
    let mut socket = UnixStream::connect(&main.socket).await.unwrap();
    socket.write_all(main.secret.as_bytes()).await.unwrap();
    let client = ().serve(socket).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "subagent");
    delegation.available.wait_for(|b| *b).await.unwrap();
    refused(&main.socket, main.secret.as_bytes()).await;
    assert!(
        client
            .call_tool(CallToolRequestParams::new("shell"))
            .await
            .is_err()
    );
    let call = client.call_tool(
        CallToolRequestParams::new("subagent")
            .with_arguments(json!({"action":"start"}).as_object().unwrap().clone()),
    );
    let answer = async {
        let request = delegation.calls.recv().await.unwrap();
        assert_eq!(request.arguments, json!({"action":"start"}));
        request.reply.send(Ok("receipt".into())).unwrap();
    };
    let (response, ()) = tokio::join!(call, answer);
    assert_eq!(
        response.unwrap().content[0].as_text().unwrap().text,
        "receipt"
    );
    let pending = client.call_tool(CallToolRequestParams::new("subagent"));
    let revoke = async {
        let mut request = delegation.calls.recv().await.unwrap();
        drop(main.lease);
        request.reply.closed().await;
    };
    let (interrupted, ()) = tokio::join!(pending, revoke);
    assert!(interrupted.is_err());
    client.waiting().await.unwrap();
    assert!(!*delegation.available.borrow());
    refused(&main.socket, main.secret.as_bytes()).await;
}

#[tokio::test]
async fn an_ignored_server_expires_without_publishing_delegation() {
    let (main, mut delegation) = launch();
    drop(main.lease);
    assert!(delegation.available.changed().await.is_err());
    assert!(!*delegation.available.borrow());
    assert!(delegation.calls.recv().await.is_none());
    refused(&main.socket, main.secret.as_bytes()).await;
}

#[tokio::test]
async fn a_disconnected_relay_withdraws_the_tool_and_cannot_reconnect() {
    let (main, mut delegation) = launch();
    let mut socket = UnixStream::connect(&main.socket).await.unwrap();
    socket.write_all(main.secret.as_bytes()).await.unwrap();
    let client = ().serve(socket).await.unwrap();
    client.list_all_tools().await.unwrap();
    delegation.available.wait_for(|b| *b).await.unwrap();
    client.cancel().await.unwrap();
    delegation.available.wait_for(|b| !*b).await.unwrap();
    assert!(delegation.calls.recv().await.is_none());
    refused(&main.socket, main.secret.as_bytes()).await;
}
