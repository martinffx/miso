use super::*;
use crate::agent::types::TurnId;
use crate::agent::types::UserTurn;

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
fn crashed_session() -> (Session, TurnId, TurnId, crate::agent::types::ItemId) {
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
        Some(ToolItemStatus::Cancelled)
    );
    let interrupted = recovered
        .turns()
        .iter()
        .filter(
            |turn| matches!(&***turn, Turn::Assistant(a) if a.status() == TurnStatus::Interrupted),
        )
        .count();
    assert_eq!(interrupted, 1);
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
    assert_eq!(tool.status(), ToolItemStatus::Failed);
    assert!(format!("{:?}", tool.result()).contains("interrupted by restart"));
    assert_eq!(
        recovered
            .pending_restorations()
            .iter()
            .map(|turn| turn.turn_id)
            .collect::<Vec<_>>(),
        vec![materializing]
    );
}
