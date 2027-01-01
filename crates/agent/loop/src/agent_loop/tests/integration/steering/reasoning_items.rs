use super::*;

#[tokio::test]
async fn thinking_deltas_create_thinking_item_without_changing_response_text() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "I ".to_string(),
            },
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "think".to_string(),
            },
            ProviderEvent::TextDelta("answer".to_string()),
            ProviderEvent::ReasoningDone(ProviderReasoningItem {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["I think".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("answer")
    );
    assert_eq!(
        assistant_reasoning_text(&session.turns()[1]).as_deref(),
        Some("I think")
    );
}

#[tokio::test]
async fn reasoning_done_first_creates_reasoning_item_for_replay() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningDone(ProviderReasoningItem {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["checked".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("")
    );
    assert_eq!(
        assistant_reasoning_text(&session.turns()[1]).as_deref(),
        Some("checked")
    );
    assert_eq!(
        assistant_reasoning_encrypted_content(&session.turns()[1]),
        Some("encrypted")
    );
}

#[tokio::test]
async fn reasoning_done_records_the_session_models_provider() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningDone(ProviderReasoningItem {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["checked".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings {
        model: "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
        ..CallSettings::default()
    };
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let reasoning_provider = session.turns()[1]
        .as_assistant()
        .unwrap()
        .items()
        .iter()
        .find_map(|item| match &**item {
            miso_core::types::Item::Reasoning(reasoning) => {
                reasoning.provider_profile().map(|p| p.as_str().to_string())
            }
            miso_core::types::Item::External(_)
            | miso_core::types::Item::Response(_)
            | miso_core::types::Item::Tool(_) => None,
        });
    assert_eq!(reasoning_provider, Some("openrouter".to_string()));
}
