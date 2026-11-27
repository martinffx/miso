use super::*;
use crate::agent::types::apply_certain_decider;
use crate::agent::types::apply_decider;

/// A Session of finished user/assistant turn pairs ending in a Streaming
/// assistant turn, so a mutation has many untouched turns around it.
fn session_with_many_turns(pairs: usize) -> Session {
    let mut session = Session::default();
    for index in 0..pairs {
        apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new(format!("question {index}")))
        })
        .unwrap();
        let ready = session.pending_user_turn_id().unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(ready)).unwrap();
        let selected = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
        apply_decider(&mut session, |s| {
            s.mark_submitting_user_turns_done(&selected)
        })
        .unwrap();
        apply_start_assistant_turn(&mut session).unwrap();
        apply_response_text(&mut session, "answer").unwrap();
        if index + 1 < pairs {
            apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
        }
    }
    session
}

/// Every turn in `before[..untouched]` is the very same allocation in `after`.
fn assert_turns_shared(before: &Session, after: &Session, untouched: usize) {
    assert!(untouched > 0);
    for index in 0..untouched {
        assert!(
            Arc::ptr_eq(&before.turns()[index], &after.turns()[index]),
            "turn {index} was copied"
        );
    }
}

#[test]
fn a_text_delta_leaves_every_untouched_turn_shared() {
    let before = session_with_many_turns(50);
    let mut after = before.clone();
    apply_response_text(&mut after, " more").unwrap();

    assert_eq!(after.turns().len(), before.turns().len());
    assert_turns_shared(&before, &after, before.turns().len() - 1);
}

#[test]
fn importing_a_child_result_leaves_every_untouched_turn_shared() {
    let mut before = session_with_many_turns(50);
    apply_decider(&mut before, |s| s.finalize_assistant_turn()).unwrap();
    let mut child = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            before.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "L".into(),
        ),
    );
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();

    let mut after = before.clone();
    assert!(apply_certain_decider(&mut after, |s| s.import_child_result(&child)));
    assert_eq!(after.turns().len(), before.turns().len() + 1);
    assert_turns_shared(&before, &after, before.turns().len());

    // Delivering the result touches only the result turn.
    let mut selected = after.clone();
    apply_certain_decider(&mut selected, |s| s.select_child_results(true));
    assert_turns_shared(&after, &selected, after.turns().len() - 1);
    let mut accepted = selected.clone();
    assert!(apply_certain_decider(
        &mut accepted,
        Session::accept_child_results
    ));
    assert_turns_shared(&selected, &accepted, selected.turns().len() - 1);
}

#[test]
fn a_shell_rule_change_leaves_every_turn_shared() {
    let before = session_with_many_turns(50);
    let rule = crate::agent::shell_permissions::PermissionRule::try_from("make *".to_owned())
        .expect("valid rule");
    let mut after = before.clone();
    apply_decider(&mut after, |s| {
        s.add_shell_rules(std::slice::from_ref(&rule))
    })
    .unwrap();
    assert_turns_shared(&before, &after, before.turns().len());
    assert!(apply_decider(&mut after, |s| s.remove_shell_rule(&rule)).unwrap());
    assert_turns_shared(&before, &after, before.turns().len());
}

#[test]
fn asked_questions_parses_each_question_once_not_once_per_call() {
    let (mut session, _) = session_asking(QUESTION_INPUT);
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    let before = crate::agent::question::parse_count_for_test();
    for _ in 0..5 {
        assert_eq!(session.asked_questions().len(), 1);
    }
    // A clone shares the parsed question rather than parsing again.
    assert_eq!(session.clone().asked_questions().len(), 1);
    assert_eq!(crate::agent::question::parse_count_for_test() - before, 1);
}

#[test]
fn cancelling_or_withdrawing_with_nothing_open_keeps_the_open_turn_shared() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "streaming").unwrap();
    let before = session.turns().back().cloned().unwrap();

    assert!(!apply_certain_decider(&mut session, |s| s.cancel_running_tool_items()));
    apply_certain_decider(&mut session, |s| s.withdraw_asked_questions());

    assert!(Arc::ptr_eq(&before, session.turns().back().unwrap()));
}

#[test]
fn a_text_delta_after_a_tool_item_keeps_the_tool_item_shared() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "todo", "{}")
    })
    .unwrap();
    let tool_before = session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .unwrap()
        .items()
        .back()
        .cloned()
        .unwrap();

    apply_response_text(&mut session, "after the tool").unwrap();

    let items = session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .unwrap()
        .items()
        .clone();
    assert_eq!(items.len(), 2);
    assert!(Arc::ptr_eq(&tool_before, &items[0]));
}
