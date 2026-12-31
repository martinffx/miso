use super::*;

#[test]
fn view_arms_the_panel_so_the_next_enter_commits() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    assert_eq!(tap(&mut panel, Key::Enter), None);

    screen(&mut panel, 80, 24);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_panel_with_no_room_does_not_arm() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 2);
    assert_eq!(tap(&mut panel, Key::Enter), None);
}

#[test]
fn the_body_scrolls_with_home_end_and_ctrl_arrows() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![long_body("a", 60)]);
    assert!(shows(&screen(&mut panel, 80, 24), "command line 0"));

    tap(&mut panel, Key::End);
    let end = screen(&mut panel, 80, 24);
    assert!(shows(&end, "command line 59"), "{end:#?}");
    assert!(!shows(&end, "command line 0"));

    tap(&mut panel, Key::Home);
    assert!(shows(&screen(&mut panel, 80, 24), "command line 0"));
    press(&mut panel, Key::Down, KeyModifiers::CONTROL);
    let scrolled = screen(&mut panel, 80, 24);
    assert!(!shows(&scrolled, "command line 0"), "{scrolled:#?}");
    assert!(shows(&scrolled, "command line 17"), "{scrolled:#?}");
}

#[test]
fn enter_is_inert_while_the_required_rows_are_cut_off() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);

    let screen = screen(&mut panel, 80, 12);
    assert!(!shows(&screen, "row 9"), "{screen:#?}");
    assert!(shows(&screen, "read the rest"), "{screen:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), None);
    assert_eq!(tap(&mut panel, Key::Char('2')), None);
}

#[test]
fn scrolling_through_the_required_rows_arms_the_panel() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
    screen(&mut panel, 80, 12);
    assert_eq!(tap(&mut panel, Key::Enter), None);

    let mut committed = None;
    for _ in 0..12 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        let screen = screen(&mut panel, 80, 12);
        if shows(&screen, "row 9") {
            committed = tap(&mut panel, Key::Enter);
            break;
        }
    }
    assert_eq!(committed, commit("a", 0));
}

#[test]
fn jumping_to_the_end_does_not_count_as_reading_the_start() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
    screen(&mut panel, 80, 12);

    tap(&mut panel, Key::End);
    let screen = screen(&mut panel, 80, 12);
    assert!(shows(&screen, "row 39"), "{screen:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), None);
}

#[test]
fn required_rows_that_fit_arm_on_the_first_draw() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 40, 5)]);
    screen(&mut panel, 80, 24);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_panel_too_short_to_show_any_body_never_arms() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 10, 3)]);
    screen(&mut panel, 80, 5);
    assert_eq!(tap(&mut panel, Key::Enter), None);
}

#[test]
fn the_banner_stays_pinned_while_the_body_scrolls() {
    let mut tab = tab_with("a", 40, 3);
    tab.banner = Some("Careful: this runs unsandboxed".into());
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);

    assert!(shows(&screen(&mut panel, 80, 16), "Careful"));
    tap(&mut panel, Key::End);
    let scrolled = screen(&mut panel, 80, 16);
    assert!(shows(&scrolled, "Careful"), "{scrolled:#?}");
    assert!(shows(&scrolled, "row 39"));
}

const DWELL: Duration = Duration::from_millis(300);

#[test]
fn enter_waits_out_the_dwell_after_the_tab_is_first_drawn() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    advance(&now, DWELL - Duration::from_millis(1));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    // The early Enter restarted the wait, so the original deadline no longer counts.
    advance(&now, Duration::from_millis(1));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn enter_acts_once_the_dwell_has_passed_untouched() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_commit_that_advances_to_the_next_tab_restarts_the_dwell() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a", "b"]));
    screen(&mut panel, 80, 24);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));

    // The next tab is drawn at once, but a second Enter a frame later is still too early.
    screen(&mut panel, 80, 24);
    advance(&now, Duration::from_millis(16));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
}

#[test]
fn a_snapshot_that_moves_the_selection_restarts_the_dwell() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a", "b"]));
    screen(&mut panel, 80, 24);
    advance(&now, DWELL);

    // The agent drops the selected call: the selection moves to "b" without a keystroke.
    panel.set_tabs("chip", open(&["b"]));
    screen(&mut panel, 80, 24);
    advance(&now, Duration::from_millis(16));
    assert_eq!(panel.selected(), Some("b"));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
}

#[test]
fn a_window_smaller_than_the_scroll_step_can_still_be_read_through() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
    // So small that the body window is one or two rows, less than the 3-row step.
    screen(&mut panel, 80, 9);

    let mut committed = None;
    for _ in 0..30 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        let screen = screen(&mut panel, 80, 9);
        if shows(&screen, "row 9") {
            committed = tap(&mut panel, Key::Enter);
            break;
        }
    }
    assert_eq!(committed, commit("a", 0));
}

/// A tab whose only body line is `words` words long, ending in `TAIL`, all of it required.
fn one_long_line(key: &'static str, words: usize) -> PromptTab<&'static str> {
    let mut tab = tab(key, TabState::Open);
    tab.body = vec![BodyLine::strong(
        (0..words)
            .map(|word| format!("w{word:04}"))
            .chain(["TAIL".to_owned()])
            .collect::<Vec<_>>()
            .join(" "),
    )];
    tab.required_lines = 1;
    tab
}

#[test]
fn a_long_wrapped_line_cannot_arm_before_its_tail_was_drawn() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![one_long_line("a", 400)]);

    let first = screen(&mut panel, 80, 28);
    assert!(!shows(&first, "TAIL"), "{first:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), None);

    let mut committed = None;
    let mut tail_drawn = false;
    for _ in 0..60 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        let drawn = screen(&mut panel, 80, 28);
        tail_drawn = shows(&drawn, "TAIL");
        committed = tap(&mut panel, Key::Enter);
        if committed.is_some() {
            break;
        }
    }
    assert!(tail_drawn, "armed before the tail was on screen");
    assert_eq!(committed, commit("a", 0));
}

#[test]
fn widening_mid_read_does_not_credit_rows_that_were_never_drawn() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![one_long_line("a", 90)]);
    screen(&mut panel, 30, 9);
    for _ in 0..3 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        screen(&mut panel, 30, 9);
    }

    let wide = screen(&mut panel, 200, 9);
    assert!(!shows(&wide, "TAIL"), "{wide:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), None);
}

#[test]
fn a_digit_inside_the_dwell_moves_the_highlight_and_waits_for_a_pause() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a", "b"]));
    screen(&mut panel, 80, 24);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    screen(&mut panel, 80, 24);

    advance(&now, Duration::from_millis(150));
    assert_eq!(tap(&mut panel, Key::Char('2')), None);
    advance(&now, Duration::from_millis(170));
    // 320 ms after the tab was drawn, but only 170 after the digit: still too soon.
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("b", 1));
}

#[test]
fn an_arrow_inside_the_dwell_restarts_it_like_a_digit() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    advance(&now, DWELL - Duration::from_millis(1));
    tap(&mut panel, Key::Down);
    advance(&now, Duration::from_millis(1));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
}

#[test]
fn a_letter_inside_the_dwell_restarts_it_so_the_enter_that_ends_a_message_answers_nothing() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    advance(&now, DWELL - Duration::from_millis(1));
    tap(&mut panel, Key::Char('x'));
    advance(&now, Duration::from_millis(1));
    assert_eq!(tap(&mut panel, Key::Enter), None);
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_page_of_scrolling_is_the_height_of_the_body_window() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![one_long_line("a", 3000)]);
    screen(&mut panel, 80, 28);

    let mut presses = 0;
    let mut committed = None;
    while committed.is_none() && presses < 40 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        screen(&mut panel, 80, 28);
        presses += 1;
        committed = tap(&mut panel, Key::Enter);
    }
    assert_eq!(committed, commit("a", 0));
    // About 230 wrapped rows in a window of roughly 18: a few pages, not one per 3 rows.
    assert!(presses <= 16, "took {presses} presses");
}

#[test]
fn an_armed_tab_whose_options_are_no_longer_drawn_is_disarmed_until_they_are() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    let cramped = screen(&mut panel, 40, 5);
    assert!(!shows(&cramped, "Tab note"), "{cramped:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), None);

    screen(&mut panel, 80, 24);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn narrowing_an_armed_tab_keeps_the_key_footer_and_the_commit() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![one_long_line("a", 40)]);
    screen(&mut panel, 200, 14);
    assert!(shows(&screen(&mut panel, 200, 14), "Tab note"));

    let narrow = screen(&mut panel, 30, 12);
    assert!(shows(&narrow, "Tab note"), "{narrow:#?}");
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_row_of_emoji_with_variation_selectors_is_wrapped_by_how_it_is_drawn() {
    let mut tab = tab("a", TabState::Open);
    tab.body = vec![BodyLine::strong(format!(
        "echo {} TAIL",
        "\u{2764}\u{fe0f}".repeat(60)
    ))];
    tab.required_lines = 1;
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    screen(&mut panel, 80, 28);

    let mut committed = None;
    let mut tail_drawn = false;
    for _ in 0..20 {
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        tail_drawn |= shows(&screen(&mut panel, 80, 28), "TAIL");
        committed = tap(&mut panel, Key::Enter);
        if committed.is_some() {
            break;
        }
    }
    assert!(tail_drawn, "armed with the tail of the row never drawn");
    assert_eq!(committed, commit("a", 0));
}

#[test]
fn a_digit_before_the_first_frame_chooses_nothing() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));

    assert_eq!(tap(&mut panel, Key::Char('2')), None);
    screen(&mut panel, 80, 24);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn rows_of_text_that_draw_wider_than_they_measure_are_wrapped_by_how_they_are_drawn() {
    // Lam+Alef and halfwidth katakana with a sound mark are measured narrower as strings
    // than the terminal draws them, one grapheme at a time.
    for unit in ["\u{644}\u{627}", "\u{ff76}\u{ff9e}"] {
        let mut tab = tab("a", TabState::Open);
        tab.body = vec![BodyLine::strong(format!("echo {} TAIL", unit.repeat(60)))];
        tab.required_lines = 1;
        let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        screen(&mut panel, 80, 28);

        let mut committed = None;
        let mut tail_drawn = false;
        for _ in 0..30 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            tail_drawn |= shows(&screen(&mut panel, 80, 28), "TAIL");
            committed = tap(&mut panel, Key::Enter);
            if committed.is_some() {
                break;
            }
        }
        assert!(tail_drawn, "{unit:?}: armed with the tail never drawn");
        assert_eq!(committed, commit("a", 0));
    }
}

#[test]
fn arrows_and_tab_before_the_first_frame_do_nothing() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));

    tap(&mut panel, Key::Down);
    tap(&mut panel, Key::Tab);
    assert!(!panel.is_editing());
    screen(&mut panel, 80, 24);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_prompt_squeezed_to_nothing_is_disarmed() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    screen(&mut panel, 80, 24);

    for height in [0, 1, 2] {
        screen(&mut panel, 80, height);
        assert_eq!(tap(&mut panel, Key::Enter), None, "height {height}");
        screen(&mut panel, 80, 24);
    }
}

#[test]
fn a_tab_is_drawn_once_a_frame_has_shown_it() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    assert!(!panel.is_drawn());
    screen(&mut panel, 80, 24);
    assert!(panel.is_drawn());
}

#[test]
fn a_held_enter_never_commits_until_it_pauses() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", open(&["a", "b", "c"]));
    screen(&mut panel, 80, 24);

    for _ in 0..30 {
        advance(&now, Duration::from_millis(33));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        screen(&mut panel, 80, 24);
    }
    advance(&now, DWELL);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

#[test]
fn a_resize_that_cuts_off_the_required_rows_during_the_dwell_disarms_the_panel() {
    // Fewer rows, then fewer columns, so the same line wraps past the window.
    for (tab, large, small) in [
        (tab_with("a", 40, 10), (80, 24), (80, 12)),
        (one_long_line("a", 90), (200, 24), (30, 9)),
    ] {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(ThemeName::default(), clock);
        panel.set_tabs("chip", vec![tab]);
        let drawn = screen(&mut panel, large.0, large.1);
        assert!(!shows(&drawn, "read the rest"), "{drawn:#?}");

        advance(&now, DWELL / 2);
        let cut = screen(&mut panel, small.0, small.1);
        assert!(shows(&cut, "Ctrl-↓: read"), "{cut:#?}");
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), None);

        // Read to the end of the required rows, it takes an answer again.
        for _ in 0..30 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            screen(&mut panel, small.0, small.1);
        }
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }
}

#[test]
fn opening_the_note_editor_during_the_dwell_does_not_disarm_the_panel() {
    // Tall enough for the ten required rows, and no taller: the editor takes one of them.
    let height = (1..40)
        .find(|&height| {
            let mut panel = PromptPanel::new(ThemeName::default(), system_clock());
            panel.set_tabs("chip", vec![tab_with("a", 10, 10)]);
            let drawn = screen(&mut panel, 80, height);
            shows(&drawn, "row 9") && shows(&drawn, "Tab note")
        })
        .unwrap();
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", vec![tab_with("a", 10, 10)]);
    screen(&mut panel, 80, height);

    advance(&now, DWELL / 2);
    tap(&mut panel, Key::Tab);
    assert!(panel.is_editing());
    screen(&mut panel, 80, height);
    for ch in "why".chars() {
        tap(&mut panel, Key::Char(ch));
    }
    screen(&mut panel, 80, height);

    advance(&now, DWELL);
    screen(&mut panel, 80, height);
    assert_eq!(
        tap(&mut panel, Key::Enter),
        Some(PanelOutcome::Commit {
            key: "a",
            option: 0,
            note: "why".into()
        })
    );
}

#[test]
fn a_resize_after_the_dwell_leaves_the_panel_armed() {
    let (clock, now) = test_clock();
    let mut panel = PromptPanel::new(ThemeName::default(), clock);
    panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
    screen(&mut panel, 80, 24);
    advance(&now, DWELL);
    screen(&mut panel, 80, 12);
    assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
}

/// Such a key may begin a Key Sequence, such as `<leader>1`, or end a message being typed, so the
/// digit after it answers nothing, however long the tab has been up.
#[test]
fn a_key_that_does_nothing_restarts_a_wait_already_over() {
    for (code, modifiers) in [
        (Key::Char('x'), KeyModifiers::CONTROL),
        (Key::Char('y'), KeyModifiers::NONE),
        (Key::Function(5), KeyModifiers::NONE),
        (Key::Char('1'), KeyModifiers::ALT),
        (Key::Char('9'), KeyModifiers::NONE),
    ] {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(ThemeName::default(), clock);
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);
        advance(&now, DWELL);

        assert_eq!(press(&mut panel, code, modifiers), None);
        assert_eq!(tap(&mut panel, Key::Char('2')), None, "{code:?}");
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1), "{code:?}");
    }
}
