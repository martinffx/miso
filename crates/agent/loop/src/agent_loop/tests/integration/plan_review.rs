use super::common::*;
use miso_core::projection::PromptTurn;
use miso_core::protocol::{Action, Decision, Reply};
use miso_core::types::PlanDecision;
use uuid::Uuid;

struct Run {
    _dir: tempfile::TempDir,
    _terminal: std::sync::Arc<()>,
    commands: RootCommands,
    observations: ProviderObservations,
    handle:
        tokio::task::JoinHandle<Result<miso_core::types::Session, miso_core::protocol::AgentError>>,
}

fn plan_review_run(connected: bool, streaming: bool) -> Run {
    plan_review_with_history(connected, streaming, "").0
}

fn plan_review_with_history(
    connected: bool,
    streaming: bool,
    history: &str,
) -> (Run, Option<miso_session::WriterFaults>) {
    plan_review_scripted(connected, streaming, history, &[])
}

fn plan_calls(actions: &[&str]) -> Vec<miso_core::provider::types::ProviderEvent> {
    use miso_core::provider::types::ProviderEvent;
    let mut events = Vec::new();
    for arguments in actions {
        let item_id = Uuid::new_v4().to_string();
        events.push(ProviderEvent::ToolCallStarted {
            item_id: item_id.clone(),
            call_id: Uuid::new_v4().to_string(),
            name: "plan".into(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id,
            arguments: arguments.to_string(),
        });
    }
    events
}

/// `after_review` are the plan calls of the response that follows the review's answer.
fn plan_review_scripted(
    connected: bool,
    streaming: bool,
    history: &str,
    after_review: &[&str],
) -> (Run, Option<miso_session::WriterFaults>) {
    use crate::config_owner::ConfigOwner;
    use miso_core::config::ToolLimits;
    use miso_core::config::{ConfigState, ModelNames, ProviderTable};
    use miso_core::provider::types::{ProviderEvent, StopReason};
    use miso_core::types::LiveChange;
    use miso_session::StartupSessionMode;
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let session_origin =
        miso_core::project::SessionOrigin::new(dir.path().to_owned(), dir.path().to_owned())
            .unwrap();
    let workspace = miso_core::project::Project::from_cwd(dir.path()).unwrap();
    let store = miso_session::SessionStore::new(dir.path().to_owned(), workspace, session_origin);
    let (mut live, _) = start_runtime(store, StartupSessionMode::New);
    let state = ConfigState::for_test(Default::default(), &dir.path().join("miso.toml"));
    let owner = ConfigOwner::new(
        state.clone(),
        ProviderTable::built_in(),
        ModelNames::default(),
    );
    live.change(|draft| {
        draft.emit(LiveChange::Config(Arc::new(state)));
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
        draft.apply_decider(|s| s.set_yolo(true)).unwrap();
    });
    let faults = if history.is_empty() {
        None
    } else {
        live.change(|draft| miso_session::add_turn(draft, history));
        Some(live.writer_faults_for_test())
    };
    let id = live.session().id();
    let (commands, rx) = root_channel(id);
    let terminal = std::sync::Arc::new(());
    if connected {
        commands
            .send_command(crate::command::Command::PlanReviews(
                std::sync::Arc::downgrade(&terminal),
            ))
            .unwrap();
    }
    let mut events = plan_calls(&[
        r#"{"action":"write","topic":"test","markdown":"first"}"#,
        r#"{"action":"edit","old_string":"first","new_string":"second"}"#,
        r#"{"action":"request_approval"}"#,
        r#"{"action":"request_approval"}"#,
    ]);
    let done = ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    };
    let first = if streaming {
        StreamScript::Hanging(events)
    } else {
        events.push(done.clone());
        StreamScript::Finite(events)
    };
    let observations = ProviderObservations::default();
    let mut scripts = vec![first];
    if !after_review.is_empty() {
        let mut events = plan_calls(after_review);
        events.push(done.clone());
        scripts.push(StreamScript::Finite(events));
    }
    scripts.push(StreamScript::Finite(vec![done]));
    let provider = ScriptedProvider::new(scripts, observations.clone());
    let mut config = workspace_config(
        rx,
        provider,
        live,
        dir.path().to_owned(),
        ToolLimits::default(),
    );
    config.wiring.config = Some(owner.follow());
    config.wiring.env = miso_core::project::ClientEnv::from_vars([("HOME", dir.path())]);
    config.prompt_modes = miso_core::prompt::PromptModeRegistry::with_configured(vec![
        miso_core::prompt::PromptMode::new("code", "Code", "code system").unwrap(),
        miso_core::prompt::PromptMode::new("plan", "Plan", "plan system").unwrap(),
        miso_core::prompt::PromptMode::new("custom", "Custom", "custom system").unwrap(),
    ]);
    config.mode_id = "plan".into();
    let handle = tokio::spawn(run_agent_loop(config));

    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Yes, I approve. Build it now.".into(),
        })
        .unwrap();

    (
        Run {
            _dir: dir,
            _terminal: terminal,
            commands,
            observations,
            handle,
        },
        faults,
    )
}

#[tokio::test]
async fn plan_review_does_not_depend_on_the_size_of_the_reconnect_snapshot() {
    // Each control character expands to six bytes in the Session Log.
    let history = "\u{1}".repeat(miso_client::MAX_LINE_BYTES / 6 + 1);
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_with_history(true, false, &history).0;
    let session = wait_for_snapshot(10_000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    assert_eq!(review.markdown, "second");
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    commands
        .send(Action::PlanDecision {
            session_id: session.id(),
            review_id: review.review_id,
            decision: PlanDecision::Dismiss,
        })
        .unwrap();
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn plan_review_accepts_only_current_feedback_and_keeps_the_draft() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    assert_eq!(review.markdown, "second");
    assert!(session.auto_approval());
    assert!(session.yolo());
    assert_eq!(
        provider_tool_items(&session.turns()[1])[3].status(),
        miso_core::types::ToolItemStatus::Failed
    );
    let id = session.id();
    let wrong_session = Action::PlanDecision {
        session_id: Uuid::new_v4(),
        review_id: review.review_id,
        decision: PlanDecision::Dismiss,
    };
    assert!(matches!(
        commands.request(wrong_session).await.unwrap(),
        Reply::Rejected { .. }
    ));
    assert!(session.asked_questions().is_empty());
    assert!(session.awaiting_approvals().is_empty());
    assert!(matches!(
        commands
            .request(Action::ToolApproval {
                tool_item_id: review.tool_item_id,
                decision: Decision::Approve { note: None }
            })
            .await
            .unwrap(),
        Reply::Rejected { .. }
    ));
    let feedback = |review_id| Action::PlanDecision {
        session_id: id,
        review_id,
        decision: PlanDecision::Feedback("revise".into()),
    };
    assert!(matches!(
        commands.request(feedback(Uuid::new_v4())).await.unwrap(),
        miso_core::protocol::Reply::Rejected { .. }
    ));
    let reply = commands.request(feedback(review.review_id)).await.unwrap();
    assert!(
        matches!(reply, miso_core::protocol::Reply::Accepted { .. }),
        "{reply:?}"
    );
    wait_for_prompt_count(&observations, 2).await;
    let session = wait_for_snapshot(5000, |s| !s.is_in_flight() && s.plan_review().is_none()).await;
    assert!(matches!(
        commands.request(feedback(review.review_id)).await.unwrap(),
        Reply::Rejected { .. }
    ));
    assert!(session.active_plan().is_some());
    assert!(
        session
            .provider_tool_item(review.tool_item_id)
            .unwrap()
            .model_output()
            .unwrap()
            .contains("revise")
    );
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn plan_review_requires_an_attached_terminal() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(false, false);
    wait_for_prompt_count(&observations, 2).await;
    let session = wait_for_snapshot(5000, |s| !s.is_in_flight()).await;
    assert!(session.plan_review().is_none());
    assert!(
        provider_tool_items(&session.turns()[1])[2]
            .model_output()
            .unwrap()
            .contains("terminal")
    );
    drop(commands);
    handle.await.unwrap().unwrap();
}
#[tokio::test]
async fn plan_review_stops_on_dismiss_or_manual_exit_even_while_streaming() {
    for (streaming, dismiss, save, mode) in [
        (true, false, false, "code"),
        (false, false, false, "code"),
        (false, true, false, "code"),
        (true, false, true, "code"),
        (false, false, true, "code"),
        (false, false, false, "custom"),
    ] {
        let Run {
            _dir,
            _terminal,
            commands,
            observations,
            handle,
        } = plan_review_run(true, streaming);
        let session = wait_for_snapshot(5000, |s| {
            if streaming {
                s.pending_plan_review().is_some()
            } else {
                s.plan_review().is_some()
            }
        })
        .await;
        let action = if dismiss {
            Action::PlanDecision {
                session_id: session.id(),
                review_id: session.plan_review().unwrap().review_id,
                decision: PlanDecision::Dismiss,
            }
        } else if save {
            Action::SetSetting(miso_core::config::Setting::Mode("code".into()))
        } else {
            Action::SetMode(mode.into())
        };
        let reply = commands.request(action).await.unwrap();
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
        let after = wait_for_snapshot(5000, |s| {
            !s.has_active_assistant_turn() && s.active_plan().is_some()
        })
        .await;
        assert_eq!(after.active_plan(), session.active_plan());
        assert!(after.pending_plan_review().is_none());
        assert_eq!(after.live().mode(), if dismiss { "plan" } else { mode });
        assert_eq!(observations.prompts.lock().unwrap().len(), 1);
        drop(commands);
        handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn plan_build_read_failure_returns_to_planning_and_invalidates_the_review() {
    for decision in [PlanDecision::BuildHere, PlanDecision::BuildFresh] {
        for oversized in [true, false] {
            let Run {
                _dir,
                _terminal,
                commands,
                observations,
                handle,
            } = plan_review_run(true, false);
            let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
            let review = session.plan_review().unwrap();
            let build = Action::PlanDecision {
                session_id: session.id(),
                review_id: review.review_id,
                decision: decision.clone(),
            };
            let size = miso_session::PlanFile::MAX_BYTES + 1;
            if oversized {
                std::fs::write(&review.path, "a".repeat(size)).unwrap();
            } else {
                std::fs::remove_file(&review.path).unwrap();
            }
            assert!(matches!(
                commands.request(build.clone()).await.unwrap(),
                Reply::Accepted { .. }
            ));
            let after = wait_for_snapshot(5000, |s| !s.is_in_flight()).await;
            assert_eq!(after.live().mode(), "plan");
            assert_eq!(after.active_plan(), session.active_plan());
            assert!(after.plan_review().is_none());
            let item = after.provider_tool_item(review.tool_item_id).unwrap();
            assert_eq!(item.status(), miso_core::types::ToolItemStatus::Failed);
            if oversized {
                assert!(item.model_output().unwrap().contains("1 MiB"));
                assert_eq!(std::fs::metadata(&review.path).unwrap().len(), size as u64);
            } else {
                assert!(!std::path::Path::new(&review.path).exists());
            }
            std::fs::write(&review.path, &review.markdown).unwrap();
            assert!(matches!(
                commands.request(build).await.unwrap(),
                Reply::Rejected { .. }
            ));
            assert_eq!(observations.prompts.lock().unwrap().len(), 2);
            drop(commands);
            handle.await.unwrap().unwrap();
        }
    }
}

#[tokio::test]
async fn plan_build_rechecks_both_destinations_and_continues_here_once_with_literal_text() {
    for decision in [PlanDecision::BuildHere, PlanDecision::BuildFresh] {
        let Run {
            _dir,
            _terminal,
            commands,
            observations,
            handle,
        } = plan_review_run(true, false);
        let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
        // The configured Plan prompt has no review instructions. Even explicit
        // assent in chat leaves the handoff waiting for the terminal.
        assert_eq!(
            observations.system_contexts.lock().unwrap().as_slice(),
            ["plan system\n"]
        );
        assert_eq!(session.live().mode(), "plan");
        let original = session.plan_review().unwrap();
        let reply = |review_id, decision| Action::PlanDecision {
            session_id: session.id(),
            review_id,
            decision,
        };
        let markdown = format!("/clear\n@missing.rs\n{}\nend\n", "a".repeat(33_000));
        std::fs::write(&original.path, &markdown).unwrap();
        let result = commands
            .request(reply(original.review_id, decision.clone()))
            .await
            .unwrap();
        assert!(matches!(result, Reply::Rejected { .. }));
        let changed = wait_for_snapshot(5000, |s| {
            s.plan_review()
                .is_some_and(|r| r.review_id != original.review_id)
        })
        .await;
        let review = changed.plan_review().unwrap();
        assert_eq!(review.markdown, markdown);
        for stale in [
            PlanDecision::Feedback("late".into()),
            PlanDecision::BuildHere,
        ] {
            assert!(matches!(
                commands
                    .request(reply(original.review_id, stale))
                    .await
                    .unwrap(),
                Reply::Rejected { .. }
            ));
        }
        let build = reply(review.review_id, PlanDecision::BuildHere);
        assert!(matches!(
            commands.request(build.clone()).await.unwrap(),
            Reply::Accepted { .. }
        ));
        wait_for_prompt_count(&observations, 2).await;
        assert!(matches!(
            commands.request(build).await.unwrap(),
            Reply::Rejected { .. }
        ));
        let after = wait_for_snapshot(5000, |s| !s.has_active_assistant_turn()).await;
        assert_eq!(after.live().mode(), "code");
        assert!(after.active_plan().is_none());
        assert_eq!(std::fs::read_to_string(&review.path).unwrap(), markdown);
        let prompts = observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].starts_with(&prompts[0]));
        assert_eq!(
            observations.system_contexts.lock().unwrap().as_slice(),
            ["plan system\n", "code system\n"]
        );
        assert!(prompts[1].iter().any(|turn| matches!(turn,
            PromptTurn::ToolOutput { output, .. } if output.contains(&review.path) && output.ends_with(&markdown)
        )));
        drop(commands);
        handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn plan_write_after_approval_creates_a_new_draft() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_scripted(
        true,
        false,
        "",
        &[
            r#"{"action":"enter"}"#,
            r#"{"action":"write","topic":"test","markdown":"third"}"#,
        ],
    )
    .0;
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    commands
        .send(Action::PlanDecision {
            session_id: session.id(),
            review_id: review.review_id,
            decision: PlanDecision::BuildHere,
        })
        .unwrap();
    wait_for_prompt_count(&observations, 3).await;
    let after = wait_for_snapshot(5000, |s| !s.is_in_flight()).await;
    let next = after.active_plan().expect("a new draft is active");
    assert_ne!(next, session.active_plan().unwrap());
    assert_eq!(std::fs::read_to_string(&review.path).unwrap(), "second");
    let next = std::path::Path::new(&review.path).with_file_name(next.filename());
    assert_eq!(std::fs::read_to_string(next).unwrap(), "third");
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn plan_review_reload_applies_saved_code_and_waits_with_the_draft() {
    use crate::RootReload;
    use crate::command::Command;
    use miso_core::project::ProjectContext;
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let config = session.live().config().unwrap().clone();
    assert_eq!(config.saved.mode, "code");
    let context = ProjectContext {
        origin: miso_core::project::SessionOrigin::new(
            _dir.path().to_owned(),
            _dir.path().to_owned(),
        )
        .unwrap(),
        project: miso_core::project::Project::from_cwd(_dir.path()).unwrap(),
        env: miso_core::project::ClientEnv::from_vars([("HOME", _dir.path())]),
        instructions: Default::default(),
        skills: Default::default(),
        agents: Default::default(),
    };
    commands
        .send_command(Command::Reload(Box::new(RootReload {
            config,
            prompt_modes: mode_registry(),
            context: std::sync::Arc::new(context),
            tool_limits: Default::default(),
            shell_rules: Default::default(),
            config_mcp_rules: Default::default(),
            read_roots: Vec::new(),
            sandbox: std::sync::Arc::new(miso_tools::ShellSandbox::Off),
            max_children: 1,
            changed_providers: Vec::new(),
        })))
        .unwrap();
    let after = wait_for_snapshot(5000, |s| {
        s.live().mode() == "code" && !s.has_active_assistant_turn()
    })
    .await;
    assert_eq!(after.active_plan(), session.active_plan());
    assert!(after.pending_plan_review().is_none());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    drop(commands);
    handle.await.unwrap().unwrap();
}

mod drafts;
mod startup;
