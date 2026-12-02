use super::*;

#[test]
fn ctrl_c_under_an_approval_overlay_neither_arms_nor_quits() {
    let mut model = idle_model();
    model.publish(session_awaiting(
        Session::default(),
        vec![simple_call(uuid::Uuid::new_v4(), "early call")],
    ));

    ctrl_c(&mut model);
    ctrl_c(&mut model);

    assert!(!model.quit(), "a prompt on screen owns Ctrl-C");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn an_accepted_providers_outcome_does_not_open_over_a_question_that_arrived_meanwhile() {
    use crate::agent::protocol::Outcome;
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/provider");
    present_question(&mut model);

    accept(
        &mut model,
        &rx,
        id,
        Outcome::Providers(provider_entries(CredentialStatus::Available)),
    );

    let frame = frame_text(&mut model);
    assert!(!frame.contains("openrouter"), "{frame}");
    assert!(!frame.contains("Providers"), "{frame}");
    assert!(frame.contains("Choose language"), "{frame}");
}

#[test]
fn quit_exits_locally_when_the_command_channel_is_closed() {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    drop(rx);

    model.submit_composer("/quit".to_string());

    assert!(model.quit());
}

fn model_with_live_agent() -> (
    Runtime<RealmTerminal>,
    crate::ui::store::test_support::ActionReceiver,
) {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    let model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    (model, rx)
}

#[test]
fn quit_exits_locally_once_the_agent_has_disconnected() {
    let (mut model, mut rx) = model_with_live_agent();
    paste_text(&mut model, "a draft the disconnect must not discard");
    model.disconnect_agent();
    assert!(!model.quit(), "a non-empty draft is kept");

    model.submit_composer("/quit".to_string());

    assert!(model.quit());
    assert!(rx.try_recv().is_err(), "there is no Agent to ask");
}

#[test]
fn a_disconnect_with_quit_still_in_the_composer_exits() {
    let (mut model, _rx) = model_with_live_agent();
    paste_text(&mut model, "/quit");

    model.disconnect_agent();

    assert!(model.quit());
}

#[test]
fn recalling_a_multi_line_entry_moves_inside_it_before_going_older() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "a\nb");
    submit_and_accept(&mut model, &mut rx, "c");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "c");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "a\nb");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "a\nb", "Up moved to the first line");
    type_text(&mut model, "X");
    assert_eq!(model.composer_text(), "aX\nb", "the cursor is on line one");
}

#[test]
fn down_inside_a_recalled_multi_line_entry_reaches_the_newer_one_from_its_last_line() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "a\nb");
    submit_and_accept(&mut model, &mut rx, "c");
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Up);

    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "a\nb", "Down moved to the last line");
    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "c");
}

#[test]
fn a_paste_while_the_command_picker_is_open_does_not_change_the_draft() {
    let (mut model, _rx) = sink_model();
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "/");

    paste_text(&mut model, "pasted");
    send_key(&mut model, tuirealm::event::Key::Esc);

    assert_eq!(model.composer_text(), "");
}
