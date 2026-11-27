use super::*;
use crate::config::ModelId;

#[test]
fn completed_reasoning_is_tagged_with_the_session_provider() {
    let mut session = Session::with_settings(CallSettings::with_model(
        "openrouter/moonshotai/kimi-k3".parse().unwrap(),
    ));
    apply_start_assistant_turn(&mut session).unwrap();

    apply_reasoning_summary(&mut session, Some("rs_1".into()), "thinking").unwrap();
    apply_complete_reasoning(&mut session, Some("rs_1".into()), vec![], vec![], None).unwrap();
    apply_complete_reasoning(
        &mut session,
        Some("rs_2".into()),
        vec!["late".into()],
        vec![],
        None,
    )
    .unwrap();

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let providers: Vec<_> = assistant
        .items()
        .iter()
        .map(|item| match &**item {
            Item::Reasoning(reasoning) => reasoning.provider(),
            _ => panic!("expected reasoning items"),
        })
        .collect();
    assert_eq!(
        providers,
        [
            Some(ProviderKind::OpenRouter),
            Some(ProviderKind::OpenRouter)
        ]
    );
}

#[test]
fn durable_snapshot_of_a_root_session_carries_the_settings_model() {
    let model: ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let session = Session::with_settings(CallSettings::with_model(model.clone()));

    let json = serde_json::to_value(session.durable_snapshot()).unwrap();

    assert_eq!(json["kind"]["Root"]["model"], model.to_string());
}

#[test]
fn delegated_session_serializes_no_model() {
    let session = delegated_session();
    let json = serde_json::to_value(session.durable_snapshot()).unwrap();

    assert!(json["kind"]["Delegated"].get("model").is_none());
    assert!(json["kind"].get("Root").is_none());
}
