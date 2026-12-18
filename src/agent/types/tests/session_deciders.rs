//! Delegation, settings, rules, todos and restorations are decided, not mutated: each decider
//! returns the Session Events that make its change durable, and folding them by `update` (a
//! replay) leaves the Session the old `&mut` mutators left.

use super::*;
use crate::agent::shell_permissions::{MAX_SESSION_PERMISSION_RULES, PermissionRule};
use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::event::{ApplyError, SessionDraft, SessionEvent, SessionField};
use crate::agent::types::{
    apply_certain_decider, apply_decider, apply_model, apply_reasoning_effort,
};

fn rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).expect("valid rule")
}

fn todo(content: &str) -> TodoItem {
    TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    }
}

fn child_of(parent: &Session, outcome: Option<RunOutcome>) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        )
        .with_outcome(outcome),
    )
}

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

/// Replays `events` onto `base` one `update` at a time.
fn replay(base: &Session, events: &[SessionEvent]) -> Session {
    events.iter().fold(base.clone(), |session, event| {
        session.update(event).unwrap()
    })
}

fn result_ids(session: &Session) -> Vec<TurnId> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.id),
            _ => None,
        })
        .collect()
}

fn deliveries(session: &Session) -> Vec<ResultDeliveryState> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution.delivery),
            _ => None,
        })
        .collect()
}

#[test]
fn selecting_child_results_moves_them_to_the_end_on_replay() {
    let mut parent = Session::default();
    let first = child_of(&parent, Some(completed("first")));
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&first)));
    // An answered turn lands after the result while it is still hidden.
    apply_start_assistant_turn(&mut parent).unwrap();
    apply_response_text(&mut parent, "later reply").unwrap();
    apply_decider(&mut parent, |s| s.finalize_assistant_turn()).unwrap();
    let second = child_of(&parent, Some(completed("second")));
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&second)));
    let [first_id, second_id] = result_ids(&parent)[..] else {
        panic!("two results")
    };

    let decided = parent.select_child_results(true);
    assert!(matches!(
        &decided.events[..],
        [
            SessionEvent::TurnRemoved { turn_id: a },
            SessionEvent::TurnUpserted { turn: TurnHeader::DelegatedResult(c), .. },
            SessionEvent::TurnUpserted { turn: TurnHeader::DelegatedResult(d), .. },
        ] if *a == first_id && c.id == first_id && d.id == second_id
    ));

    let replayed = replay(&parent, &decided.events);
    let mut folded = parent.clone();
    apply_certain_decider(&mut folded, |s| s.select_child_results(true));
    assert_eq!(replayed, folded);
    assert!(matches!(
        &**replayed.turns().front().unwrap(),
        Turn::Assistant(_)
    ));
    assert_eq!(result_ids(&replayed), [first_id, second_id]);
    assert_eq!(
        deliveries(&replayed),
        [
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Submitting
        ]
    );
}

#[test]
fn selecting_child_results_already_at_the_tail_does_not_remove_them() {
    let mut parent = Session::default();
    apply_start_assistant_turn(&mut parent).unwrap();
    apply_response_text(&mut parent, "reply").unwrap();
    apply_decider(&mut parent, |s| s.finalize_assistant_turn()).unwrap();
    let first = child_of(&parent, Some(completed("first")));
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&first)));
    let second = child_of(&parent, Some(completed("second")));
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&second)));
    let before = result_ids(&parent);

    let decided = parent.select_child_results(true);
    assert!(
        !decided
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnRemoved { .. })),
        "{:?}",
        decided.events
    );
    assert_eq!(decided.events.len(), 2);

    let replayed = replay(&parent, &decided.events);
    assert_eq!(result_ids(&replayed), before);
    assert!(matches!(
        &**replayed.turns().front().unwrap(),
        Turn::Assistant(_)
    ));
    assert_eq!(
        deliveries(&replayed),
        [
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Submitting
        ]
    );
}

#[test]
fn selecting_without_an_explicit_prompt_leaves_a_cancelled_result_pending() {
    let mut parent = Session::default();
    let cancelled = child_of(
        &parent,
        Some(RunOutcome::Cancelled {
            incomplete_response: "partial".into(),
        }),
    );
    assert!(apply_certain_decider(&mut parent, |s| s.import_child_result(&cancelled)));
    assert!(parent.select_child_results(false).events.is_empty());
    assert_eq!(deliveries(&parent), [ResultDeliveryState::Pending]);
}

#[test]
fn child_delivery_accepts_and_reverts_by_upsert() {
    let mut parent = Session::default();
    let child = child_of(&parent, Some(completed("done")));
    let imported = parent.import_child_result(&child);
    assert!(imported.value);
    assert!(matches!(
        &imported.events[..],
        [SessionEvent::TurnUpserted { turn: TurnHeader::DelegatedResult(r), .. }]
            if r.attribution.delivery == ResultDeliveryState::Pending
                && r.attribution.child_session_id == child.id()
    ));
    parent = replay(&parent, &imported.events);
    parent = replay(&parent, &parent.select_child_results(true).events);

    let reverted = parent.revert_child_results();
    assert!(reverted.value);
    assert_eq!(
        deliveries(&replay(&parent, &reverted.events)),
        [ResultDeliveryState::Pending]
    );
    let accepted = parent.accept_child_results();
    assert!(accepted.value);
    let accepted_session = replay(&parent, &accepted.events);
    assert_eq!(
        deliveries(&accepted_session),
        [ResultDeliveryState::Accepted]
    );
    // Nothing is Submitting any more: a no-op decides nothing.
    let again = accepted_session.accept_child_results();
    assert!(!again.value && again.events.is_empty());
}

#[test]
fn a_child_result_is_imported_once_and_only_into_its_owner() {
    let parent = Session::default();
    let child = child_of(&parent, Some(completed("done")));
    let unsettled = child_of(&parent, None);
    assert!(!Session::default().import_child_result(&child).value);
    assert!(!parent.import_child_result(&unsettled).value);
    let mut owner = parent.clone();
    assert!(apply_certain_decider(&mut owner, |s| s.import_child_result(&child)));
    assert!(owner.import_child_result(&child).events.is_empty());
}

#[test]
fn settling_a_delegation_is_forward_only_and_refused_on_a_root() {
    let root = Session::default();
    assert!(matches!(
        root.settle_delegation(completed("x")),
        Err(SettleError::NotDelegated)
    ));
    let mut child = child_of(&root, None);
    let decided = child.settle_delegation(completed("x")).unwrap();
    assert_eq!(
        decided.events,
        [SessionEvent::SessionSet(SessionField::DelegationOutcome(
            completed("x")
        ))]
    );
    apply_decider(&mut child, |s| s.settle_delegation(completed("x"))).unwrap();
    assert_eq!(child.delegation().unwrap().outcome(), Some(&completed("x")));
    assert!(matches!(
        apply_decider(&mut child, |s| s.settle_delegation(completed("y"))),
        Err(SettleError::AlreadySettled(_))
    ));
    assert_eq!(child.delegation().unwrap().outcome(), Some(&completed("x")));
}

#[test]
fn adding_shell_rules_past_the_bound_is_rejected_and_a_delegated_session_refuses_rules() {
    let mut session = Session::default();
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();
    apply_decider(&mut session, |s| s.add_shell_rules(&full)).unwrap();
    assert!(matches!(
        session.add_shell_rules(&[rule("one-too-many")]),
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
    // A rule that is already present decides nothing.
    assert!(
        session
            .add_shell_rules(&[rule("cmd0")])
            .unwrap()
            .events
            .is_empty()
    );

    let child = child_of(&session, None);
    assert!(matches!(
        child.add_shell_rules(&[rule("ls *")]),
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
    assert!(matches!(
        child.remove_shell_rule(&rule("ls *")),
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
}

#[test]
fn shell_rules_are_set_as_one_field_and_removed_exactly() {
    let session = Session::default();
    let added = session
        .add_shell_rules(&[rule("ls *"), rule("make")])
        .unwrap();
    let [SessionEvent::SessionSet(SessionField::ShellRules(rules))] = &added.events[..] else {
        panic!("one ShellRules set, got {:?}", added.events)
    };
    assert_eq!(
        rules.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["ls *", "make"]
    );
    let with_rules = replay(&session, &added.events);
    assert_eq!(with_rules.shell_rules(), rules);

    let missing = with_rules.remove_shell_rule(&rule("make *")).unwrap();
    assert!(!missing.value && missing.events.is_empty());
    let removed = with_rules.remove_shell_rule(&rule("make")).unwrap();
    assert!(removed.value);
    assert_eq!(
        replay(&with_rules, &removed.events)
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["ls *"]
    );
}

#[test]
fn set_model_emits_a_model_set_and_the_runtime_settings_stay_out_of_the_log() {
    let model: crate::config::ModelId = "openai/other".parse().unwrap();
    let session = Session::default();
    let decided = session.set_model(&model);
    assert_eq!(
        decided.events,
        [SessionEvent::SessionSet(SessionField::Model(Some(
            model.clone()
        )))]
    );
    // A Session already storing the model decides nothing.
    assert!(
        replay(&session, &decided.events)
            .set_model(&model)
            .events
            .is_empty()
    );

    let mut draft = SessionDraft::new(session.clone());
    draft.set_model(model.clone());
    assert_eq!(draft.events(), decided.events);
    assert_eq!(draft.session().settings().model, model);

    let mut draft = SessionDraft::new(session);
    draft.set_reasoning_effort(Some(Effort::High));
    assert!(draft.events().is_empty());
    assert_eq!(
        draft.session().settings().reasoning_effort,
        Some(Effort::High)
    );
}

#[test]
fn replacing_settings_logs_only_the_model_and_a_delegated_session_stores_none() {
    let model: crate::config::ModelId = "openai/other".parse().unwrap();
    let settings = CallSettings {
        reasoning_effort: Some(Effort::High),
        ..CallSettings::with_model(model.clone())
    };
    let mut draft = SessionDraft::new(Session::default());
    draft.replace_settings(settings.clone());
    assert_eq!(
        draft.events(),
        [SessionEvent::SessionSet(SessionField::Model(Some(
            model.clone()
        )))]
    );
    assert_eq!(draft.session().settings(), &settings);

    let mut delegated = child_of(&Session::default(), None);
    apply_model(&mut delegated, model.clone());
    apply_reasoning_effort(&mut delegated, None);
    assert_eq!(delegated.settings().model, model);
    let mut draft = SessionDraft::new(delegated);
    draft.replace_settings(settings);
    assert!(draft.events().is_empty());
}

#[test]
fn todos_are_set_wholesale_and_an_invalid_checklist_decides_nothing() {
    let session = Session::default();
    let decided = session.replace_todos(vec![todo("a"), todo("b")]).unwrap();
    let [SessionEvent::SessionSet(SessionField::Todos(todos))] = &decided.events[..] else {
        panic!("one Todos set, got {:?}", decided.events)
    };
    assert_eq!(
        todos.iter().map(|t| t.content.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let with_todos = replay(&session, &decided.events);
    assert_eq!(with_todos.todos(), todos);
    assert!(
        with_todos
            .replace_todos(vec![todo("a"), todo("b")])
            .unwrap()
            .events
            .is_empty()
    );
    assert!(matches!(
        with_todos.replace_todos(vec![todo("")]),
        Err(ApplyError::Invalid(SessionValidationError::InvalidTodos(_)))
    ));
    assert_eq!(with_todos.todos().len(), 2);
}

#[test]
fn acknowledging_restorations_drops_only_the_acknowledged_ones() {
    let kept = Uuid::new_v4();
    let acknowledged = Uuid::new_v4();
    let mut session = Session::default();
    for turn_id in [kept, acknowledged] {
        session
            .intake
            .pending_restorations
            .push_back(RestoredUserTurn {
                turn_id,
                items: vec!["text".into()],
            });
    }
    assert!(
        session
            .acknowledge_restorations(&[Uuid::new_v4()])
            .events
            .is_empty()
    );
    let decided = session.acknowledge_restorations(&[acknowledged]);
    let after = replay(&session, &decided.events);
    assert_eq!(
        after
            .pending_restorations()
            .iter()
            .map(|turn| turn.turn_id)
            .collect::<Vec<_>>(),
        [kept]
    );
}
