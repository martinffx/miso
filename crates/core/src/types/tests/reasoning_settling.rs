use super::*;

fn only_assistant(session: &Session) -> &AssistantTurn {
    session
        .turns
        .iter()
        .find_map(|turn| turn.as_assistant())
        .expect("assistant turn")
}

fn reasoning_items(session: &Session) -> Vec<&ReasoningItem> {
    only_assistant(session)
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Reasoning(reasoning) => Some(reasoning),
            Item::External(_) | Item::Response(_) | Item::Tool(_) => None,
        })
        .collect()
}

#[test]
fn interrupt_completes_an_empty_running_reasoning() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_start_reasoning(&mut session, None).unwrap();
    assert_eq!(
        reasoning_items(&session)[0].status,
        ReasoningItemStatus::Running
    );

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status, ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn interrupt_completes_a_non_empty_running_reasoning() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_reasoning_summary(&mut session, None, "pondering").unwrap();

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].text(), "pondering");
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn finalize_completes_a_running_reasoning() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_reasoning_summary(&mut session, None, "pondering").unwrap();

    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn recover_completes_a_running_reasoning() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_reasoning_summary(&mut session, None, "pondering").unwrap();

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(InterruptCause::Restart)
    });

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn settling_keeps_an_already_settled_item_pointer_equal() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "done").unwrap();
    apply_reasoning_summary(&mut session, None, "pondering").unwrap();
    let before = only_assistant(&session).items()[0].clone();

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });

    assert!(Arc::ptr_eq(&before, &only_assistant(&session).items()[0]));
}

#[test]
fn complete_reasoning_item_tags_the_item_with_the_settings_provider() {
    let mut session = Session::default();
    apply_model(
        &mut session,
        "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
    );
    apply_start_assistant_turn(&mut session).unwrap();
    apply_start_reasoning(&mut session, Some("rs".into())).unwrap();

    apply_complete_reasoning(&mut session, Some("rs".into()), vec![], vec![], None).unwrap();

    assert_eq!(
        reasoning_items(&session)[0]
            .provider_profile()
            .map(|p| p.as_str()),
        Some("openrouter")
    );
}

#[test]
fn complete_reasoning_item_without_a_streaming_turn_leaves_the_session_same() {
    let session = Session::default();
    let mut after = session.clone();

    let _ = apply_complete_reasoning(&mut after, None, vec![], vec![], None);

    assert!(session.same(&after));
}
