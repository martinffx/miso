use super::*;
use miso_core::config::ToolLimits;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_session::StartupSessionMode;

#[tokio::test]
async fn plan_exit_cancels_the_call_before_the_stream_opens() {
    let dir = tempfile::tempdir().unwrap();
    let (live, _) = start_runtime(session_store(dir.path()), StartupSessionMode::New);
    let (commands, rx) = root_channel(live.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        prompt_modes: mode_registry(),
        mode_id: "plan".into(),
        ..workspace_config(
            rx,
            BlockingStartupProvider,
            live,
            dir.path().to_owned(),
            ToolLimits::default(),
        )
    }));
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "please plan".into(),
        })
        .unwrap();
    wait_for_snapshot(5000, |s| s.has_submitting_user_turn()).await;
    commands
        .request(Action::SetMode("code".into()))
        .await
        .unwrap();
    let after = wait_for_snapshot(5000, |s| s.live().mode() == "code").await;
    assert!(!after.has_submitting_user_turn());
    assert!(!after.pending_restorations().is_empty());
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn plan_destination_refuses_a_broken_log_before_inference() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (live, _) = start_runtime(store.clone(), StartupSessionMode::New);
    std::fs::create_dir_all(store.session_path(live.session().id())).unwrap();
    let (commands, rx) = root_channel(live.session().id());
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        prompt_modes: mode_registry(),
        ..workspace_config(
            rx,
            provider,
            live,
            dir.path().to_owned(),
            ToolLimits::default(),
        )
    }));
    let (reply, result) = miso_core::protocol::ReplySender::channel();
    commands
        .send_command(crate::command::Command::StartPlan {
            start: Box::new(crate::command::BuildStart {
                plan: ApprovedPlan {
                    path: "/plans/draft.md".into(),
                    markdown: "build the plan".into(),
                    note: None,
                },
                yolo: false,
                auto_approval: false,
            }),
            reply,
        })
        .unwrap();
    assert!(matches!(result.await.unwrap(), Reply::Failed { .. }));
    drop(commands);
    handle.await.unwrap().unwrap();
    assert!(observations.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn plan_fresh_acceptance_ends_review_even_when_source_logging_fails() {
    use miso_core::protocol::{Outcome, ReplySender};
    let (run, faults) = plan_review_with_history(true, false, "earlier work");
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review_id = session.plan_review().unwrap().review_id;
    faults.unwrap().fail_write_after(0);
    std::fs::write(&session.plan_review().unwrap().path, "changed draft").unwrap();
    let refresh = run
        .commands
        .request(Action::PlanDecision {
            session_id: session.id(),
            review_id,
            decision: approve(BuildContext::Keep),
        })
        .await
        .unwrap();
    assert_eq!(
        refresh,
        Reply::Failed {
            message: CHANGED.into()
        }
    );
    let review_id = attached_now().plan_review().unwrap().review_id;
    assert_ne!(review_id, session.plan_review().unwrap().review_id);
    wait_for_published(5000, |s| {
        s.live()
            .error()
            .is_some_and(|e| e.to_string().contains("no longer being saved"))
    })
    .await;
    let (reply, result) = ReplySender::channel();
    let (destination, mut approved) = tokio::sync::mpsc::channel(1);
    run.commands
        .send_command(crate::command::Command::BuildFresh {
            request_id: Uuid::new_v4(),
            session_id: session.id(),
            review_id,
            reply,
            destination,
            note: None,
        })
        .unwrap();
    let (start, confirm) = approved.recv().await.unwrap();
    assert_eq!(start.plan.markdown, "changed draft");
    confirm.send(Reply::Accepted {
        seqs: 1..=1,
        outcome: Some(Outcome::UserTurn),
    });
    let response = result.await.unwrap();
    assert!(matches!(response, Reply::Failed { .. }), "{response:?}");
    let after = attached_now();
    assert!(after.active_plan().is_none());
    assert!(!after.has_active_assistant_turn());
    assert!(after.live().error().is_some());
    assert!(after.pending_plan_review().is_none());
    let (reply, result) = ReplySender::channel();
    let (destination, mut retry) = tokio::sync::mpsc::channel(1);
    run.commands
        .send_command(crate::command::Command::BuildFresh {
            request_id: Uuid::new_v4(),
            session_id: session.id(),
            review_id,
            reply,
            destination,
            note: None,
        })
        .unwrap();
    assert!(retry.recv().await.is_none());
    assert!(matches!(result.await.unwrap(), Reply::Rejected { .. }));
    assert!(matches!(
        run.commands
            .request(Action::PlanDecision {
                session_id: session.id(),
                review_id,
                decision: approve(BuildContext::Clear)
            })
            .await
            .unwrap(),
        Reply::Rejected { .. }
    ));
    drop(run.commands);
    let _ = run.handle.await.unwrap();
}

#[tokio::test]
async fn plan_exit_restores_a_submission_held_by_a_config_save() {
    use crate::config_owner::ConfigOwner;
    use miso_core::config::{ConfigState, ModelNames, ProviderTable};
    use miso_core::types::LiveChange;
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let (mut live, _) = start_runtime(session_store(dir.path()), StartupSessionMode::New);
    let state = ConfigState::for_test(Default::default(), &dir.path().join("miso.toml"));
    let owner = ConfigOwner::new(
        state.clone(),
        ProviderTable::built_in(),
        ModelNames::default(),
    );
    live.change(|draft| {
        draft.emit(LiveChange::Config(Arc::new(state)));
    });

    let (commands, rx) = root_channel(live.session().id());
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let mut config = workspace_config(
        rx,
        provider,
        live,
        dir.path().to_owned(),
        ToolLimits::default(),
    );
    config.prompt_modes = mode_registry();
    config.wiring.config = Some(owner.follow());
    // Commands are served before the completed save is taken. Prequeue the
    // submit and exit so both arrive while the fresh provider call is held.
    commands
        .send(Action::SetSetting(miso_core::config::Setting::Mode(
            "plan".into(),
        )))
        .unwrap();
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "please plan".into(),
        })
        .unwrap();
    commands.send(Action::SetMode("code".into())).unwrap();
    let handle = tokio::spawn(run_agent_loop(config));
    commands
        .request(Action::SetMode("code".into()))
        .await
        .unwrap();
    let after = attached_now();
    assert_eq!(after.live().mode(), "code");
    assert!(!after.pending_restorations().is_empty());
    drop(commands);
    handle.await.unwrap().unwrap();
    assert!(observations.prompts.lock().unwrap().is_empty());
}
