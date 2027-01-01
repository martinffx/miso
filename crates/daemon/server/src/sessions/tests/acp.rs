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
    case "$line" in
      *'"mcpServers":[{'*) printf '%s\n' "$line" | /usr/bin/sed -E 's/"value":"[a-f0-9]{32}"/"value":"redacted"/g' >> requests ;;
      *) echo "$line" >> requests ;;
    esac
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*)
        if [ -f load ]; then
            result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}'
        else
            result='{"protocolVersion":1,"agentCapabilities":{}}'
        fi ;;
      *'"session/load"'*)
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old history"}}}}'
        result='{}' ;;
      *'"session/new"'*)
        if [ -f stall ]; then
            result='{"sessionId":"external","configOptions":[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"one","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]}'
        else
            result='{"sessionId":"external"}'
        fi ;;
      *'"session/set_config_option"'*) exec /bin/sleep 120 ;;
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
            *'"cancel-stream"'*)
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"early"}}}}'
              IFS= read -r stop
              echo "$stop" >> requests
              echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"late"}}}}'
              echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"cancelled\"}}"
              continue ;;
            *'"ask"'*|*'"refuse"'*)
              echo '{"jsonrpc":"2.0","id":97,"method":"session/request_permission","params":{"sessionId":"external","toolCall":{"toolCallId":"external-tool","title":"Run tests"},"options":[{"optionId":"yes-id","kind":"allow_once","name":"Run once"},{"optionId":"never-id","kind":"reject_always","name":"Never run"}]}}'
              while IFS= read -r answer; do
                echo "$answer" >> requests
                case "$answer" in
                  *'"selected"'*|*'"cancelled"'*) break ;;
                  *'"session/cancel"'*) /bin/sleep 15 ;;
                esac
              done ;;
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
async fn acp_a_crash_during_approval_never_repeats_the_interrupted_request() {
    let f = acp_fixture().await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    submit(&root, "ask").await;
    let interrupted = until_session(&root, |s| !s.live().external_permissions().is_empty()).await;
    // Take the log before any orderly shutdown can withdraw the request.
    let copy = acp_fixture().await;
    let store = store_for(copy.tmp.path().join("state"), &copy.launch()).unwrap();
    miso_session::seed_log(&store, &interrupted);
    drop(root);
    f.settle().await;
    std::fs::write(copy.launch().join("load"), "").unwrap();
    let resumed = copy.open_root(OpenStart::Resume { id }).await;
    let transcript = snapshot(&resumed).await;
    assert!(transcript.live().external_permissions().is_empty());
    assert!(transcript.last_turn_interrupted());
    assert_eq!(transcript.turns().len(), 2);
    acp_prompt(&resumed, "new input", 4).await;
    let requests = std::fs::read_to_string(copy.launch().join("requests")).unwrap();
    assert_eq!(requests.matches("session/prompt").count(), 1);
    assert!(requests.contains("new input"));
    assert!(!requests.contains("ask"));
    drop(resumed);
    copy.settle().await;
}

#[tokio::test]
async fn acp_a_locked_transcript_never_starts_another_cli() {
    let f = acp_fixture().await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    acp_prompt(&root, "one", 2).await;
    drop(root);
    eventually("closed", || f.roots().is_empty()).await;
    std::fs::write(f.launch().join("load"), "").unwrap();
    let competing = Host::new(host::HostInputs {
        config: &Default::default(),
        prompt_modes: miso_core::prompt::PromptModeRegistry::built_in(),
        auth_path: f.registry.0.host.auth_path().to_path_buf(),
        config_state: (*f.registry.config_state_for_test()).clone(),
        providers: f.providers.clone(),
        model_names: Default::default(),
        models: miso_core::model_catalog::ModelCatalog::empty(),
        reload_log_filter: |_| {},
    });
    let second = SessionRegistry::new(
        Serving::OneRun,
        competing,
        f.tmp.path().join("state"),
        f.registry.0.user.clone(),
    );
    let owner = f.open_root(OpenStart::Resume { id }).await;
    let path = f.launch().join("requests");
    let before = std::fs::read(&path).unwrap();
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
    assert!(
        second
            .open(OpenStart::Resume { id }, f.launch(), env)
            .await
            .is_err()
    );
    assert!(
        std::fs::read(path).unwrap() == before,
        "another writer contacted the CLI"
    );
    drop(owner);
    f.settle().await;
}

#[tokio::test]
async fn acp_without_restore_support_stays_readable_and_refuses_a_fresh_conversation() {
    let f = acp_fixture().await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    acp_prompt(&root, "once", 2).await;
    let original = snapshot(&root).await;
    drop(root);
    eventually("closed", || f.roots().is_empty()).await;
    let resumed = f.open_root(OpenStart::Resume { id }).await;
    let transcript = snapshot(&resumed).await;
    assert_eq!(transcript.turns(), original.turns());
    assert!(
        transcript
            .live()
            .error()
            .unwrap()
            .to_string()
            .contains("reopen")
    );
    assert!(matches!(
        submit(&resumed, "next").await,
        Reply::Failed { .. }
    ));
    use miso_core::protocol::Outcome;
    assert!(matches!(
        submit(&resumed, "/model").await,
        Reply::Accepted {
            outcome: Some(Outcome::Providers(_)),
            ..
        }
    ));
    assert!(matches!(
        submit(&resumed, "/config").await,
        Reply::Accepted {
            outcome: Some(Outcome::Config(_)),
            ..
        }
    ));
    assert!(matches!(
        submit(&resumed, "/quit").await,
        Reply::Accepted {
            outcome: Some(Outcome::Exit),
            ..
        }
    ));
    assert!(matches!(
        queue(
            &resumed,
            Action::SetModel("script/another".parse().unwrap())
        )
        .await
        .unwrap(),
        Reply::Failed { .. }
    ));
    assert_eq!(snapshot(&resumed).await.turns(), original.turns());
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(requests.matches("session/new").count(), 1);
    assert_eq!(requests.matches("redacted").count(), 1);
    assert_eq!(requests.matches("session/prompt").count(), 1);
    drop(resumed);
    f.settle().await;
}

#[tokio::test]
async fn acp_loading_after_a_timeout_preserves_history_and_waits_for_explicit_input() {
    let f = acp_fixture().await;
    std::fs::write(f.launch().join("load"), "").unwrap();
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    submit(&root, "refuse").await;
    let waiting = until_session(&root, |s| !s.live().external_permissions().is_empty()).await;
    queue(
        &root,
        Action::Cancel {
            turn_id: waiting.current_turn_id(),
        },
    )
    .await
    .unwrap();
    let stopped = until_session(&root, |s| !working(s)).await;
    drop(root);
    eventually("closed", || f.roots().is_empty()).await;
    let resumed = f.open_root(OpenStart::Resume { id }).await;
    let loaded = snapshot(&resumed).await;
    assert_eq!(loaded.turns(), stopped.turns());
    assert!(
        loaded.live().error().is_none(),
        "{:?}",
        loaded.live().error()
    );
    assert!(loaded.live().external_permissions().is_empty());
    acp_prompt(&resumed, "continue here", 4).await;
    let finished = snapshot(&resumed).await;
    assert!(
        finished.turns()[3]
            .as_assistant()
            .unwrap()
            .response_text()
            .is_empty()
    );
    let wire = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(wire.matches("session/new").count(), 1);
    assert_eq!(wire.matches("session/load").count(), 1);
    assert_eq!(wire.matches("redacted").count(), 2);
    assert_eq!(wire.matches("session/prompt").count(), 2);
    assert_eq!(wire.matches("refuse").count(), 1);
    assert!(wire.contains("continue here"));
    drop(resumed);
    f.settle().await;
}

#[tokio::test]
async fn acp_only_the_first_offered_answer_from_the_right_session_reaches_the_cli() {
    let f = acp_fixture().await;
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    assert!(matches!(
        submit(&first, "ask").await,
        Reply::Accepted { .. }
    ));
    let asked = until_session(&first, |s| !s.live().external_permissions().is_empty()).await;
    let second = f.open_root(OpenStart::Resume { id }).await;
    let pending = snapshot(&second).await;
    let request = &asked.live().external_permissions()[0];
    assert_eq!(
        pending.live().external_permissions(),
        asked.live().external_permissions()
    );
    assert_eq!(request.title, "Run tests");
    assert_eq!(request.options[0].name, "Run once");
    let answer = |option: &str| Action::ExternalPermission {
        request_id: request.id,
        option_id: Some(option.to_owned()),
    };
    let other = f.open_root(OpenStart::New).await;
    assert!(matches!(
        queue(&other, answer("yes-id")).await.unwrap(),
        Reply::Rejected { .. }
    ));
    assert!(matches!(
        queue(&first, answer("invented")).await.unwrap(),
        Reply::Rejected { .. }
    ));
    let (a, b) = tokio::join!(
        queue(&first, answer("yes-id")),
        queue(&second, answer("never-id"))
    );
    let chosen = match (a.unwrap(), b.unwrap()) {
        (Reply::Accepted { .. }, Reply::Rejected { .. }) => "yes-id",
        (Reply::Rejected { .. }, Reply::Accepted { .. }) => "never-id",
        replies => panic!("{replies:?}"),
    };
    until_session(&first, |s| {
        !working(s) && s.live().external_permissions().is_empty()
    })
    .await;
    assert!(matches!(
        queue(&second, answer("yes-id")).await.unwrap(),
        Reply::Rejected { .. }
    ));
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(requests.matches("\"selected\"").count(), 1);
    assert!(requests.contains(chosen));
    drop((first, second, other));
    f.settle().await;
}

#[tokio::test]
async fn acp_losing_the_last_seat_withdraws_an_unanswered_request() {
    let f = acp_fixture().await;
    let owner = f.open_root(OpenStart::New).await;
    submit(&owner, "refuse").await;
    until_session(&owner, |s| !s.live().external_permissions().is_empty()).await;
    drop(owner);
    eventually("external stop after disconnect", || {
        std::fs::read_to_string(f.launch().join("requests"))
            .unwrap()
            .contains("session/cancel")
    })
    .await;
    f.settle().await;
}

#[tokio::test]
async fn acp_cancel_clears_a_permission_and_ends_the_turn_even_if_the_cli_hangs() {
    let f = acp_fixture().await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "refuse").await;
    let waiting = until_session(&root, |s| !s.live().external_permissions().is_empty()).await;
    let action = Action::Cancel {
        turn_id: waiting.current_turn_id(),
    };
    assert!(matches!(
        queue(&root, action).await.unwrap(),
        Reply::Accepted { .. }
    ));
    let ended = until_session(&root, |s| !working(s)).await;
    assert!(ended.live().external_permissions().is_empty());
    assert!(ended.last_turn_interrupted());
    drop(root);
    eventually("external stop", || {
        std::fs::read_to_string(f.launch().join("requests"))
            .unwrap()
            .contains("session/cancel")
    })
    .await;
    f.settle().await;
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
async fn acp_a_stopped_stream_discards_late_output_and_can_take_a_fresh_turn() {
    let f = acp_fixture().await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "cancel-stream").await;
    let streaming = until_session(&root, |s| {
        s.turns()
            .back()
            .and_then(|t| t.as_assistant())
            .is_some_and(|t| t.response_text() == "early")
    })
    .await;
    let action = Action::Cancel {
        turn_id: streaming.current_turn_id(),
    };
    assert!(matches!(
        queue(&root, action).await.unwrap(),
        Reply::Accepted { .. }
    ));
    until_session(&root, |s| s.last_turn_interrupted()).await;
    acp_prompt(&root, "next", 4).await;
    let after = snapshot(&root).await;
    assert_eq!(
        after.turns()[1].as_assistant().unwrap().response_text(),
        "early"
    );
    assert!(!after.last_turn_interrupted());
    drop(root);
    f.settle().await;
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
    assert!(!session.live().runtime_capabilities().unwrap().delegation);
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
async fn acp_default_still_allows_a_native_pick_on_a_missing_profile() {
    let f = acp_fixture().await;
    let store = store_for(f.tmp.path().join("state"), &f.launch()).unwrap();
    let mut native = Session::default();
    miso_core::types::apply_settings(
        &mut native,
        CallSettings::with_model("gone/model".parse().unwrap()),
    );
    miso_session::seed_log(&store, &native);
    let root = f.open_root(OpenStart::Resume { id: native.id() }).await;
    assert!(matches!(
        queue(&root, Action::SetModel(o3_mini())).await.unwrap(),
        Reply::Accepted { .. }
    ));
    assert!(matches!(
        submit(&root, "native turn").await,
        Reply::Accepted { .. }
    ));
    until_session(&root, |s| answered(s, "native")).await;
    assert!(!f.launch().join("requests").exists());
    drop(root);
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

#[tokio::test]
async fn acp_model_timeout_leaves_no_prompt_on_an_uncertain_model() {
    let f = acp_fixture().await;
    std::fs::write(f.launch().join("stall"), "").unwrap();
    let root = f.open_root(OpenStart::New).await;
    let reply = queue(&root, Action::SetModel("script/two".parse().unwrap()))
        .await
        .unwrap();
    assert!(
        matches!(&reply, Reply::Failed {message} if message.contains("timed out")),
        "{reply:?}"
    );
    assert!(matches!(
        submit(&root, "ambiguous").await,
        Reply::Failed { .. }
    ));
    let requests = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert!(requests.contains("session/set_config_option"));
    assert!(!requests.contains("session/prompt"));
    assert!(snapshot(&root).await.turns().is_empty());
    drop(root);
    f.settle().await;
}

#[tokio::test]
async fn acp_an_empty_reopen_starts_the_default_agent_under_the_same_id() {
    let f = acp_fixture().await;
    let id = Uuid::new_v4();

    let root = f.open_root(OpenStart::Empty { id }).await;

    assert_eq!(root.session_id(), id);
    assert!(!snapshot(&root).await.runtime().is_native());
    drop(root);
    f.settle().await;
}
