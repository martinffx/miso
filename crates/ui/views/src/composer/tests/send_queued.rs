use super::*;

fn ctrl_enter() -> Event<NoUserEvent> {
    key_with_modifiers(Key::Enter, KeyModifiers::CONTROL)
}

#[test]
fn ctrl_enter_sends_the_queued_messages_and_keeps_the_draft() {
    let (mut composer, mut sent, _fixture) = rooted_sending_composer();
    load(&mut composer, "half typed");

    composer.on(&ctrl_enter());

    assert_eq!(sent.try_recv(), Ok(Action::SendQueued));
    assert!(sent.try_recv().is_err());
    assert_eq!(draft(&composer), "half typed");
    assert_eq!(composer_text(&composer), "half typed");
}

#[test]
fn a_submission_awaiting_its_answer_does_not_swallow_the_key() {
    let (mut composer, mut sent, _fixture) = rooted_sending_composer();
    load(&mut composer, "queue me");
    composer.on(&key(Key::Enter));
    assert!(matches!(sent.try_recv(), Ok(Action::SubmitComposer { .. })));

    composer.on(&ctrl_enter());

    assert_eq!(sent.try_recv(), Ok(Action::SendQueued));
}

#[test]
fn a_subagents_composer_sends_nothing() {
    let (mut composer, mut sent) = sending_composer();
    composer.store.borrow_mut().view(Some(uuid::Uuid::new_v4()));
    load(&mut composer, "to the child");

    composer.on(&ctrl_enter());

    assert!(sent.try_recv().is_err());
    assert_eq!(draft(&composer), "to the child");
}

#[test]
fn a_rebound_key_sends_the_queued_messages() {
    let (mut composer, mut sent) = sending_composer();
    rebind(&composer, &[("composer.send_queued", "f5")]);

    composer.on(&key(Key::Function(5)));

    assert_eq!(sent.try_recv(), Ok(Action::SendQueued));
}

#[test]
fn newline_bound_to_ctrl_enter_still_inserts_one() {
    let (mut composer, mut sent) = sending_composer();
    rebind(&composer, &[("composer.newline", "ctrl+enter")]);
    load(&mut composer, "one");

    composer.on(&ctrl_enter());

    assert_eq!(draft(&composer), "one\n");
    assert!(sent.try_recv().is_err());
}
