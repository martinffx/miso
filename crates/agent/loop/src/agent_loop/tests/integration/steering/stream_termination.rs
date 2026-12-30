use super::*;

#[tokio::test]
async fn assistant_terminal_state_promotes_pending_steering() {
    struct BoundaryProvider {
        observations: ProviderObservations,
        release_first: Arc<Notify>,
        calls: Arc<Mutex<usize>>,
    }

    impl Provider for BoundaryProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            scope: &miso_core::provider::types::CallScope,
            projection: &PromptProjection,
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.observations
                .prompts
                .lock()
                .unwrap()
                .push(projection.turns().to_vec());
            self.observations
                .system_contexts
                .lock()
                .unwrap()
                .push(projection.system_context().rendered().to_string());
            self.observations
                .session_ids
                .lock()
                .unwrap()
                .push(scope.session_id);
            self.observations
                .settings
                .lock()
                .unwrap()
                .push(settings.clone());
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            let release_first = self.release_first.clone();

            async move {
                if call == 1 {
                    Box::pin(async_stream! {
                        yield ProviderEvent::TextDelta("partial".to_string());
                        release_first.notified().await;
                        yield ProviderEvent::Done { stop_reason: StopReason::EndTurn };
                    })
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                } else {
                    Box::pin(futures::stream::pending())
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }

    let observations = ProviderObservations::default();
    let release_first = Arc::new(Notify::new());
    let provider = BoundaryProvider {
        observations: observations.clone(),
        release_first: release_first.clone(),
        calls: Arc::new(Mutex::new(0)),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let terminal = wait_for_snapshot(500, |session| {
        session.turns().len() == 3 && has_unanswered_user_turn(session)
    })
    .await;

    release_first.notify_waiters();

    let finalized = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && has_unanswered_user_turn(session)
    })
    .await;

    wait_for_prompt_count(&observations, 2).await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_eq!(terminal.turns().len(), 3);
    assert_eq!(finalized.turns().len(), 3);
    let prompts = observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompts[1],
        vec![
            PromptTurn::User {
                content: "first".to_string(),
            },
            PromptTurn::Assistant {
                content: "partial".to_string(),
            },
            PromptTurn::User {
                content: "second".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn abnormal_stream_end_preserves_interrupted_assistant_and_promotes_pending_steering() {
    struct BoundaryProvider {
        observations: ProviderObservations,
        release_first: Arc<Notify>,
        calls: Arc<Mutex<usize>>,
    }

    impl Provider for BoundaryProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            scope: &miso_core::provider::types::CallScope,
            projection: &PromptProjection,
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.observations
                .prompts
                .lock()
                .unwrap()
                .push(projection.turns().to_vec());
            self.observations
                .system_contexts
                .lock()
                .unwrap()
                .push(projection.system_context().rendered().to_string());
            self.observations
                .session_ids
                .lock()
                .unwrap()
                .push(scope.session_id);
            self.observations
                .settings
                .lock()
                .unwrap()
                .push(settings.clone());
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            let release_first = self.release_first.clone();

            async move {
                if call == 1 {
                    Box::pin(async_stream! {
                        yield ProviderEvent::TextDelta("partial".to_string());
                        release_first.notified().await;
                    })
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                } else {
                    Box::pin(futures::stream::pending())
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }

    let observations = ProviderObservations::default();
    let release_first = Arc::new(Notify::new());
    let provider = BoundaryProvider {
        observations: observations.clone(),
        release_first: release_first.clone(),
        calls: Arc::new(Mutex::new(0)),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.turns().len() == 3 && has_unanswered_user_turn(session)
    })
    .await;

    release_first.notify_waiters();

    let interrupted = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && has_unanswered_user_turn(session)
    })
    .await;

    wait_for_prompt_count(&observations, 2).await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&interrupted.turns()[1]).as_deref(),
        Some("partial")
    );
    let prompts = observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompts[1],
        vec![
            PromptTurn::User {
                content: "first".to_string(),
            },
            PromptTurn::Assistant {
                content: "partial".to_string(),
            },
            PromptTurn::User {
                content: "second".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn provider_errors_interrupt_active_assistant_and_do_not_repend_consumed_user_turns() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("partial".to_string()),
            ProviderEvent::Error(ProviderError::Api {
                message: "model error".to_string(),
                status_code: Some(500),
                error_code: None,
                refusal: None,
            }),
        ])],
        observations.clone(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("partial")
    );
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert!(
        assistant_turn_ended_at(&persisted.session.turns()[1])
            .flatten()
            .is_some()
    );
    // The log keeps why: the provider failed, the user stopped nothing.
    let Turn::Assistant(turn) = &*persisted.session.turns()[1] else {
        panic!("an assistant turn");
    };
    assert_eq!(
        turn.interrupt_cause(),
        Some(miso_core::types::InterruptCause::ProviderFailure)
    );
}

#[tokio::test]
async fn raw_reasoning_first_event_marks_submitting_user_turn_done() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningTextDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "raw reasoning".to_string(),
            },
            ProviderEvent::Error(ProviderError::Api {
                message: "model error".to_string(),
                status_code: Some(500),
                error_code: None,
                refusal: None,
            }),
        ])],
        ProviderObservations::default(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(session.pending_user_turn_id().is_none());
}

/// Runs two requests, "first" then "second", the first cut short by `end` after it said nothing,
/// and returns what the provider was sent for the second.
async fn prompt_after_a_reply_that_said_nothing(
    first: StreamScript,
    end: impl FnOnce(&RootCommands),
) -> Vec<PromptTurn> {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            first,
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("ok".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_published(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            .is_some()
    })
    .await;
    end(&cmd_tx);
    wait_for_published(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    wait_for_prompt_count(&observations, 2).await;
    drop(cmd_tx);
    let _ = handle.await;
    let prompts = observations.prompts.lock().unwrap();
    prompts[1].clone()
}

fn is_stopped(turn: &PromptTurn) -> bool {
    matches!(turn, PromptTurn::Stopped { .. })
}

#[tokio::test]
async fn a_provider_failure_after_acceptance_is_not_projected_as_a_stop() {
    let failing = StreamScript::Finite(vec![
        ProviderEvent::ReasoningTextDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "thinking".to_string(),
        },
        ProviderEvent::Error(ProviderError::Api {
            message: "model error".to_string(),
            status_code: Some(500),
            error_code: None,
            refusal: None,
        }),
    ]);
    let prompt = prompt_after_a_reply_that_said_nothing(failing, |_| {}).await;
    assert!(!prompt.iter().any(is_stopped), "{prompt:?}");
}

#[tokio::test]
async fn a_cancel_after_acceptance_is_still_projected_as_a_stop() {
    let hanging = StreamScript::Hanging(vec![ProviderEvent::ReasoningTextDelta {
        provider_id: Some("rs_1".to_string()),
        delta: "thinking".to_string(),
    }]);
    let prompt =
        prompt_after_a_reply_that_said_nothing(hanging, |tx| tx.send(cancel_current()).unwrap())
            .await;
    assert!(prompt.iter().any(is_stopped), "{prompt:?}");
}
