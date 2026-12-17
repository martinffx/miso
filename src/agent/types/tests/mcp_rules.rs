use super::*;
use crate::agent::mcp_permissions::McpRule;
use crate::agent::shell_permissions::MAX_SESSION_PERMISSION_RULES;
use crate::agent::types::apply_decider;
use crate::agent::types::event::ApplyError;
use crate::identity::Same;

fn mcp_rule(text: &str) -> McpRule {
    McpRule::try_from(text.to_owned()).expect("valid rule")
}

fn rule_texts(session: &Session) -> Vec<String> {
    session
        .mcp_rules()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn a_session_without_mcp_rules_writes_no_key_and_loads_empty() {
    let json = serde_json::to_value(Session::default()).unwrap();
    assert_eq!(json["kind"], serde_json::json!({ "Root": {} }));
    assert!(
        Session::from_value_for_test(json)
            .unwrap()
            .mcp_rules()
            .is_empty()
    );
}

#[test]
fn root_session_mcp_rules_serialize_and_load_beside_the_shell_ones() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.add_mcp_rules(&[mcp_rule("github/get_issue"), mcp_rule("context7/*")])
    })
    .unwrap();

    let json = serde_json::to_value(&session).unwrap();
    assert_eq!(
        json["kind"],
        serde_json::json!({ "Root": { "mcp": ["github/get_issue", "context7/*"] } })
    );
    let loaded = Session::from_value_for_test(json).unwrap();
    assert_eq!(loaded, session);
    assert_eq!(rule_texts(&loaded), ["github/get_issue", "context7/*"]);
    assert!(loaded.shell_rules().is_empty());
}

#[test]
fn add_and_remove_are_exact_and_an_unchanged_one_emits_nothing() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.add_mcp_rules(&[mcp_rule("a/b"), mcp_rule("a/b")])
    })
    .unwrap();
    assert_eq!(rule_texts(&session), ["a/b"]);

    assert!(
        session
            .add_mcp_rules(&[mcp_rule("a/b")])
            .unwrap()
            .events
            .is_empty()
    );
    assert!(session.add_mcp_rules(&[]).unwrap().events.is_empty());

    // `a/*` does not remove `a/b`.
    let absent = session.remove_mcp_rule(&mcp_rule("a/*")).unwrap();
    assert!(!absent.value);
    assert!(absent.events.is_empty());
    assert!(apply_decider(&mut session, |s| s.remove_mcp_rule(&mcp_rule("a/b"))).unwrap());
    assert!(session.mcp_rules().is_empty());
}

#[test]
fn add_over_the_bound_is_refused_and_changes_nothing() {
    let mut session = Session::default();
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| mcp_rule(&format!("s/t{n}")))
        .collect();
    apply_decider(&mut session, |s| s.add_mcp_rules(&full)).unwrap();

    assert!(apply_decider(&mut session, |s| s.add_mcp_rules(&[mcp_rule("s/over")])).is_err());
    assert_eq!(
        session.mcp_rules().iter().count(),
        MAX_SESSION_PERMISSION_RULES
    );
    apply_decider(&mut session, |s| s.add_mcp_rules(&[mcp_rule("s/t0")])).unwrap();
}

#[test]
fn a_delegated_session_is_refused() {
    let mut child = delegated_session();
    assert!(matches!(
        apply_decider(&mut child, |s| s.add_mcp_rules(&[mcp_rule("a/b")])),
        Err(ApplyError::NotRoot)
    ));
    assert!(matches!(
        apply_decider(&mut child, |s| s.remove_mcp_rule(&mcp_rule("a/b"))),
        Err(ApplyError::NotRoot)
    ));
    assert!(child.mcp_rules().is_empty());
}

#[test]
fn stored_mcp_rules_that_do_not_parse_are_dropped_not_fatal() {
    let mut value = serde_json::to_value(Session::default()).unwrap();
    value["kind"] = serde_json::json!({ "Root": { "mcp": ["nope", "a__b/t", "ok/t"] } });
    let session = Session::from_value_for_test(value).expect("loads");
    assert_eq!(rule_texts(&session), ["ok/t"]);
}

#[test]
fn same_compares_the_mcp_rules() {
    let empty = Session::default();
    let mut with_rule = empty.clone();
    apply_decider(&mut with_rule, |s| s.add_mcp_rules(&[mcp_rule("a/b")])).unwrap();
    let mut other_rule = empty.clone();
    apply_decider(&mut other_rule, |s| s.add_mcp_rules(&[mcp_rule("a/c")])).unwrap();

    assert!(!empty.same(&with_rule));
    assert!(!with_rule.same(&other_rule));
    assert!(with_rule.same(&with_rule.clone()));
}
