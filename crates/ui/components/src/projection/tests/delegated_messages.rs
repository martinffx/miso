use super::*;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegatedMessageStatus,
    DelegationMetadata, MessageContent, apply_certain_decider,
};

fn rendered(session: &Session) -> RenderedSession {
    render_session_lines(&session.into())
}

/// A Session of a finished turn, a message to a Subagent that is still sending, and a later turn.
fn session_with_sending_message() -> (Session, Uuid) {
    session_with_sending_text("use the other file")
}

fn session_with_sending_text(text: &str) -> (Session, Uuid) {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["first"]));
    let child = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            session.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    );
    let id = Uuid::new_v4();
    apply_certain_decider(&mut session, |s| {
        s.record_delegated_message(id, &child, MessageContent::Text(text.into()))
    });
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["second"]));
    (session, id)
}

#[test]
fn a_sending_message_is_shown_between_the_turns_around_it() {
    let (session, _) = session_with_sending_message();

    let texts = line_texts(&rendered(&session).to_vec());

    assert!(
        texts
            .iter()
            .any(|line| line.contains("subagent(message @general · sending)")),
        "{texts:?}"
    );
    let at = |needle: &str| texts.iter().position(|line| line.contains(needle)).unwrap();
    assert!(at("first") < at("subagent(") && at("subagent(") < at("second"));
}

#[test]
fn settling_a_message_draws_it_delivered_without_saying_sending() {
    let (mut session, id) = session_with_sending_message();
    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(id, DelegatedMessageStatus::Delivered)
    });

    let texts = line_texts(&rendered(&session).to_vec());

    assert_eq!(
        texts
            .iter()
            .filter(|line| line.contains("subagent(message @general)"))
            .count(),
        1,
        "{texts:?}"
    );
    assert!(
        texts.iter().all(|line| !line.contains("sending")),
        "{texts:?}"
    );
    let at = |needle: &str| texts.iter().position(|line| line.contains(needle)).unwrap();
    assert!(at("first") < at("subagent(") && at("subagent(") < at("second"));
}

#[test]
fn a_refused_message_shows_its_reason() {
    let (mut session, id) = session_with_sending_message();
    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(
            id,
            DelegatedMessageStatus::NotDelivered {
                reason: "no such Subagent".into(),
            },
        )
    });

    let texts = line_texts(&rendered(&session).to_vec());

    assert!(texts.iter().any(|line| line.contains("not delivered")));
    assert!(texts.iter().any(|line| line.contains("no such Subagent")));
}

#[test]
fn a_long_message_not_delivered_still_shows_its_reason() {
    let (mut session, id) = session_with_sending_text("l1\nl2\nl3\nl4\nl5\nl6");
    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(
            id,
            DelegatedMessageStatus::NotDelivered {
                reason: "no such Subagent".into(),
            },
        )
    });

    let texts = line_texts(&rendered(&session).to_vec());

    assert!(
        texts.iter().any(|line| line.contains("no such Subagent")),
        "{texts:?}"
    );
}

#[test]
fn a_stop_shows_as_a_stop_call() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(Turn::DelegatedMessage(
        miso_core::types::DelegatedMessageTurn::for_test(
            MessageContent::Stop,
            DelegatedMessageStatus::Delivered,
        ),
    ));

    let texts = line_texts(&rendered(&session).to_vec());

    assert_eq!(texts, ["> subagent(stop @general)"]);
}

#[test]
fn a_user_shell_call_shows_its_command_marked_as_the_users_and_never_its_output() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(Turn::DelegatedMessage(
        miso_core::types::DelegatedMessageTurn::for_test(
            MessageContent::UserShellCall("git status".into()),
            DelegatedMessageStatus::Delivered,
        ),
    ));

    let texts = line_texts(&rendered(&session).to_vec());

    assert_eq!(texts, ["> subagent(shell @general)", "  - git status"]);
}
