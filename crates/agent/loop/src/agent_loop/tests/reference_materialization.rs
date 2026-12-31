use super::*;
use crate::agent_loop::submission::append_pending_user_turn;
use miso_core::types::ToolItemStatus;
use miso_core::types::Turn;
use miso_core::types::UserMessage;
use miso_core::types::UserTurnStatus;
use miso_core::types::apply_certain_decider;
use miso_core::types::apply_decider;

/// A store+session pre-persisted at `workspace` (so files placed there before
/// the loop starts are visible to it once resumed), ready for
/// `LoopHarness::root_resumed`. `LoopHarness::root` builds its own anonymous
/// tempdir internally and never exposes it, so tests that need a real project
/// workspace (actual files on disk for `@mention` materialization) construct
/// the store themselves and resume it instead.
fn seeded_root(workspace: &std::path::Path) -> (Arc<tempfile::TempDir>, SessionStore, uuid::Uuid) {
    let state = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace).unwrap(),
    )
    .keeping(&state);
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = runtime.session().clone();
    let id = session.id();
    seed(&store, &session);
    (state, store, id)
}

#[test]
fn checkpointed_append_cannot_recover_as_ready_before_reading_new_reference() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = runtime.session().clone();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
    let mut draft = SessionDraft::new(session);
    append_pending_user_turn(None, &mut draft, UserMessage::new("also @missing.txt")).unwrap();
    let session = draft.into_parts().0;
    seed(&store, &session);

    let recovered = LiveSession::start_mode(store, StartupSessionMode::Resume(session.id()))
        .unwrap()
        .session()
        .clone();
    assert!(
        !recovered.has_ready_user_turn(),
        "unread references must not be provider eligible"
    );
}

/// User-owned variant: a `@path` mention materializes through the registered
/// `"read"` tool, so a `HoldTool` under that name pauses the materialization read. Once released,
/// the finished result reaches the record and the read ran exactly once.
#[tokio::test]
async fn completed_user_owned_outcomes_are_saved_without_re_running_the_read() {
    let read = Arc::new(HoldTool::new("read"));
    let harness = LoopHarness::root(
        inert_provider(),
        Arc::new(inert_provider()),
        vec![read.clone() as Arc<dyn miso_core::tool::Tool>],
    );

    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "read @context.txt".into(),
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
        .await
        .unwrap();
    let user_read_status = |session: &Session| {
        session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .find_map(|turn| match turn {
                Turn::User(user) => user.tool_items().front().map(|item| item.status()),
                _ => None,
            })
    };
    read.release.notify_one();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if user_read_status(&harness.record(harness.id).await) == Some(ToolItemStatus::Completed) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "completed read never reached disk"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(read.executions(), 1, "the read must run exactly once");
}

/// Provider-owned variant of the completed-outcome scenario; the user-owned
/// (materialization-read) counterpart is
/// `completed_user_owned_outcomes_are_saved_without_re_running_the_read`.
#[tokio::test]
async fn completed_outcomes_are_saved_with_the_captured_result() {
    let hold = Arc::new(HoldTool::new("hold"));
    let harness = LoopHarness::root(
        HoldToolCallProvider(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn miso_core::tool::Tool>],
    );

    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "call the hold tool".into(),
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    hold.release.notify_one();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let status = harness
            .record(harness.id)
            .await
            .turns()
            .iter()
            .map(|turn| &**turn)
            .find_map(|turn| match turn {
                Turn::Assistant(assistant) => {
                    assistant.items().iter().find_map(|item| match &**item {
                        miso_core::types::Item::Tool(tool) if tool.name() == "hold" => {
                            Some(tool.status())
                        }
                        _ => None,
                    })
                }
                _ => None,
            });
        if status == Some(ToolItemStatus::Completed) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "completed tool never reached disk"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(hold.executions(), 1, "the tool must run exactly once");
    // The saved result is the one the tool returned.
    let stored = harness.record(harness.id).await;
    let persisted_output = stored
        .turns()
        .iter()
        .map(|turn| &**turn)
        .find_map(|turn| match turn {
            Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
                miso_core::types::Item::Tool(tool) if tool.name() == "hold" => tool.output(),
                _ => None,
            }),
            _ => None,
        });
    assert_eq!(persisted_output, Some("held"));
}

#[tokio::test]
async fn agent_mentions_enqueue_without_materialization_and_force_colliding_file_reads() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("general"), "file contents").unwrap();
    let (state, store, session_id) = seeded_root(workspace.path());
    let tools = miso_tools::file_tools(workspace.path(), &ToolLimits::default()).unwrap();
    let mut harness = LoopHarness::root_resumed(
        state,
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        tools,
    );

    // "general" also names a built-in agent (`LoopHarness::root` always wires
    // the default `AgentCatalog`), so a bare `@general` mention must resolve
    // as an agent reference and never enter file materialization.
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "Ask @general to inspect this".into(),
    });
    let ready = harness
        .session_until(|session| !session.turns().is_empty())
        .await;
    let session = ready;
    let Turn::User(user) = &*session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.items()[0].text(), "Ask @general to inspect this");
    assert!(
        user.tool_items().is_empty() && user.status() != UserTurnStatus::Materializing,
        "agent-only text must not enter file materialization"
    );

    // An explicit `./` prefix is the escape hatch for a collision with an
    // agent name: it must still schedule a real file read for the new turn.
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "also @./general".into(),
    });
    // The read's tool item is what the explicit ./ leaves on the turn. `Materializing` itself
    // is transient: the loop can finish the read before a waiter is polled, so a wait for it
    // times out intermittently.
    harness
        .session_until(|session| matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if !user.tool_items().is_empty()))
        .await;
}

/// Converted via `LoopHarness::root_resumed` rather than stepping the
/// scheduler by hand. `mark_user_turn_ready` itself doesn't close the
/// accumulation window, but `select_ready_user_turns` does once the loop starts
/// a provider call for the Ready turn -- so this test relies on the second
/// enqueue being handled before the first read settles and the turn starts
/// submitting. It is queued before the spawned loop first runs on the
/// current-thread test runtime, which makes that ordering hold in practice;
/// it is not forced by a pause point. If this ever times out, suspect that
/// ordering rather than the accumulation rule.
#[tokio::test]
async fn activated_pending_references_keep_accumulating_while_reads_are_running() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("first.txt"), "first").unwrap();
    std::fs::write(workspace.path().join("second.txt"), "second").unwrap();
    let state = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    )
    .keeping(&state);
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = runtime.session().clone();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("@first.txt"))
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.record_mode("code"));
    let session_id = session.id();
    seed(&store, &session);

    let tools = miso_tools::file_tools(workspace.path(), &ToolLimits::default()).unwrap();
    let mut harness = LoopHarness::root_resumed(
        state,
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        tools,
    );

    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "also @second.txt".into(),
    });

    let ready = harness
        .session_until(|session| matches!(session.turns().iter().map(|turn| &**turn).collect::<Vec<_>>().as_slice(), [Turn::User(user)]
                    if user.status() == UserTurnStatus::Ready && user.items().len() == 2))
        .await;
    let session = ready;
    let Turn::User(user) = &*session.turns()[0] else {
        unreachable!()
    };
    assert_eq!(user.id(), turn_id);
    assert_eq!(user.status(), UserTurnStatus::Ready);
    assert_eq!(user.items().len(), 2);
    assert_eq!(user.tool_items().len(), 2);
    session.assert_round_trips_for_test();
}

#[tokio::test]
async fn rejected_text_is_kept_as_a_restoration_in_the_published_session() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());

    let submission_id = uuid::Uuid::new_v4();
    harness.send(Action::SubmitComposer {
        submission_id,
        text: "keep @../invalid.txt".into(),
    });
    // A turn with only an invalid reference is rejected wholesale: the turn is gone and its
    // text is kept as a pending restoration in the published Session. The submission's request
    // finished first, so the Session Log exists and keeps the restoration until it is acknowledged.
    let published = harness
        .session_until(|session| !session.pending_restorations().is_empty())
        .await;
    assert!(published.turns().is_empty());
    assert_eq!(
        published.pending_restorations()[0].items,
        ["keep @../invalid.txt"]
    );
    harness.flush().await;

    let stored = harness.store.read(harness.id).unwrap().session;
    assert!(stored.turns().is_empty());
    assert_eq!(
        stored.pending_restorations()[0].items,
        ["keep @../invalid.txt"]
    );
}

#[tokio::test]
async fn oversized_input_is_rejected_without_mutation_and_agent_can_continue() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());

    let oversized = harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "é".repeat(32_001),
    });
    assert_eq!(
        super::super::provider_switch_tests::answer(oversized).await,
        Err(Rejection::TooLarge)
    );
    harness.flush().await;
    assert!(
        harness.store.read(harness.id).is_err(),
        "oversized input must not persist a turn"
    );

    let accepted = harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "é".repeat(32_000),
    });
    assert!(
        super::super::provider_switch_tests::answer(accepted)
            .await
            .is_ok()
    );
    assert_eq!(
        harness.record(harness.id).await.turns().len(),
        1,
        "the agent can continue after a rejected submission"
    );
}

/// A follower of a fresh root sees the lines that restore a rejected submission's text before the
/// Live Change that reports the rejection: the submission's request finishes before its file
/// references are prepared, so the rejection is written outside it.
#[tokio::test]
async fn a_follower_sees_the_restoration_lines_before_the_preparation_failure() {
    use super::request_replies::{reply_of, send_request};
    use miso_core::protocol::Reply;
    use miso_core::session_log::SessionUpdate;
    use miso_core::types::LiveChange;
    use miso_core::types::event::{SessionEvent, SessionField};

    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let mut follower = harness.feed.attach(None).await.unwrap();
    let submission_id = uuid::Uuid::new_v4();
    let reply = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::SubmitComposer {
            submission_id,
            text: "keep @/etc/hosts".into(),
        },
    ))
    .await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");

    let mut restored_before_failure = false;
    loop {
        let update = tokio::time::timeout(std::time::Duration::from_secs(3), follower.recv())
            .await
            .expect("the PreparationFailed reaches the follower")
            .unwrap()
            .expect("the feed stays open");
        match update {
            SessionUpdate::Committed(lines) => {
                restored_before_failure |= lines.iter().any(|line| {
                    matches!(
                        &line.event,
                        SessionEvent::SessionSet(SessionField::Restorations(restorations))
                            if !restorations.is_empty()
                    )
                });
            }
            SessionUpdate::Live {
                change:
                    LiveChange::PreparationFailed {
                        submission_id: id, ..
                    },
                ..
            } if id == submission_id => break,
            _ => {}
        }
    }
    assert!(
        restored_before_failure,
        "the lines restoring the text precede the PreparationFailed"
    );
}

/// A Cancel before the model's first event takes back the message in flight and a follow-up still
/// reading files, in the order they were typed.
#[tokio::test]
async fn cancel_before_the_first_event_restores_the_materializing_follow_up_with_the_rest() {
    let read = Arc::new(HoldTool::new("read"));
    // The stream of a call stays open, with no event, while `calls` holds its sender.
    let (provider_calls, _calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(provider_calls),
        Arc::new(inert_provider()),
        vec![read.clone() as Arc<dyn miso_core::tool::Tool>],
    );
    let submit = |text: &str| Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    };
    harness.send(submit("first"));
    harness
        .session_until(|session| session.has_submitting_user_turn())
        .await;
    harness.send(submit("second @context.txt"));
    tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
        .await
        .unwrap();

    let reply = harness.request(harness.cancel_action());
    // The held read ends once the Cancel has stopped it.
    read.release.notify_one();
    let restored = harness
        .session_until(|session| session.pending_restorations().len() == 2)
        .await;

    let texts: Vec<_> = restored
        .pending_restorations()
        .iter()
        .map(|turn| turn.items.clone())
        .collect();
    assert_eq!(texts, [vec!["first"], vec!["second @context.txt"]]);
    assert!(restored.turns().is_empty());
    let reply = tokio::time::timeout(std::time::Duration::from_secs(2), reply)
        .await
        .unwrap()
        .unwrap();
    let miso_core::protocol::Reply::Accepted {
        outcome: Some(miso_core::protocol::Outcome::Restored { turn_ids }),
        ..
    } = reply
    else {
        panic!("the Cancel's reply names the restorations: {reply:?}");
    };
    let expected: Vec<_> = restored
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
        .collect();
    assert_eq!(turn_ids, expected);
}
