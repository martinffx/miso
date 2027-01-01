use super::*;
use miso_core::types::TurnId;
use miso_core::types::UserTurn;

fn external_session() -> Session {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.bind_acp(
            miso_core::config::ProviderId::new("script").unwrap(),
            "same".to_string().try_into().unwrap(),
        )
    })
    .unwrap();
    session
}

#[test]
fn either_child_runtime_leaves_one_safe_result_after_a_crash_before_submission() {
    use miso_core::types::{ResultDeliveryState, RunOutcome};
    for mut parent in [Session::new(), external_session()] {
        let native = matches!(parent.runtime(), miso_core::types::SessionRuntime::Native);
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(dir.path().into(), project());
        let mut draft = SessionDraft::new(parent);
        crate::live_session::add_turn(&mut draft, "delegate");
        draft.start_assistant_turn().unwrap();
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
        draft.apply_certain_decider(|s| s.record_mode("code"));
        parent = draft.into_parts().0;
        seed(&store, &parent);
        for session in [Session::new(), external_session()] {
            let mut child = delegated(session, parent.id());
            apply_decider(&mut child, |s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap();
            seed(&store, &child);
        }
        for _ in 0..2 {
            let live =
                LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(parent.id()))
                    .unwrap();
            let deliveries: Vec<_> = live
                .session()
                .turns()
                .iter()
                .filter_map(|turn| match &**turn {
                    Turn::DelegatedResult(turn) => Some(turn.attribution().delivery),
                    _ => None,
                })
                .collect();
            let expected = if native {
                ResultDeliveryState::Submitting
            } else {
                ResultDeliveryState::Pending
            };
            assert_eq!(deliveries, [expected; 2]);
            if !native {
                assert!(
                    live.feed_handle().has_work_to_wake(),
                    "the durable ACP result must wake Main even with both children already imported"
                );
            }
        }
    }
}

#[test]
fn acp_restart_does_not_repeat_an_assignment_or_its_submitting_result() {
    use miso_core::types::{ResultDeliveryState, RunOutcome};
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let mut draft = SessionDraft::new(external_session());
    crate::live_session::add_turn(&mut draft, "delegate");
    draft.start_assistant_turn().unwrap();
    draft
        .apply_decider(|s| s.finalize_assistant_turn())
        .unwrap();
    draft.apply_certain_decider(|s| s.record_mode("code"));
    let root = draft.into_parts().0;
    let mut child = delegated(external_session(), root.id());
    apply_certain_decider(&mut child, |s| s.record_mode("code"));
    seed(&store, &root);
    seed(&store, &child);
    let mut live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let child = store.read_child(root.id(), child.id()).unwrap();
    assert!(matches!(
        child.session.delegation().unwrap().outcome(),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert!(live.session().has_pending_child_results());
    live.change(|draft| draft.apply_certain_decider(Session::select_child_results));
    assert!(live.session().has_submitting_child_results());
    drop(live);
    for _ in 0..2 {
        let live =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
        let session = live.session();
        assert_eq!(session.turns().len(), 4);
        assert!(session.last_turn_interrupted());
        let Turn::DelegatedResult(result) = &*session.turns()[2] else {
            panic!("missing result")
        };
        assert_eq!(
            result.attribution().delivery,
            ResultDeliveryState::Interrupted
        );
        assert!(!session.has_pending_child_results());
        assert!(!session.has_submitting_child_results());
        let mut retry = SessionDraft::new(session.clone());
        retry.apply_certain_decider(Session::select_child_results);
        assert!(!retry.session().has_submitting_child_results());
    }
}

#[test]
fn acp_restart_keeps_one_interruption_without_resubmitting_the_prompt() {
    for submitted in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(dir.path().into(), project());
        let mut draft = SessionDraft::new(external_session());
        let id = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("once")))
            .unwrap();
        draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
        draft.apply_certain_decider(Session::select_ready_user_turns);
        if submitted {
            draft
                .accept_submitting_turn_on_first_provider_event()
                .unwrap();
        }
        let session = draft.into_parts().0;
        seed(&store, &session);
        for _ in 0..2 {
            let live =
                LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(session.id()))
                    .unwrap();
            let loaded = live.session();
            assert_eq!(loaded.turns().len(), 2);
            assert!(loaded.last_turn_interrupted());
            assert!(!loaded.has_work_to_continue(false));
            assert_eq!(user_status(loaded, id), Some(UserTurnStatus::Done));
        }
    }
}

fn user_status(session: &Session, id: TurnId) -> Option<UserTurnStatus> {
    session.turns().iter().find_map(|turn| match &**turn {
        Turn::User(user) if user.id() == id => Some(user.status()),
        Turn::User(_)
        | Turn::Assistant(_)
        | Turn::DelegatedResult(_)
        | Turn::DelegatedMessage(_)
        | Turn::Summary(_) => None,
    })
}

/// A Session holding one Submitting user turn, one AwaitingToolResponse turn with a pending
/// tool, and one Materializing user turn.
fn crashed_session() -> (Session, TurnId, TurnId, miso_core::types::ItemId) {
    let (mut session, tool_id) = awaiting_tool_response_session();
    let submitting = Uuid::new_v4();
    let materializing = Uuid::new_v4();
    let mut turns = session.turns_mut_for_test();
    turns.push(Turn::User(UserTurn::for_test(
        submitting,
        Utc::now(),
        &["sent"],
        UserTurnStatus::Submitting,
    )));
    turns.push(Turn::User(UserTurn::for_test(
        materializing,
        Utc::now(),
        &["typed"],
        UserTurnStatus::Materializing,
    )));
    (session, submitting, materializing, tool_id)
}

#[test]
fn startup_recovery_gives_the_preserved_outcome_by_value() {
    let (session, submitting, materializing, tool_id) = crashed_session();

    let mut draft = SessionDraft::new(session);
    recover_startup_session(&mut draft);
    let recovered = draft.session().clone();

    assert_eq!(
        user_status(&recovered, submitting),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(user_status(&recovered, materializing), None);
    assert_eq!(
        recovered.pending_restorations().iter().collect::<Vec<_>>(),
        vec![&RestoredUserTurn {
            turn_id: materializing,
            items: vec!["typed".to_string()],
        }]
    );
    assert_eq!(
        recovered.tool_item_status(tool_id),
        Some(ToolItemStatus::Pending)
    );
    let interrupted = recovered
        .turns()
        .iter()
        .filter(
            |turn| matches!(&***turn, Turn::Assistant(a) if a.status() == TurnStatus::Interrupted),
        )
        .count();
    assert_eq!(interrupted, 0, "the open turn continues");
}

#[test]
fn startup_recovery_records_a_running_shell_call_and_restores_only_other_materializing_text() {
    let (mut session, _, materializing, _) = crashed_session();
    let shell_turn = {
        let mut draft = SessionDraft::new(session);
        let (turn_id, _) = draft.apply_certain_decider(|s| s.begin_user_shell_call("make"));
        session = draft.into_parts().0;
        turn_id
    };

    let mut draft = SessionDraft::new(session);
    recover_startup_session(&mut draft);
    let recovered = draft.session().clone();

    assert_eq!(
        user_status(&recovered, shell_turn),
        Some(UserTurnStatus::Recorded)
    );
    let tool = &recovered.user_turn(shell_turn).unwrap().tool_items()[0];
    assert_eq!(tool.status(), ToolItemStatus::Interrupted);
    assert_eq!(
        recovered
            .pending_restorations()
            .iter()
            .map(|turn| turn.turn_id)
            .collect::<Vec<_>>(),
        vec![materializing]
    );
}
