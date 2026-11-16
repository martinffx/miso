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
            Item::Response(_) | Item::Tool(_) => None,
        })
        .collect()
}

#[test]
fn interrupt_completes_an_empty_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.start_reasoning_item(None);
    assert_eq!(
        reasoning_items(&session)[0].status,
        ReasoningItemStatus::Running
    );

    session.interrupt_assistant_turn();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status, ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn interrupt_completes_a_non_empty_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    session.interrupt_assistant_turn();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].text(), "pondering");
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn finalize_completes_a_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    session.finalize_assistant_turn().unwrap();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn recover_completes_a_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    assert!(session.recover_open_tool_response_turns());

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn settling_keeps_an_already_settled_item_pointer_equal() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_response_text("done");
    session.append_reasoning_summary_delta(None, "pondering");
    let before = only_assistant(&session).items()[0].clone();

    session.interrupt_assistant_turn();

    assert!(Arc::ptr_eq(&before, &only_assistant(&session).items()[0]));
}

#[test]
fn complete_reasoning_item_tags_the_item_with_the_given_provider() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.start_reasoning_item(Some("rs".into()));

    session.complete_reasoning_item(
        ProviderKind::OpenRouter,
        Some("rs".into()),
        vec![],
        vec![],
        None,
    );

    assert_eq!(
        reasoning_items(&session)[0].provider(),
        Some(ProviderKind::OpenRouter)
    );
}

#[test]
fn complete_reasoning_item_without_a_streaming_turn_leaves_the_session_same() {
    let session = Session::default();
    let mut after = session.clone();

    after.complete_reasoning_item(ProviderKind::OpenRouter, None, vec![], vec![], None);

    assert!(session.same(&after));
}
