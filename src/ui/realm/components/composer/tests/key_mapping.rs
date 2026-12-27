use super::*;

fn type_text(composer: &mut Composer, text: &str) {
    for ch in text.chars() {
        composer.on(&key(Key::Char(ch)));
    }
}

/// The draft after typing `hello world`, pressing `keys` and typing `X`.
fn after(keys: &[Event<NoUserEvent>]) -> String {
    let mut composer = Composer::detached();
    type_text(&mut composer, "hello world");
    for event in keys {
        assert_eq!(composer.on(event), None);
        assert_in_step(&composer);
    }
    composer.on(&key(Key::Char('X')));
    draft(&composer)
}

fn home() -> Event<NoUserEvent> {
    ctrl_key(Key::Char('a'))
}

fn right(times: usize) -> Vec<Event<NoUserEvent>> {
    vec![key(Key::Right); times]
}

#[test]
fn the_default_keymap_edits_the_draft() {
    let alt_backspace = key_with_modifiers(Key::Backspace, KeyModifiers::ALT);
    let cases: Vec<(&str, Vec<Event<NoUserEvent>>, &str)> = vec![
        ("ctrl+b", vec![ctrl_key(Key::Char('b'))], "hello worlXd"),
        ("left", vec![key(Key::Left)], "hello worlXd"),
        (
            "ctrl+f",
            vec![home(), ctrl_key(Key::Char('f'))],
            "hXello world",
        ),
        ("right", vec![home(), key(Key::Right)], "hXello world"),
        ("ctrl+a", vec![home()], "Xhello world"),
        ("home", vec![key(Key::Home)], "Xhello world"),
        (
            "ctrl+e",
            vec![home(), ctrl_key(Key::Char('e'))],
            "hello worldX",
        ),
        ("end", vec![home(), key(Key::End)], "hello worldX"),
        (
            "ctrl+k",
            [vec![home()], right(5), vec![ctrl_key(Key::Char('k'))]].concat(),
            "helloX",
        ),
        (
            "ctrl+u",
            [vec![home()], right(6), vec![ctrl_key(Key::Char('u'))]].concat(),
            "Xworld",
        ),
        ("ctrl+w", vec![ctrl_key(Key::Char('w'))], "hello X"),
        ("alt+backspace", vec![alt_backspace], "hello X"),
        ("alt+b", vec![alt_key(Key::Char('b'))], "hello Xworld"),
        (
            "alt+f",
            vec![home(), alt_key(Key::Char('f'))],
            "hello Xworld",
        ),
        ("alt+d", vec![home(), alt_key(Key::Char('d'))], "X world"),
        ("backspace", vec![key(Key::Backspace)], "hello worlX"),
        ("delete", vec![home(), key(Key::Delete)], "Xello world"),
        ("tab", vec![key(Key::Tab)], "hello world X"),
        (
            "ctrl+1 is not bound",
            vec![ctrl_key(Key::Char('1'))],
            "hello worldX",
        ),
        (
            "alt+x is not bound",
            vec![alt_key(Key::Char('x'))],
            "hello worldX",
        ),
    ];
    for (name, keys, expected) in cases {
        assert_eq!(after(&keys), expected, "{name}");
    }
}

#[test]
fn shift_characters_type() {
    let mut composer = Composer::detached();

    composer.on(&key_with_modifiers(Key::Char('A'), KeyModifiers::SHIFT));
    composer.on(&key(Key::Char('a')));

    assert_eq!(draft(&composer), "Aa");
}

#[test]
fn up_and_down_move_within_multi_line_text() {
    for (name, up, down) in [
        ("arrows", key(Key::Up), key(Key::Down)),
        (
            "ctrl+p and ctrl+n",
            ctrl_key(Key::Char('p')),
            ctrl_key(Key::Char('n')),
        ),
    ] {
        let mut composer = Composer::detached();
        type_text(&mut composer, "ab");
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
        type_text(&mut composer, "cd");

        assert_eq!(composer.on(&up), None, "{name}");
        composer.on(&key(Key::Char('X')));
        assert_eq!(draft(&composer), "abX\ncd", "{name}");

        assert_eq!(composer.on(&down), None, "{name}");
        composer.on(&key(Key::Char('Y')));
        assert_eq!(draft(&composer), "abX\ncdY", "{name}");
    }
}

#[test]
fn enter_with_a_modifier_inserts_a_newline_and_plain_enter_submits() {
    for modifiers in [
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
    ] {
        let (mut composer, mut rx) = sending_composer();
        type_text(&mut composer, "h");

        assert_eq!(
            composer.on(&key_with_modifiers(Key::Enter, modifiers)),
            None
        );

        assert_eq!(draft(&composer), "h\n", "{modifiers:?}");
        assert!(rx.try_recv().is_err(), "{modifiers:?}");
    }

    let (mut composer, mut rx) = sending_composer();
    type_text(&mut composer, "h");
    composer.on(&key(Key::Enter));
    assert!(matches!(
        rx.try_recv(),
        Ok(Action::SubmitComposer { text, .. }) if text == "h"
    ));
}

fn mode_composer() -> (Composer, crate::ui::store::test_support::ActionReceiver) {
    let (composer, rx) = sending_composer();
    let modes = vec![
        ModeCatalogEntry::new("code", "Code"),
        ModeCatalogEntry::new("plan", "Plan"),
    ];
    (composer.with_modes(modes, "code".into()), rx)
}

#[test]
fn shift_tab_cycles_the_mode() {
    let (mut composer, mut rx) = mode_composer();
    type_text(&mut composer, "h");

    assert_eq!(
        composer.on(&key_with_modifiers(Key::BackTab, KeyModifiers::SHIFT)),
        None
    );

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("plan".into()));
    assert!(rx.try_recv().is_err());
    assert_eq!(draft(&composer), "h");
}

#[test]
fn a_rebound_submit_sends_on_the_new_key_and_not_the_old() {
    let (mut composer, mut rx) = sending_composer();
    rebind(&composer, &[("composer.submit", "ctrl+s")]);
    type_text(&mut composer, "hi");

    composer.on(&key(Key::Enter));
    assert!(rx.try_recv().is_err(), "enter no longer submits");
    assert_eq!(draft(&composer), "hi");

    composer.on(&ctrl_key(Key::Char('s')));
    assert!(matches!(
        rx.try_recv(),
        Ok(Action::SubmitComposer { text, .. }) if text == "hi"
    ));
}

#[test]
fn a_rebound_newline_inserts_on_the_new_key_and_not_the_old() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("composer.newline", "ctrl+j")]);
    type_text(&mut composer, "h");

    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    assert_eq!(draft(&composer), "h", "shift+enter no longer inserts");

    composer.on(&ctrl_key(Key::Char('j')));
    assert_eq!(draft(&composer), "h\n");
}

#[test]
fn a_rebound_cycle_mode_cycles_on_the_new_key_and_not_the_old() {
    let (mut composer, mut rx) = mode_composer();
    rebind(&composer, &[("composer.cycle_mode", "ctrl+y")]);

    composer.on(&key_with_modifiers(Key::BackTab, KeyModifiers::SHIFT));
    assert!(rx.try_recv().is_err(), "shift+tab no longer cycles");

    composer.on(&ctrl_key(Key::Char('y')));
    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("plan".into()));
}

#[test]
fn a_single_chord_command_opens_its_picker_and_leaves_the_draft_alone() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("command.model", "ctrl+o")]);
    type_text(&mut composer, "hi");

    assert_eq!(composer.on(&ctrl_key(Key::Char('o'))), None);

    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Models)
    );
    assert_eq!(draft(&composer), "hi");
}

#[test]
fn a_single_chord_command_the_agent_acts_on_is_sent() {
    let (mut composer, mut rx) = sending_composer();
    rebind(&composer, &[("command.clear", "ctrl+l")]);
    type_text(&mut composer, "hi");

    composer.on(&ctrl_key(Key::Char('l')));

    assert!(matches!(
        rx.try_recv(),
        Ok(Action::SubmitComposer { text, .. }) if text == "/clear"
    ));
    assert_eq!(draft(&composer), "hi");
}

/// The chords the Composer is waiting on, as the UI Store holds them.
fn pending_chords(composer: &Composer) -> Option<Vec<Chord>> {
    composer
        .ui
        .borrow()
        .select(pending)
        .map(|pending| pending.chords().to_vec())
}

#[test]
fn the_leader_alone_waits_for_the_next_key() {
    let mut composer = Composer::detached();
    type_text(&mut composer, "hi");

    composer.on(&ctrl_key(Key::Char('x')));

    assert_eq!(draft(&composer), "hi");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(
        pending_chords(&composer),
        Some(vec!["ctrl+x".parse().unwrap()])
    );
}

#[test]
fn the_leader_then_m_opens_the_models_picker_and_leaves_the_draft_alone() {
    let mut composer = Composer::detached();
    type_text(&mut composer, "hi");

    composer.on(&ctrl_key(Key::Char('x')));
    assert_eq!(composer.on(&key(Key::Char('m'))), None);

    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Models)
    );
    assert_eq!(draft(&composer), "hi");
    assert_eq!(pending_chords(&composer), None);
}

#[test]
fn a_three_deep_sequence_runs_on_its_last_key_and_types_nothing_before_it() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("command.theme", "<leader>t y u")]);
    type_text(&mut composer, "hi");

    for event in [
        ctrl_key(Key::Char('x')),
        key(Key::Char('t')),
        key(Key::Char('y')),
    ] {
        composer.on(&event);
        assert_eq!(draft(&composer), "hi");
        assert_eq!(composer.ui.borrow().select(picker_open), None);
        assert!(pending_chords(&composer).is_some());
    }

    composer.on(&key(Key::Char('u')));

    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Themes)
    );
    assert_eq!(draft(&composer), "hi");
    assert_eq!(pending_chords(&composer), None);
}

#[test]
fn esc_while_a_sequence_is_pending_cancels_it_without_interrupting() {
    let (mut composer, mut rx) = sending_composer();
    type_text(&mut composer, "hi");
    composer.on(&ctrl_key(Key::Char('x')));

    assert_eq!(composer.on(&key(Key::Esc)), None);

    assert_eq!(pending_chords(&composer), None);
    assert_eq!(draft(&composer), "hi");
    assert!(rx.try_recv().is_err(), "nothing was sent");
}

#[test]
fn an_unbound_key_while_a_sequence_is_pending_cancels_it_and_is_not_typed() {
    let mut composer = Composer::detached();
    type_text(&mut composer, "hi");
    composer.on(&ctrl_key(Key::Char('x')));

    composer.on(&key(Key::Char('z')));

    assert_eq!(pending_chords(&composer), None);
    assert_eq!(draft(&composer), "hi");
    composer.on(&key(Key::Char('z')));
    assert_eq!(draft(&composer), "hiz", "the next key types again");
}

#[test]
fn a_paste_while_a_sequence_is_pending_cancels_it_and_inserts_the_text() {
    let mut composer = Composer::detached();
    type_text(&mut composer, "hi");
    composer.on(&ctrl_key(Key::Char('x')));

    composer.on(&Event::Paste("abc".into()));

    assert_eq!(pending_chords(&composer), None);
    assert_eq!(draft(&composer), "hiabc");
}

#[test]
fn a_locked_composer_ignores_the_leader() {
    let (mut composer, _rx, _fixture) = locked_after_sending(&[]);

    composer.on(&ctrl_key(Key::Char('x')));

    assert_eq!(pending_chords(&composer), None);
}

/// The key sent after `submitted` was accepted for sending, and what the Agent was asked.
fn locked_after_sending(
    entries: &[(&str, &str)],
) -> (
    Composer,
    crate::ui::store::test_support::ActionReceiver,
    crate::ui::store::test_support::LiveFixture,
) {
    let (mut composer, rx, fixture) = rooted_sending_composer();
    rebind(&composer, entries);
    composer.on(&Event::Paste("submitted".into()));
    composer
        .agent
        .borrow_mut()
        .submit("submitted".into(), SubmissionSource::Picker)
        .unwrap();
    (composer, rx, fixture)
}

#[test]
fn locked_composer_preserves_text_and_only_allows_interrupt() {
    let (mut composer, mut rx, fixture) = locked_after_sending(&[]);
    assert_eq!(composer.on(&Event::Paste("more".into())), None);
    assert_eq!(composer.on(&key(Key::Enter)), None);
    assert_eq!(composer.on(&key(Key::Char('x'))), None);
    assert_eq!(composer.on(&ctrl_key(Key::Char('c'))), None);
    // The awaited submission is active work: the interrupt cancels it.
    let root = fixture.live.session().id();
    let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv_to().ok()).collect();
    assert_eq!(
        sent.last(),
        Some(&(
            root,
            crate::ui::store::test_support::cancel_of(fixture.live.session())
        ))
    );
    assert_eq!(composer_text(&composer), "submitted");
    assert_eq!(draft(&composer), "submitted");
}

#[test]
fn locked_composer_interrupts_on_esc_and_ctrl_c() {
    for event in [key(Key::Esc), ctrl_key(Key::Char('c'))] {
        let (mut composer, mut rx, fixture) = locked_after_sending(&[]);
        while rx.try_recv_to().is_ok() {}

        assert_eq!(composer.on(&event), None);

        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv_to().ok()).collect();
        assert_eq!(
            sent.last(),
            Some(&(
                fixture.live.session().id(),
                crate::ui::store::test_support::cancel_of(fixture.live.session())
            )),
            "{event:?}"
        );
    }
}

#[test]
fn locked_composer_follows_a_rebound_interrupt_and_drops_other_bound_keys() {
    let (mut composer, mut rx, fixture) = locked_after_sending(&[
        ("composer.interrupt", "ctrl+g"),
        ("command.model", "ctrl+o"),
    ]);
    while rx.try_recv_to().is_ok() {}

    composer.on(&key(Key::Esc));
    composer.on(&key(Key::Enter));
    composer.on(&ctrl_key(Key::Char('o')));
    composer.on(&key_with_modifiers(Key::BackTab, KeyModifiers::SHIFT));
    assert!(rx.try_recv_to().is_err(), "nothing but an interrupt acts");
    assert_eq!(composer.ui.borrow().select(picker_open), None);

    composer.on(&ctrl_key(Key::Char('g')));
    let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv_to().ok()).collect();
    assert_eq!(
        sent.last(),
        Some(&(
            fixture.live.session().id(),
            crate::ui::store::test_support::cancel_of(fixture.live.session())
        ))
    );
    assert_eq!(draft(&composer), "submitted");
}

/// A rooted Composer whose Session has todos, so the Checklist can be toggled.
fn composer_with_todos() -> Composer {
    use crate::agent::todo::{TodoItem, TodoStatus};
    let (composer, _rx, mut fixture) = rooted_sending_composer();
    let mut next = fixture.live.session().clone();
    *next.todos_mut_for_test() = [TodoItem {
        content: "task".into(),
        status: TodoStatus::InProgress,
    }]
    .into_iter()
    .collect();
    fixture.replace(&next);
    composer.agent.borrow_mut().drain_inbound();
    composer.agent.borrow_mut().pin_root();
    composer
}

fn checklist_expanded(composer: &Composer) -> bool {
    composer
        .ui
        .borrow()
        .select(crate::ui::store::ui::checklist_expanded)
}

#[test]
fn a_rebound_checklist_toggle_expands_on_the_new_key_and_not_the_old() {
    let mut composer = composer_with_todos();
    rebind(&composer, &[("checklist.toggle", "ctrl+g")]);

    composer.on(&ctrl_key(Key::Char('t')));
    assert!(!checklist_expanded(&composer), "ctrl+t no longer toggles");

    composer.on(&ctrl_key(Key::Char('g')));
    assert!(checklist_expanded(&composer));
}

#[test]
fn the_default_checklist_toggle_needs_todos() {
    let mut composer = Composer::detached();

    composer.on(&ctrl_key(Key::Char('t')));

    assert!(!checklist_expanded(&composer));
}

fn verbosity(composer: &Composer) -> crate::ui::components::Verbosity {
    composer.ui.borrow().select(crate::ui::store::ui::verbosity)
}

#[test]
fn the_default_verbose_toggle_flips_verbosity_whatever_the_draft() {
    use crate::ui::components::Verbosity;
    let mut composer = Composer::detached();
    type_text(&mut composer, "hi");

    composer.on(&ctrl_key(Key::Char('o')));
    assert_eq!(verbosity(&composer), Verbosity::Verbose);
    assert_eq!(draft(&composer), "hi");

    composer.on(&ctrl_key(Key::Char('o')));
    assert_eq!(verbosity(&composer), Verbosity::Quiet);
}

#[test]
fn a_rebound_verbose_toggle_moves_to_the_new_key() {
    use crate::ui::components::Verbosity;
    let mut composer = Composer::detached();
    rebind(&composer, &[("verbose.toggle", "ctrl+g")]);

    composer.on(&ctrl_key(Key::Char('o')));
    assert_eq!(
        verbosity(&composer),
        Verbosity::Quiet,
        "ctrl+o no longer toggles"
    );

    composer.on(&ctrl_key(Key::Char('g')));
    assert_eq!(verbosity(&composer), Verbosity::Verbose);
}

#[test]
fn a_rebound_help_opener_opens_help_on_an_empty_draft_only() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.help", "ctrl+h")]);

    composer.on(&ctrl_key(Key::Char('h')));
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Help)
    );

    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.help", "ctrl+h")]);
    type_text(&mut composer, "a");
    composer.on(&ctrl_key(Key::Char('h')));
    assert_eq!(composer.ui.borrow().select(picker_open), None);

    composer.on(&key(Key::Char('?')));
    assert_eq!(draft(&composer), "a?", "? is plain text once unbound");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
}

#[test]
fn slash_in_the_middle_of_a_draft_is_typed_not_opened() {
    let mut composer = Composer::detached();
    type_text(&mut composer, "a/");

    assert_eq!(draft(&composer), "a/");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
}

#[test]
fn shift_enter_inserts_a_newline_in_the_file_picker_even_when_newline_is_rebound() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("composer.newline", "ctrl+j")]);
    composer.on(&key(Key::Char('@')));
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Files)
    );

    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));

    assert_eq!(draft(&composer), "@\n");
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Files)
    );
}

#[test]
fn esc_with_modifiers_cancels_a_pending_sequence_too() {
    let (mut composer, mut rx) = sending_composer();
    rebind(&composer, &[("command.model", "<leader> m")]);
    type_text(&mut composer, "hi");
    composer.on(&ctrl_key(Key::Char('x')));
    assert!(pending_chords(&composer).is_some());

    assert_eq!(composer.on(&ctrl_key(Key::Esc)), None);

    assert_eq!(pending_chords(&composer), None);
    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(draft(&composer), "hi");
    assert!(rx.try_recv().is_err(), "nothing was sent");
}

#[test]
fn a_leader_that_arrives_while_a_prompt_waits_records_no_pending() {
    let (mut composer, _rx, mut fixture) = rooted_sending_composer();
    fixture.seat_on(&crate::ui::store::test_support::asking(1).0);
    {
        let mut agent = composer.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
        agent.observe_prompts();
    }
    assert!(!composer_free(composer.agent.borrow().state()));

    composer.on(&ctrl_key(Key::Char('x')));

    assert_eq!(pending_chords(&composer), None);
}

#[test]
fn a_sequence_bound_commands_opener_types_its_slash_only_at_the_draft_start() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.commands", "<leader>/")]);

    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('/')));

    assert_eq!(draft(&composer), "/");
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Commands)
    );

    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.commands", "<leader>/")]);
    type_text(&mut composer, "a");
    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('/')));

    assert_eq!(
        draft(&composer),
        "a",
        "the last key of a sequence is not text"
    );
    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(pending_chords(&composer), None);
}

#[test]
fn a_sequence_bound_files_opener_types_its_at_only_at_a_word_start() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.files", "<leader>f")]);
    type_text(&mut composer, "see ");

    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('f')));

    assert_eq!(draft(&composer), "see @");
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Files)
    );

    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.files", "<leader>f")]);
    type_text(&mut composer, "see");
    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('f')));

    assert_eq!(draft(&composer), "see");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(pending_chords(&composer), None);
}

#[test]
fn a_sequence_bound_help_opener_opens_help_on_an_empty_draft_only() {
    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.help", "<leader>k")]);
    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('k')));
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Help)
    );

    let mut composer = Composer::detached();
    rebind(&composer, &[("picker.help", "<leader>k")]);
    type_text(&mut composer, "a");
    composer.on(&ctrl_key(Key::Char('x')));
    composer.on(&key(Key::Char('k')));

    assert_eq!(draft(&composer), "a");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(pending_chords(&composer), None);
}
