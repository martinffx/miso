use super::*;

#[test]
fn history_intents_are_ignored_while_the_composer_is_not_free() {
    let ignored = |setup: &dyn Fn(
        &mut Runtime<FakeTerminal>,
        &mut crate::ui::store::test_support::ActionReceiver,
    )| {
        let (mut model, mut rx) = sink_model();
        submit_and_accept(&mut model, &mut rx, "earlier");
        setup(&mut model, &mut rx);
        let before = model.composer_text();

        send_key(&mut model, tuirealm::event::Key::Up);
        send_key(&mut model, tuirealm::event::Key::Down);

        assert_eq!(model.composer_text(), before);
    };

    ignored(&|model, rx| {
        submit_pasted(model, rx, "pending");
    });
    ignored(&|model, _| {
        present_question(model);
    });
}

#[test]
fn history_intents_are_ignored_while_an_approval_is_active() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "earlier");
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "call")]);

    send_key(&mut harness.model, tuirealm::event::Key::Up);

    assert_eq!(harness.model.composer_text(), "");
}
