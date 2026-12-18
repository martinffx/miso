use super::*;
use crate::agent::agent_loop::root_subagents::{LaunchGeneration, launch_context_stale};
use crate::agent::agent_loop::submission::append_pending_user_turn;
use crate::agent::types::RunOutcome;
use crate::agent::types::Turn;
use crate::agent::types::UserMessage;
use crate::agent::types::UserTurnStatus;
use crate::agent::types::apply_decider;
use crate::config::ModelId;
use crate::config::ProviderKind;

#[test]
fn child_response_final_answer_excludes_narration_before_the_last_tool_call() {
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemOrigin, ToolItemStatus, TurnStatus,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call-1"));
    let turn = AssistantTurn::for_test(
        TurnStatus::Finalized,
        now,
        vec![
            Item::Response(ResponseItem::for_test("Let me check the file.")),
            Item::Tool(tool),
            Item::Response(ResponseItem::for_test("Based on that, the answer is 42.")),
        ],
    );
    let session = Session::with_turns_for_test(vec![Turn::Assistant(turn)]);

    // A completed outcome keeps only the text after the last tool call.
    assert_eq!(
        ChildRun::default().settle(&session, None),
        RunOutcome::Completed {
            response: "Based on that, the answer is 42.".into()
        }
    );
    // An incomplete/in-progress snapshot keeps everything, unfiltered.
    let interrupted = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Interrupted,
        now,
        vec![
            Item::Response(ResponseItem::for_test("Let me check the file.")),
            Item::Response(ResponseItem::for_test("Based on that, the answer is 42.")),
        ],
    ))]);
    assert_eq!(
        ChildRun::default().settle(&interrupted, None),
        RunOutcome::Cancelled {
            incomplete_response: "Let me check the file.Based on that, the answer is 42.".into()
        }
    );
}

#[test]
fn child_response_falls_back_to_whole_turn_when_nothing_follows_the_last_tool_call() {
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, ToolItem, ToolItemOrigin, ToolItemStatus, TurnStatus,
        fixture_tool_result,
    };
    let now = chrono::Utc::now();
    let tool = ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "file contents".into(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call-1"));
    let turn = AssistantTurn::for_test(
        TurnStatus::Finalized,
        now,
        vec![
            Item::Response(ResponseItem::for_test("Let me check the file.")),
            Item::Tool(tool),
        ],
    );
    let session = Session::with_turns_for_test(vec![Turn::Assistant(turn)]);

    assert_eq!(
        ChildRun::default().settle(&session, None),
        RunOutcome::Completed {
            response: "Let me check the file.".into()
        }
    );
}

/// Table test for `ChildRun::settle`'s precedence: (loop error OR drain error)
/// beats `provider_failure`, which beats `completed`, which beats the
/// `Cancelled` default.
#[test]
fn child_run_settle_precedence_table() {
    fn err(message: &str) -> AgentError {
        AgentError::Other(message.to_string())
    }

    struct Case {
        name: &'static str,
        failure: Option<AgentError>,
        provider_failure: Option<String>,
        completed: bool,
        expected: crate::agent::types::RunOutcome,
    }
    let cases = vec![
        Case {
            name: "loop/drain error wins over provider_failure and completed",
            failure: Some(err("loop failed")),
            provider_failure: Some("provider failed".into()),
            completed: true,
            expected: crate::agent::types::RunOutcome::Failed {
                error: "loop failed".into(),
                incomplete_response: "resp".into(),
            },
        },
        Case {
            name: "provider_failure wins over completed when there is no loop/drain error",
            failure: None,
            provider_failure: Some("provider failed".into()),
            completed: true,
            expected: crate::agent::types::RunOutcome::Failed {
                error: "provider failed".into(),
                incomplete_response: "resp".into(),
            },
        },
        Case {
            name: "completed with no errors is Completed",
            failure: None,
            provider_failure: None,
            completed: true,
            expected: crate::agent::types::RunOutcome::Completed {
                response: "resp".into(),
            },
        },
        Case {
            name: "not completed with no errors is Cancelled",
            failure: None,
            provider_failure: None,
            completed: false,
            expected: crate::agent::types::RunOutcome::Cancelled {
                incomplete_response: "resp".into(),
            },
        },
    ];
    for case in cases {
        use crate::agent::types::{AssistantTurn, Item, ResponseItem, TurnStatus};
        let status = if case.completed {
            TurnStatus::Finalized
        } else {
            TurnStatus::Interrupted
        };
        let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
            status,
            chrono::Utc::now(),
            vec![Item::Response(ResponseItem::for_test("resp"))],
        ))]);
        let mut child_run = ChildRun::default();
        if let Some(failure) = &case.provider_failure {
            child_run.observe(&provider_call::CallOutcome {
                failure: Some(failure.clone()),
                ..Default::default()
            });
        }
        let outcome = child_run.settle(&session, case.failure.as_ref());
        assert_eq!(outcome, case.expected, "case: {}", case.name);
    }
}

/// `launch_context_stale` is the pure gate behind "rebuild and refresh the
/// child launch context only when something it depends on actually changed"
/// (see `RootSubagents::refresh_if_stale`'s use of it). Exercising it directly, rather than
/// only by counting refreshes through a full loop run, is what lets
/// `RootSubagents` drop its `#[cfg(test)]` `refresh_calls` counter: the
/// skip-when-unchanged guarantee lives here, deterministically, instead of
/// behind an internal call counter.
#[test]
fn launch_context_stale_first_call_and_on_any_generation_change() {
    let session = uuid::Uuid::new_v4();
    let other_session = uuid::Uuid::new_v4();
    let model = |provider, name| ModelId::from_legacy(provider, name);
    let model_a = model(ProviderKind::OpenAi, "model-a");
    let base: LaunchGeneration = (session, model_a.clone(), "mode-a".into(), 0);

    assert!(
        launch_context_stale(None, &base),
        "the first call always refreshes"
    );
    assert!(
        !launch_context_stale(Some(&base), &base),
        "an unchanged generation must not refresh"
    );
    assert!(launch_context_stale(
        Some(&base),
        &(other_session, model_a.clone(), "mode-a".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(
            session,
            model(ProviderKind::OpenAi, "model-b"),
            "mode-a".into(),
            0
        )
    ));
    assert!(
        launch_context_stale(
            Some(&base),
            &(
                session,
                model(ProviderKind::OpenRouter, "model-a"),
                "mode-a".into(),
                0
            )
        ),
        "a provider change alone invalidates the launch context"
    );
    assert!(launch_context_stale(
        Some(&base),
        &(session, model_a.clone(), "mode-b".into(), 0)
    ));
    assert!(launch_context_stale(
        Some(&base),
        &(session, model_a.clone(), "mode-a".into(), 1)
    ));
}

/// Converted via `LoopHarness::root_resumed`, which drives activation
/// (`prepare_activated_session`) through the loop's real startup path. The
/// "cancel" case swaps in a `HoldTool` registered under the name `"skill"`
/// in place of the real `SkillTool`: cancellation must land while the load
/// is still in flight to exercise the same code path the original
/// private-helper test hit by calling `scheduler.cancel()` before ever
/// draining an event, and the real `SkillTool` reads a tiny local file fast
/// enough that racing a `Action::Cancel` against it without a pause point
/// would be flaky. `Action::Cancel`'s handler calls
/// `restore_cancelled_materialization` for any turn still `Materializing`
/// regardless of whether its tool call already reached `Running`, so this
/// still exercises the real production cancellation path.
#[tokio::test]
async fn skill_preparation_checkpoints_success_rejection_and_cancellation() {
    for outcome in ["success", "missing", "cancel"] {
        let workspace = tempfile::tempdir().unwrap();
        let package = workspace.path().join(".agents/skills/review");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: review\ndescription: Review\n---\nFull instructions",
        )
        .unwrap();
        let limits = ToolLimits::default();
        if outcome == "missing" {
            std::fs::remove_file(package.join("SKILL.md")).unwrap();
        }

        let state = Arc::new(tempfile::tempdir().unwrap());
        let store = SessionStore::for_test(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        )
        .keeping(&state);
        let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut session = runtime.session().clone();
        let text = "/review plain arguments";
        let message = UserMessage::with_skill(
            text,
            crate::agent::types::SkillRequest {
                name: "review".into(),
                arguments: "plain arguments".into(),
            },
        );
        // Activation of a never-submitted request follows the same preparation path.
        apply_decider(&mut session, |s| s.create_pending_user_turn(message)).unwrap();
        let session_id = session.id();
        seed(&store, &session);

        let mut tools = crate::tool::file_tools(workspace.path(), &limits).unwrap();
        let hold = if outcome == "cancel" {
            let hold = Arc::new(HoldTool::new("skill"));
            tools.push(hold.clone() as Arc<dyn crate::tool::Tool>);
            Some(hold)
        } else {
            let catalog =
                crate::skills::SkillCatalog::discover(None, workspace.path(), None, &limits);
            tools.push(Arc::new(crate::tool::SkillTool::new(
                Arc::new(catalog),
                &limits,
            )));
            None
        };

        let mut harness = LoopHarness::root_resumed(
            state,
            store,
            session_id,
            inert_provider(),
            Arc::new(inert_provider()),
            tools,
        );

        let mut cancel_reply = None;
        if let Some(hold) = &hold {
            tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
                .await
                .unwrap();
            cancel_reply = Some(harness.request(harness.cancel_action()));
            hold.release.notify_one();
        }

        if outcome == "success" {
            let ready = harness
                .session_until(|session| session.has_ready_user_turn())
                .await;
            let session = ready;
            let Turn::User(user) = &*session.turns()[0] else {
                panic!("user")
            };
            assert_eq!(user.tool_items()[0].name(), "skill");
            assert_eq!(user.tool_items()[0].output(), Some("Full instructions"));
            // The snapshot must not get ahead of the durable checkpoint: the
            // stored record already holds the materialized skill result. (Its
            // turn status may have moved on to a provider attempt by now, so
            // only the persisted result is asserted.)
            let record = harness.record(harness.id).await;
            let Turn::User(stored) = &*record.turns()[0] else {
                panic!("stored user turn")
            };
            assert_eq!(stored.tool_items()[0].output(), Some("Full instructions"));
        } else {
            let restored = harness
                .session_until(|session| !session.pending_restorations().is_empty())
                .await;
            assert_eq!(restored.pending_restorations()[0].items, [text]);
            // The Cancel's reply names what it restored, for the Client that sent it.
            if let Some(reply) = cancel_reply {
                let reply = tokio::time::timeout(std::time::Duration::from_secs(2), reply)
                    .await
                    .unwrap()
                    .unwrap();
                let crate::agent::protocol::Reply::Accepted {
                    outcome: Some(crate::agent::protocol::Outcome::Restored { turn_ids }),
                    ..
                } = reply
                else {
                    panic!("the Cancel's reply names the restoration: {reply:?}");
                };
                assert_eq!(turn_ids, [restored.pending_restorations()[0].turn_id]);
            }
            // The restored text is back in the composer and the live Session has no turns. Until
            // the UI acknowledges the restoration, a record may remain only to hold it: either the
            // restoration itself or the Materializing turn that resume recovers into one.
            assert!(harness.session().turns().is_empty());
            harness.flush().await;
            if let Ok(record) = harness.store.read(harness.id) {
                assert!(
                    !record.session.pending_restorations().is_empty()
                        || record.session.turns().iter().any(|turn| matches!(
                            turn.as_user().map(|user| user.status()),
                            Some(UserTurnStatus::Materializing)
                        ))
                );
            }
            // Once acknowledged, the root has no turns and no record, so `--continue` cannot
            // resume the rejected request.
            harness.send(Action::AcknowledgeRestoration {
                session_id: harness.id,
                turn_ids: restored
                    .pending_restorations()
                    .iter()
                    .map(|turn| turn.turn_id)
                    .collect(),
            });
            harness
                .session_until(|session| session.pending_restorations().is_empty())
                .await;
            harness.flush().await;
            assert!(harness.store.read(harness.id).is_err());
            assert!(harness.store.latest().unwrap().is_none());
        }
    }
}

#[test]
fn skill_steering_invalidates_ready_before_checkpoint() {
    let mut session = Session::new();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    let mut draft = SessionDraft::new(session);
    append_pending_user_turn(
        None,
        &mut draft,
        UserMessage::with_skill(
            "/review",
            crate::agent::types::SkillRequest {
                name: "review".into(),
                arguments: String::new(),
            },
        ),
    )
    .unwrap();
    let session = draft.into_parts().0;
    assert!(
        !session.has_ready_user_turn(),
        "skill-only steering must prepare before inference"
    );
}
