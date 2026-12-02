use super::*;

#[test]
fn a_commit_disarms_and_the_keys_stay_inert_until_the_panel_is_armed_again() {
    let mut panel = armed(&["a", "b"]);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    assert_eq!(panel.selected(), Some("b"));

    assert_eq!(tap(&mut panel, Key::Enter), None);
    assert_eq!(tap(&mut panel, Key::Char('2')), None);

    panel.arm();
    assert_eq!(tap(&mut panel, Key::Char('2')), commit("b", 1));
}

#[test]
fn a_new_panel_is_disarmed_until_it_is_drawn() {
    let mut panel = PromptPanel::new(ActiveTheme::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn an_armed_digit_commits_that_option() {
    let mut panel = armed(&["a"]);
    assert_eq!(tap(&mut panel, Key::Char('3')), commit("a", 2));
}

#[test]
fn an_early_digit_only_highlights_and_enter_after_arming_commits_it() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ActiveTheme::default(), clock);
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    assert_eq!(tap(&mut panel, Key::Char('3')), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 2));
}

#[test]
fn a_digit_in_the_note_editor_goes_to_the_note() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    assert_eq!(tap(&mut panel, Key::Char('2')), None);
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 0,
            note: "2".into()
        })
    );
}

#[test]
fn a_note_stays_on_the_option_it_was_written_on() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    tap(&mut panel, Key::Char('x'));
    tap(&mut panel, Key::Tab);
    tap(&mut panel, Key::Down);
    let rows = screen(&mut panel, 60, 24);
    let one = rows.iter().position(|r| r.contains("1. one")).unwrap();
    assert_eq!(rows[one + 1], "       note: x", "{rows:#?}");
    assert!(rows[one + 2].contains("❯ 2. two"), "{rows:#?}");
    // Option 2 has no note of its own, so none goes with it.
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
}

#[test]
fn moving_back_to_a_noted_option_sends_its_note() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    tap(&mut panel, Key::Char('x'));
    tap(&mut panel, Key::Tab);
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Up);
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 0,
            note: "x".into()
        })
    );
}

#[test]
fn a_digit_past_the_last_option_changes_nothing() {
    let mut panel = armed(&["a"]);
    assert_eq!(tap(&mut panel, Key::Char('4')), None);
    assert_eq!(tap(&mut panel, Key::Char('9')), None);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn arrows_and_ctrl_n_p_move_the_highlight_within_the_options() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Down);
    press(&mut panel, Key::Char('n'), KeyModifiers::CONTROL);
    tap(&mut panel, Key::Down);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 2));

    panel.arm();
    tap(&mut panel, Key::Up);
    press(&mut panel, Key::Char('p'), KeyModifiers::CONTROL);
    tap(&mut panel, Key::Up);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn modified_enter_and_digits_do_nothing() {
    let mut panel = armed(&["a"]);
    for modifiers in [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SHIFT,
    ] {
        assert_eq!(press(&mut panel, Key::Enter, modifiers), None);
        assert_eq!(press(&mut panel, Key::Char('2'), modifiers), None);
    }
    // Nothing was selected by the modified digits, and the panel is still armed.
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn an_unbound_printable_key_does_nothing() {
    let mut panel = armed(&["a"]);
    assert_eq!(tap(&mut panel, Key::Char('j')), None);
    assert_eq!(press(&mut panel, Key::Char('A'), KeyModifiers::SHIFT), None);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn control_chords_do_nothing() {
    let mut panel = armed(&["a"]);
    assert_eq!(
        press(&mut panel, Key::Char('a'), KeyModifiers::CONTROL),
        None
    );
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn escape_and_ctrl_c_interrupt() {
    let mut panel = armed(&["a"]);
    assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
    assert_eq!(
        press(&mut panel, Key::Char('c'), KeyModifiers::CONTROL),
        Some(PanelOutcome::Interrupt)
    );
}

#[test]
fn escape_leaves_an_open_note_first_but_ctrl_c_interrupts_at_once() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    assert!(panel.is_editing());
    assert_eq!(
        press(&mut panel, Key::Char('c'), KeyModifiers::CONTROL),
        Some(PanelOutcome::Interrupt)
    );

    assert_eq!(tap(&mut panel, Key::Esc), None);
    assert!(!panel.is_editing());
    assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
}

#[test]
fn moving_between_tabs_disarms_and_stops_at_the_ends() {
    let mut panel = armed(&["a", "b"]);
    tap(&mut panel, Key::Left);
    assert_eq!(panel.selected(), Some("a"));
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));

    let mut panel = armed(&["a", "b"]);
    tap(&mut panel, Key::Right);
    assert_eq!(panel.selected(), Some("b"));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    panel.arm();
    tap(&mut panel, Key::Right);
    assert_eq!(panel.selected(), Some("b"));
    assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
}

#[test]
fn a_commit_moves_to_the_next_open_tab() {
    let mut panel = PromptPanel::new(ActiveTheme::default(), system_clock()).without_dwell();
    panel.set_tabs(
        "chip",
        vec![
            tab("a", TabState::Open),
            tab("b", TabState::Sent),
            tab("c", TabState::Open),
        ],
    );
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    assert_eq!(panel.selected(), Some("c"));
}

#[test]
fn a_sent_tab_cannot_be_committed_but_answered_and_rejected_ones_can() {
    let mut panel = PromptPanel::new(ActiveTheme::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab("a", TabState::Sent)]);
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), None);

    // An answered tab can be answered again, and so can one the agent refused.
    for state in [TabState::Answered, TabState::Rejected("no".into())] {
        let mut panel = PromptPanel::new(ActiveTheme::default(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab("a", state)]);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }
}

#[test]
fn a_reconcile_that_removes_the_selected_key_disarms_and_selects_the_next_tab() {
    let mut panel = armed(&["a", "b", "c"]);
    tap(&mut panel, Key::Right);
    panel.arm();
    assert_eq!(panel.selected(), Some("b"));

    panel.set_tabs("chip", open(&["a", "c"]));
    assert_eq!(panel.selected(), Some("c"));
    assert_eq!(tap(&mut panel, Key::Enter), None);

    // With nothing after it, the nearest earlier tab is chosen.
    panel.arm();
    panel.set_tabs("chip", open(&["a"]));
    assert_eq!(panel.selected(), Some("a"));
}

#[test]
fn a_reconcile_that_keeps_the_selected_key_stays_armed() {
    let mut panel = armed(&["a", "b"]);
    panel.set_tabs("chip", open(&["a", "b", "c"]));
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn drafts_and_notes_survive_a_reconcile_for_surviving_keys() {
    let mut panel = armed(&["a", "b"]);
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Tab);
    for ch in "why".chars() {
        tap(&mut panel, Key::Char(ch));
    }
    tap(&mut panel, Key::Tab);

    panel.set_tabs("chip", open(&["a", "c"]));
    panel.arm();
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 2,
            note: "why".into()
        })
    );
}

#[test]
fn a_note_row_appears_once_the_editor_closes() {
    let mut panel = armed(&["a"]);
    screen(&mut panel, 80, 24);
    tap(&mut panel, Key::Tab);
    for ch in "why".chars() {
        tap(&mut panel, Key::Char(ch));
    }
    screen(&mut panel, 80, 24);
    tap(&mut panel, Key::Tab);
    let rows = screen(&mut panel, 80, 24);
    assert!(shows(&rows, "note: why"), "{rows:#?}");
}

#[test]
fn set_editor_labels_the_open_editor_and_hangs_the_error_under_it() {
    let mut panel = armed(&["a"]);
    screen(&mut panel, 80, 24);
    tap(&mut panel, Key::Tab);
    let before = panel.desired_height(80);
    panel.set_editor(Some("max agents".into()), Some("not a number".into()));
    assert_eq!(panel.desired_height(80), before + 1);
    let rows = screen(&mut panel, 80, 24);
    assert!(shows(&rows, "       max agents:"), "{rows:#?}");
    assert!(shows(&rows, "       not a number"), "{rows:#?}");
    assert!(!shows(&rows, "note: "), "{rows:#?}");

    // Saved notes keep their own label once the editor closes.
    for ch in "5".chars() {
        tap(&mut panel, Key::Char(ch));
    }
    tap(&mut panel, Key::Esc);
    let rows = screen(&mut panel, 80, 24);
    assert!(shows(&rows, "note: 5"), "{rows:#?}");
    assert!(!shows(&rows, "not a number"), "{rows:#?}");
}

#[test]
fn open_editor_after_a_commit_commits_the_typed_text_once_drawn() {
    let mut panel = armed(&["a"]).staying_on_commit();
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    panel.open_editor("a", 1, "4".into());
    assert!(panel.is_editing());
    // Disarmed: typing lands in the editor but Enter is inert until a draw re-arms.
    tap(&mut panel, Key::Char('2'));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    screen(&mut panel, 80, 24);
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 1,
            note: "42".into()
        })
    );
}

#[test]
fn staying_on_commit_keeps_the_selected_tab() {
    let mut panel = PromptPanel::new(ActiveTheme::default(), system_clock())
        .without_dwell()
        .staying_on_commit();
    panel.set_tabs("chip", open(&["a", "b"]));
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    assert_eq!(panel.selected(), Some("a"));
}

#[test]
fn a_custom_footer_replaces_the_keys_and_tab_no_longer_opens_the_editor() {
    let mut panel = armed(&["a"]);
    panel.set_footer("Enter save · Esc close");
    let rows = screen(&mut panel, 80, 24);
    assert!(shows(&rows, "Enter save · Esc close"), "{rows:#?}");
    assert!(!shows(&rows, "Tab note"), "{rows:#?}");
    tap(&mut panel, Key::Tab);
    assert!(!panel.is_editing());
}

#[test]
fn each_tab_keeps_its_own_highlight_and_note() {
    let mut panel = armed(&["a", "b"]);
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Right);
    panel.arm();
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Left);
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
    // The commit moved on to "b", which kept its own highlight.
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), commit("b", 2));
}

#[test]
fn typing_in_the_note_editor_does_not_type_through_or_select() {
    let mut panel = armed(&["a"]);
    assert_eq!(tap(&mut panel, Key::Tab), None);
    for ch in "j2".chars() {
        assert_eq!(tap(&mut panel, Key::Char(ch)), None);
    }
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 0,
            note: "j2".into()
        })
    );
}

#[test]
fn escape_leaves_the_note_editor_before_it_interrupts() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    assert_eq!(tap(&mut panel, Key::Esc), None);
    assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
}

#[test]
fn an_empty_panel_ignores_every_key_but_the_interrupts() {
    let mut panel =
        PromptPanel::<&'static str>::new(ActiveTheme::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", Vec::new());
    panel.arm();
    assert_eq!(tap(&mut panel, Key::Enter), None);
    assert_eq!(tap(&mut panel, Key::Char('1')), None);
    assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
}
