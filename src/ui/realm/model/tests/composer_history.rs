use super::*;

#[test]
fn up_recalls_accepted_submissions_newest_first_and_stops_at_the_oldest() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    submit_and_accept(&mut model, &mut rx, "two");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "two");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");
    assert!(
        rx.try_recv().is_err(),
        "recalling sends nothing to the Agent"
    );
}

#[test]
fn down_walks_back_and_returns_the_draft_the_user_had() {
    for draft in ["half typed", ""] {
        let (mut model, mut rx) = sink_model();
        submit_and_accept(&mut model, &mut rx, "one");
        submit_and_accept(&mut model, &mut rx, "two");
        if !draft.is_empty() {
            paste_text(&mut model, draft);
        }

        send_key(&mut model, tuirealm::event::Key::Up);
        send_key(&mut model, tuirealm::event::Key::Up);
        assert_eq!(model.composer_text(), "one");
        send_key(&mut model, tuirealm::event::Key::Down);
        assert_eq!(model.composer_text(), "two");
        send_key(&mut model, tuirealm::event::Key::Down);
        assert_eq!(model.composer_text(), draft);
    }
}

#[test]
fn a_failed_submission_is_not_recorded() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(id, crate::agent::protocol::AgentError::Other("nope".into()));
    assert_eq!(model.composer_text(), "rejected");
    for _ in 0.."rejected".len() {
        send_key(&mut model, tuirealm::event::Key::Backspace);
    }

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "", "nothing was recorded");
}

#[test]
fn a_built_in_run_from_the_command_picker_is_not_recorded() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerSelect);
    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help");
    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    send_key(&mut model, tuirealm::event::Key::Esc);

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "");
}

#[test]
fn a_typed_built_in_that_the_agent_accepts_is_recorded() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/help");
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    send_key(&mut model, tuirealm::event::Key::Char('q'));

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "/help");
}

#[test]
fn the_same_text_submitted_twice_in_a_row_is_stored_once() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "first");
    submit_and_accept(&mut model, &mut rx, "same");
    submit_and_accept(&mut model, &mut rx, "same");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "same");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "first");
}

#[test]
fn editing_a_recalled_entry_makes_it_an_ordinary_draft() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    paste_text(&mut model, "original draft");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");

    type_text(&mut model, "X");
    send_key(&mut model, tuirealm::event::Key::Down);

    assert_eq!(
        model.composer_text(),
        "oneX",
        "the stashed draft is gone once the entry is edited"
    );
}

/// The frame text the Agents picker draws, so a test can tell whether it is open.
const AGENTS_PICKER_MARKER: &str = "Space toggle";

/// A harness whose root has one child, so the Agents picker can open.
fn harness_with_a_child() -> UiHarness {
    let mut harness = UiHarness::new();
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));
    harness
}

#[test]
fn down_on_a_non_empty_draft_outside_history_does_nothing() {
    let mut harness = harness_with_a_child();
    paste_text(&mut harness.model, "abc");

    harness.key(tuirealm::event::Key::Down);

    assert_eq!(harness.model.composer_text(), "abc");
    assert!(!harness.frame().contains(AGENTS_PICKER_MARKER));
}

#[test]
fn ctrl_n_on_an_empty_composer_does_not_open_the_agents_picker() {
    let mut harness = harness_with_a_child();

    harness.key_with_modifiers(
        tuirealm::event::Key::Char('n'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
    assert!(!harness.frame().contains(AGENTS_PICKER_MARKER));

    harness.key(tuirealm::event::Key::Down);
    let frame = harness.frame();
    assert!(
        frame.contains(AGENTS_PICKER_MARKER),
        "plain Down still opens it, so the check above can fail:\n{frame}"
    );
}

#[test]
fn history_survives_clear() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "keep");
    let id = submit_pasted(&mut model, &mut rx, "/clear");
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::NewSession),
    );

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "/clear");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "keep");
}

fn press_ctrl_c(model: &mut Model<FakeTerminal>) {
    send_key_with_modifiers(
        model,
        tuirealm::event::Key::Char('c'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
}

#[test]
fn clearing_a_recalled_entry_starts_the_history_over() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    submit_and_accept(&mut model, &mut rx, "two");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "two");

    press_ctrl_c(&mut model);
    assert_eq!(model.composer_text(), "");
    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(
        model.composer_text(),
        "two",
        "the newest entry, not the one before it"
    );
}

#[test]
fn down_after_clearing_a_recalled_entry_does_not_restore_the_old_draft() {
    let mut harness = harness_with_a_child();
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "one");
    paste_text(&mut harness.model, "half typed");
    harness.key(tuirealm::event::Key::Up);
    assert_eq!(harness.model.composer_text(), "one");

    press_ctrl_c(&mut harness.model);
    harness.key(tuirealm::event::Key::Down);

    assert_eq!(harness.model.composer_text(), "");
    assert!(
        harness.frame().contains(AGENTS_PICKER_MARKER),
        "Down on an empty Composer opens Agents again"
    );
}

#[test]
fn history_intents_are_ignored_while_the_composer_is_not_free() {
    let ignored = |setup: &dyn Fn(
        &mut Model<FakeTerminal>,
        &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    )| {
        let (mut model, mut rx) = sink_model();
        submit_and_accept(&mut model, &mut rx, "earlier");
        setup(&mut model, &mut rx);
        let before = model.composer_text();

        model.update(UiMsg::HistoryOlder);
        model.update(UiMsg::HistoryNewer {
            agents_shortcut: true,
        });

        assert_eq!(model.composer_text(), before);
    };

    ignored(&|model, rx| {
        submit_pasted(model, rx, "pending");
    });
    ignored(&|model, _| {
        present_question(model);
    });
    ignored(&|model, _| {
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
    });
}

#[test]
fn history_intents_are_ignored_while_an_approval_is_active() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "earlier");
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "call")]);

    harness.send(UiMsg::HistoryOlder);

    assert_eq!(harness.model.composer_text(), "");
}
