use super::*;
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegatedMessageStatus,
    DelegationMetadata, MessageContent, apply_certain_decider,
};

fn rendered(session: &Session) -> RenderedSession {
    render_session_lines(session)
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
fn a_sending_message_is_shown_but_holds_back_what_follows_it() {
    let (session, _) = session_with_sending_message();

    let rendered = rendered(&session);
    let texts = line_texts(&rendered.to_vec());

    assert!(
        texts
            .iter()
            .any(|line| line.contains("subagent(message @general · sending)"))
    );
    assert_eq!(
        line_texts(&plan_line_commit(&rendered, 0).newly_committed),
        ["⏺ first"]
    );
    assert_eq!(
        rendered.stable_line_count, 1,
        "only the turn before it commits"
    );
}

#[test]
fn scrollback_commits_it_once_in_its_settled_state_and_then_what_follows_in_order() {
    let (mut session, id) = session_with_sending_message();
    let first = plan_line_commit(&rendered(&session), 0);
    let committed = first.next_committed_line_count;

    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(id, DelegatedMessageStatus::Delivered)
    });
    let settled = rendered(&session);
    let second = plan_line_commit(&settled, committed);

    let all = line_texts(&settled.to_vec());
    let sent: Vec<String> = line_texts(&first.newly_committed)
        .into_iter()
        .chain(line_texts(&second.newly_committed))
        .collect();
    assert_eq!(sent, all, "every line went to scrollback once, in order");
    let message_lines = sent
        .iter()
        .filter(|line| line.contains("subagent("))
        .count();
    assert_eq!(message_lines, 1);
    assert!(sent.iter().all(|line| !line.contains("sending")));
    let at = |needle: &str| sent.iter().position(|line| line.contains(needle)).unwrap();
    assert!(at("first") < at("subagent(") && at("subagent(") < at("second"));
    assert!(
        plan_line_commit(&settled, second.next_committed_line_count)
            .newly_committed
            .is_empty()
    );
}

#[test]
fn a_refused_message_commits_with_its_reason() {
    let (mut session, id) = session_with_sending_message();
    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(
            id,
            DelegatedMessageStatus::NotDelivered {
                reason: "no such Subagent".into(),
            },
        )
    });

    let rendered = rendered(&session);
    let texts = line_texts(&rendered.to_vec());

    assert!(texts.iter().any(|line| line.contains("not delivered")));
    assert!(texts.iter().any(|line| line.contains("no such Subagent")));
    assert_eq!(rendered.stable_line_count, rendered.len());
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
        crate::agent::types::DelegatedMessageTurn::for_test(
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
        crate::agent::types::DelegatedMessageTurn::for_test(
            MessageContent::UserShellCall("git status".into()),
            DelegatedMessageStatus::Delivered,
        ),
    ));

    let texts = line_texts(&rendered(&session).to_vec());

    assert_eq!(texts, ["> subagent(shell @general)", "  - git status"]);
}
