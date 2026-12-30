use super::common::*;
use miso_core::projection::PromptTurn;
use miso_core::protocol::{Action, Decision, Reply};
use miso_core::types::{ApprovalNote, ApprovedPlan, BuildContext, PlanDecision};
use uuid::Uuid;

const CHANGED: &str = "The plan changed on disk. Read it again before deciding.";

fn approve(context: BuildContext) -> PlanDecision {
    PlanDecision::Approve {
        context,
        note: None,
    }
}

fn note(text: &str) -> ApprovalNote {
    ApprovalNote::parse(text).unwrap()
}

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

fn store_at(dir: &std::path::Path) -> miso_session::SessionStore {
    let session_origin =
        miso_core::project::SessionOrigin::new(dir.to_owned(), dir.to_owned()).unwrap();
    let workspace = miso_core::project::Project::from_cwd(dir).unwrap();
    miso_session::SessionStore::new(dir.to_owned(), workspace, session_origin)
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
    let store = store_at(dir.path());
    let (mut live, _) = start_runtime(store, StartupSessionMode::New);
    let mut state = ConfigState::for_test(Default::default(), &dir.path().join("miso.toml"));
    let saved = Arc::make_mut(&mut state.saved);
    saved.decision_model = Some(saved.model.clone());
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
    let providers = crate::fake_providers::FakeProviders::shared(
        |_| Box::pin(std::future::pending()),
        Vec::new,
        |_| miso_core::credentials::CredentialStatus::Available,
    );
    let (auto, toggle) =
        crate::agent_loop::review_outcomes::AutoApproval::from_providers(providers, &owner);
    config.wiring.auto_approval = Some(auto);
    config.wiring.auto_approval_toggle = Some(toggle);
    let (reader, writer) = miso_core::shell_permissions::ShellPermissions::new(
        Default::default(),
        Default::default(),
        miso_core::workspace_scope::WorkspaceScope::new(dir.path().to_owned()),
    );
    config.wiring.rules = miso_core::shell_permissions::LoopRules::Root { reader, writer };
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
        decision: PlanDecision::Revise(note("revise")),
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
    assert_eq!(
        session
            .provider_tool_item(review.tool_item_id)
            .unwrap()
            .model_output()
            .unwrap(),
        PlanDecision::revision_result("revise")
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
    for decision in [approve(BuildContext::Keep), approve(BuildContext::Clear)] {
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
                assert!(!item.model_output().unwrap().contains("Ask the user"));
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

/// Approves with a clean context as the Daemon does, giving the reply and the destination.
fn build_fresh(
    commands: &RootCommands,
    session_id: Uuid,
    review_id: Uuid,
    text: Option<&str>,
) -> (
    tokio::sync::oneshot::Receiver<Reply>,
    tokio::sync::mpsc::Receiver<(
        Box<crate::command::BuildStart>,
        miso_core::protocol::ReplySender,
    )>,
) {
    let (reply, result) = miso_core::protocol::ReplySender::channel();
    let (destination, approved) = tokio::sync::mpsc::channel(1);
    commands
        .send_command(crate::command::Command::BuildFresh {
            request_id: Uuid::new_v4(),
            session_id,
            review_id,
            reply,
            destination,
            note: text.map(note),
        })
        .unwrap();
    (result, approved)
}

#[tokio::test]
async fn plan_build_rechecks_the_file_and_gives_the_reason_in_both_contexts() {
    for context in [BuildContext::Keep, BuildContext::Clear] {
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
        let result = match context {
            BuildContext::Keep => commands
                .request(reply(original.review_id, approve(context)))
                .await
                .unwrap(),
            BuildContext::Clear => {
                let (result, mut approved) =
                    build_fresh(&commands, session.id(), original.review_id, None);
                assert!(approved.recv().await.is_none());
                result.await.unwrap()
            }
        };
        assert_eq!(
            result,
            Reply::Failed {
                message: CHANGED.into()
            }
        );
        let changed = wait_for_snapshot(5000, |s| {
            s.plan_review()
                .is_some_and(|r| r.review_id != original.review_id)
        })
        .await;
        let review = changed.plan_review().unwrap();
        assert_eq!(review.markdown, markdown);
        assert_eq!(changed.live().mode(), "plan");
        assert_eq!(observations.prompts.lock().unwrap().len(), 1);
        for stale in [
            PlanDecision::Revise(note("late")),
            approve(BuildContext::Keep),
        ] {
            assert!(matches!(
                commands
                    .request(reply(original.review_id, stale))
                    .await
                    .unwrap(),
                Reply::Rejected { .. }
            ));
        }
        // The new review is in the Session Log, though the request that found it failed.
        // The log is written on a thread, so the lines can land after the reply.
        let store = store_at(_dir.path());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while store.read(session.id()).unwrap().session.plan_review() != Some(review) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the new review was never logged");
        let build = reply(review.review_id, approve(BuildContext::Keep));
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
async fn the_note_reaches_the_model_after_the_plan_and_never_the_file() {
    const NOTED: &str = "second\n\n## Note from the user\n\nsmall steps";
    for context in [BuildContext::Keep, BuildContext::Clear] {
        let Run {
            _dir,
            _terminal,
            commands,
            observations,
            handle,
        } = plan_review_run(true, false);
        let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
        let review = session.plan_review().unwrap();
        match context {
            BuildContext::Keep => {
                let build = Action::PlanDecision {
                    session_id: session.id(),
                    review_id: review.review_id,
                    decision: PlanDecision::Approve {
                        context,
                        note: Some(note("small steps")),
                    },
                };
                assert!(matches!(
                    commands.request(build).await.unwrap(),
                    Reply::Accepted { .. }
                ));
                wait_for_prompt_count(&observations, 2).await;
                let prompts = observations.prompts.lock().unwrap().clone();
                assert!(prompts[1].iter().any(|turn| matches!(turn,
                    PromptTurn::ToolOutput { output, .. } if output.ends_with(NOTED)
                )));
                let after = wait_for_snapshot(5000, |s| !s.has_active_assistant_turn()).await;
                let output = after
                    .provider_tool_item(review.tool_item_id)
                    .unwrap()
                    .result()
                    .and_then(|result| result.output().cloned())
                    .unwrap();
                assert_eq!(
                    ApprovedPlan::from_output(&output),
                    Some(ApprovedPlan {
                        path: review.path.clone(),
                        markdown: "second".into(),
                        note: Some(note("small steps")),
                    })
                );
            }
            BuildContext::Clear => {
                let (result, mut approved) = build_fresh(
                    &commands,
                    session.id(),
                    review.review_id,
                    Some("small steps"),
                );
                let (start, confirm) = approved.recv().await.unwrap();
                let instruction = start.plan.instruction();
                assert!(instruction.ends_with(NOTED), "{instruction}");
                confirm.send(Reply::Failed {
                    message: "not now".into(),
                });
                assert!(matches!(result.await.unwrap(), Reply::Failed { .. }));
            }
        }
        assert_eq!(std::fs::read_to_string(&review.path).unwrap(), "second");
        drop(commands);
        handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn neither_chat_yolo_nor_auto_approval_approves_a_plan() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    // The review opens with both on, so each toggle is a change.
    for action in [
        Action::SetYolo(false),
        Action::SetYolo(true),
        Action::SetAutoApproval(false),
        Action::SetAutoApproval(true),
    ] {
        let reply = commands.request(action).await.unwrap();
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
        assert_eq!(attached_now().plan_review(), Some(review));
    }
    for action in [
        Action::ToolApproval {
            tool_item_id: review.tool_item_id,
            decision: Decision::Approve { note: None },
        },
        Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Approved. Build it now.".into(),
        },
    ] {
        commands.request(action).await.unwrap();
        assert_eq!(attached_now().plan_review(), Some(review));
    }
    drop(commands);
    let after = handle.await.unwrap().unwrap();
    assert_eq!(after.live().mode(), "plan");
    assert_eq!(after.active_plan(), session.active_plan());
    let prompts = format!("{:?}", observations.prompts.lock().unwrap());
    assert!(
        !prompts.contains("Implement the approved plan"),
        "{prompts}"
    );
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
            decision: approve(BuildContext::Keep),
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

mod build;
mod drafts;
mod refresh;
mod startup;
