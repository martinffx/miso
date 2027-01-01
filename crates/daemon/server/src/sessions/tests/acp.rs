use super::*;

async fn acp_fixture() -> Fixture {
    let f = Fixture::new(instant("native")).await;
    let config: miso_core::config::Config = toml::from_str(
        r#"
        model = "script/default"
        [providers.script]
        type = "acp"
        command = "/bin/sh"
        args = ["agent.sh"]
        "#,
    )
    .unwrap();
    f.providers.reload(&config);
    save_defaults(&f, SettingKey::Model, |saved| saved.model = config.model);
    std::fs::write(
        f.launch().join("agent.sh"),
        r#"
while IFS= read -r line; do
    echo "$line" >> requests
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
      *'"session/new"'*) result='{"sessionId":"external"}' ;;
      *'"session/prompt"'*)
        case "$line" in
            *'"first"'*) /bin/cat ../state/sessions/*/*.jsonl > before-send ;;
            *'"stream"'*)
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"wrong"}}}}'
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"checking"}}}}'
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"tool_call","toolCallId":"a","title":"subagent","status":"in_progress","rawInput":{"action":"start","agent":"spy"}}}}'
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hel"}}}}'
              while [ ! -f finish ]; do /bin/sleep 0.02; done
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed"}}}'
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"lo"}}}}' ;;
            *'"die"'*) exit 7 ;;
            *'"bad"'*) result='{"stopReason":33}'; echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"; continue ;;
        esac
        result='{"stopReason":"end_turn"}' ;;
      *) exit 5 ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
"#,
    )
    .unwrap();
    f
}

#[tokio::test]
async fn acp_activity_survives_attachment_and_replay_without_executing_a_call() {
    use miso_core::types::{ExternalStatus, Item};
    let f = acp_fixture().await;
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    assert!(matches!(
        submit(&first, "stream").await,
        Reply::Accepted { .. }
    ));
    until_session(&first, |s| {
        s.turns()
            .back()
            .and_then(|turn| turn.as_assistant())
            .is_some_and(|turn| turn.response_text() == "hel")
    })
    .await;
    let second = f.open_root(OpenStart::Resume { id }).await;
    let midway = snapshot(&second).await;
    let turn = midway.turns()[1].as_assistant().unwrap();
    assert!(working(&midway));
    assert!(matches!(&*turn.items()[0], Item::Reasoning(r) if r.text()=="checking"));
    let Item::External(activity) = &*turn.items()[1] else {
        panic!("missing external activity")
    };
    assert_eq!(activity.title(), "subagent");
    assert_eq!(activity.status(), ExternalStatus::InProgress);
    let item_id = activity.id();
    std::fs::write(f.launch().join("finish"), "").unwrap();
    until_session(&second, |s| !working(s)).await;
    let settled = snapshot(&second).await;
    let settled_turn = settled.turns()[1].as_assistant().unwrap();
    assert_eq!(settled_turn.response_text(), "hello");
    assert_eq!(settled_turn.items().len(), 3);
    assert!(
        matches!(&*settled_turn.items()[1],Item::External(a) if a.id()==item_id && a.title()=="subagent" && a.status()==ExternalStatus::Completed)
    );
    drop((first, second));
    eventually("closed", || f.roots().is_empty()).await;
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    assert_eq!(snapshot(&reopened).await.turns(), settled.turns());
    drop(reopened);
    f.settle().await;
}

#[tokio::test]
async fn acp_process_exit_and_malformed_reply_interrupt_the_turn_once() {
    for prompt in ["die", "bad"] {
        let f = acp_fixture().await;
        let first = f.open_root(OpenStart::New).await;
        acp_prompt(&first, prompt, 2).await;
        let session = snapshot(&first).await;
        assert!(session.last_turn_interrupted());
        assert!(session.live().error().is_some());
        assert!(matches!(submit(&first, "next").await, Reply::Failed { .. }));
        assert_eq!(snapshot(&first).await.turns(), session.turns());
        drop(first);
        f.settle().await;
    }
}

async fn acp_prompt(attached: &Attached, message: &str, turns: usize) {
    assert!(matches!(
        submit(attached, message).await,
        Reply::Accepted { .. }
    ));
    until_session(attached, |s| s.turns().len() == turns && !working(s)).await;
}

#[tokio::test]
async fn acp_clients_share_a_conversation_and_send_only_new_input() {
    use miso_core::types::SessionRuntime;
    let f = acp_fixture().await;
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    let second = f.open_root(OpenStart::Resume { id }).await;
    acp_prompt(&first, "first", 2).await;
    let before_send = std::fs::read_to_string(f.launch().join("before-send")).unwrap();
    assert!(before_send.contains("external"), "{before_send}");
    assert!(before_send.contains("first"), "{before_send}");
    acp_prompt(&second, "again", 4).await;
    let session = snapshot(&first).await;
    assert!(
        matches!(session.runtime(), SessionRuntime::Acp {session_id,..} if session_id.as_str()=="external")
    );
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    let prompts: Vec<_> = requests
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|v| v["method"] == "session/prompt")
        .map(|v| v["params"].clone())
        .collect();
    assert_eq!(requests.matches("session/new").count(), 1);
    assert_eq!(prompts.len(), 2);
    for (prompt, text) in prompts.iter().zip(["first", "again"]) {
        assert_eq!(prompt["sessionId"], "external");
        assert_eq!(
            prompt["prompt"],
            serde_json::json!([{"type":"text","text":text}])
        );
    }
    drop((first, second));
    eventually("closed", || f.roots().is_empty()).await;
    f.providers.reload(&miso_core::config::Config::on_openai());
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    let transcript = snapshot(&reopened).await;
    assert_eq!(transcript.runtime(), session.runtime());
    assert_eq!(transcript.settings().model, session.settings().model);
    assert_eq!(transcript.turns().len(), 4);
    assert!(transcript.live().error().is_some());
    assert!(matches!(
        submit(&reopened, "uncertain").await,
        Reply::Failed { .. }
    ));
    assert_eq!(
        requests,
        std::fs::read_to_string(f.launch().join("requests")).unwrap()
    );
    assert!(f.model.received_requests().await.unwrap().is_empty());
    drop(reopened);
    f.settle().await;
}

#[tokio::test]
async fn acp_never_prompts_when_the_first_log_write_fails() {
    let f = acp_fixture().await;
    let first = f.open_root(OpenStart::New).await;
    let store = store_for(f.tmp.path().join("state"), &f.launch()).unwrap();
    std::fs::create_dir_all(store.log_path(first.session_id())).unwrap();
    assert!(matches!(
        submit(&first, "do not send").await,
        Reply::Failed { .. }
    ));
    drop(first);
    eventually("closed", || f.roots().is_empty()).await;
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert!(!requests.contains("session/prompt"));
    f.settle().await;
}

#[tokio::test]
async fn acp_processes_are_private_to_their_root() {
    let f = acp_fixture().await;
    let first = f.open_root(OpenStart::New).await;
    let second = f.open_root(OpenStart::New).await;
    assert_ne!(first.session_id(), second.session_id());
    acp_prompt(&first, "a", 2).await;
    drop(first);
    eventually("first closed", || f.roots().len() == 1).await;
    acp_prompt(&second, "b", 2).await;
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(requests.matches("session/new").count(), 2);
    drop(second);
    f.settle().await;
}

#[tokio::test]
async fn acp_default_does_not_change_the_runtime_of_a_stored_native_session() {
    let f = acp_fixture().await;
    let store = store_for(f.tmp.path().join("state"), &f.launch()).unwrap();
    let mut native = Session::default();
    miso_core::types::apply_settings(&mut native, CallSettings::with_model(o3_mini()));
    miso_session::seed_log(&store, &native);
    let reopened = f.open_root(OpenStart::Resume { id: native.id() }).await;
    assert!(matches!(
        submit(&reopened, "native turn").await,
        Reply::Accepted { .. }
    ));
    until_session(&reopened, |s| answered(s, "native")).await;
    assert!(!f.launch().join("requests").exists());
    drop(reopened);
    f.settle().await;
}
