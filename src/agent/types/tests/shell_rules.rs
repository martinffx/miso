use super::*;
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::apply_decider;
use crate::agent::types::event::ApplyError;

fn shell_rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).expect("valid rule")
}

fn rule_texts(session: &Session) -> Vec<String> {
    session
        .shell_rules()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn legacy_session_without_permissions_deserializes_empty() {
    let json = serde_json::to_string(&Session::default()).unwrap();
    assert!(
        !json.contains("permissions"),
        "an empty rule set is omitted from the record: {json}"
    );
    let session = Session::from_json_for_test(&json).unwrap();
    assert!(session.shell_rules().is_empty());
}

#[test]
fn root_session_shell_rules_serialize_and_load() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.add_shell_rules(&[shell_rule("cargo test *"), shell_rule("make")])
    })
    .unwrap();

    let json = serde_json::to_value(&session).unwrap();
    assert_eq!(
        json["kind"],
        serde_json::json!({ "Root": { "shell": ["cargo test *", "make"] } })
    );
    let loaded = Session::from_value_for_test(json).unwrap();
    assert_eq!(loaded, session);
    assert_eq!(rule_texts(&loaded), ["cargo test *", "make"]);
}

#[test]
fn root_transitions_add_and_remove_rules() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.add_shell_rules(&[shell_rule("ls *"), shell_rule("ls  *")])
    })
    .unwrap();
    apply_decider(&mut session, |s| s.add_shell_rules(&[shell_rule("make")])).unwrap();
    assert_eq!(rule_texts(&session), ["ls *", "make"]);

    // Removal is exact: `make *` is not `make`.
    assert!(!apply_decider(&mut session, |s| s.remove_shell_rule(&shell_rule("make *"))).unwrap());
    assert!(apply_decider(&mut session, |s| s.remove_shell_rule(&shell_rule("make"))).unwrap());
    assert_eq!(rule_texts(&session), ["ls *"]);

    assert!(apply_decider(&mut session, |s| s.remove_shell_rule(&shell_rule("ls *"))).unwrap());
    assert!(session.shell_rules().is_empty());
}

#[test]
fn add_shell_rules_over_the_bound_is_refused_and_changes_nothing() {
    use crate::agent::shell_permissions::MAX_SESSION_PERMISSION_RULES;

    let mut session = Session::default();
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| shell_rule(&format!("cmd{n}")))
        .collect();
    apply_decider(&mut session, |s| s.add_shell_rules(&full)).unwrap();

    let result = apply_decider(&mut session, |s| {
        s.add_shell_rules(&[shell_rule("one-too-many")])
    });
    assert!(matches!(
        result,
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
    assert_eq!(
        session.shell_rules().iter().count(),
        MAX_SESSION_PERMISSION_RULES
    );
    // A rule that is already present still fits.
    apply_decider(&mut session, |s| s.add_shell_rules(&[shell_rule("cmd0")])).unwrap();
}

#[test]
fn delegated_session_transitions_refuse_shell_rules() {
    let mut child = delegated_session();
    assert!(matches!(
        apply_decider(&mut child, |s| s.add_shell_rules(&[shell_rule("ls *")])),
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
    assert!(matches!(
        apply_decider(&mut child, |s| s.remove_shell_rule(&shell_rule("ls *"))),
        Err(ApplyError::Invalid(
            SessionValidationError::InvalidShellRules(_)
        ))
    ));
    assert!(child.shell_rules().is_empty());
    child.assert_round_trips_for_test();
}

#[test]
fn stored_shell_rules_that_do_not_load_are_dropped_not_fatal() {
    use crate::agent::shell_permissions::MAX_SESSION_PERMISSION_RULES;

    let mut value = serde_json::to_value(Session::default()).unwrap();
    let too_many: Vec<String> = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| format!("cmd{n}"))
        .collect();
    value["kind"] = serde_json::json!({ "Root": { "shell": too_many } });
    let session = Session::from_value_for_test(value).expect("loads");
    assert_eq!(
        session.shell_rules().iter().count(),
        MAX_SESSION_PERMISSION_RULES
    );

    let mut value = serde_json::to_value(Session::default()).unwrap();
    value["kind"] = serde_json::json!({ "Root": { "shell": ["cargo * test", "make *"] } });
    let session = Session::from_value_for_test(value).expect("loads");
    assert_eq!(session.shell_rules().iter().count(), 1);
}

#[test]
fn set_yolo_decides_nothing_when_unchanged() {
    let mut session = Session::default();
    let decided = session.set_yolo(false).unwrap();
    assert!(decided.events.is_empty());

    apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
    assert!(session.yolo());
    assert!(session.set_yolo(true).unwrap().events.is_empty());
}

#[test]
fn set_yolo_on_a_delegated_session_is_not_root() {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    let session = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            Uuid::new_v4(),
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
    assert!(!session.yolo());
    assert!(matches!(session.set_yolo(true), Err(ApplyError::NotRoot)));
}
