use super::*;

#[test]
fn the_footer_and_the_options_stay_visible_at_80_by_24() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs(
        "Run shell",
        vec![long_body("a", 60), tab("b", TabState::Open)],
    );

    let screen = screen(&mut panel, 80, 24);
    for text in [
        "Run shell",
        "1. one",
        "2. two",
        "3. three",
        "Esc cancel",
        "command line 0",
    ] {
        assert!(shows(&screen, text), "{text} missing from {screen:#?}");
    }
    assert!(!shows(&screen, "command line 59"));
}

#[test]
fn a_long_option_wraps_and_the_selection_scrolls_into_view() {
    let mut tab = tab("a", TabState::Open);
    tab.options = (1..=8)
        .map(|index| PromptOption {
            label: format!("choice {index} {}", "word ".repeat(30)),
            description: Some("describes it".into()),
        })
        .collect();
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    panel.arm();

    assert!(shows(&screen(&mut panel, 40, 14), "1. choice 1"));
    for _ in 0..7 {
        tap(&mut panel, Key::Down);
    }
    let scrolled = screen(&mut panel, 40, 14);
    assert!(shows(&scrolled, "8. choice 8"), "{scrolled:#?}");
    assert!(!shows(&scrolled, "1. choice 1"));
    assert!(shows(&scrolled, "Esc cancel"));
}

#[test]
fn the_tab_strip_marks_answered_and_unanswered_tabs() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs(
        "chip",
        vec![
            tab("first", TabState::Answered),
            tab("second", TabState::Open),
            tab("third", TabState::Sent),
        ],
    );
    let screen = screen(&mut panel, 80, 24);
    assert!(shows(&screen, "✔ first"), "{screen:#?}");
    assert!(shows(&screen, "□ second"));
    assert!(shows(&screen, "… third"));
}

#[test]
fn a_single_tab_shows_its_cell_without_arrows_or_the_call_key() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["only"]));
    let screen = screen(&mut panel, 80, 24);
    assert!(shows(&screen, " □ only"), "{screen:#?}");
    assert!(!shows(&screen, "←"), "{screen:#?}");
    assert!(!shows(&screen, "→"), "{screen:#?}");
    assert!(!shows(&screen, "←/→"), "{screen:#?}");
}

fn cell_at(buf: &ratatui::buffer::Buffer, text: &str) -> ratatui::buffer::Cell {
    let width = buf.area.width;
    for y in 0..buf.area.height {
        let row: String = (0..width)
            .map(|x| buf[(x, y)].symbol().to_owned())
            .collect();
        if let Some(byte) = row.find(text) {
            let x = u16::try_from(row[..byte].chars().count()).unwrap();
            return buf[(x, y)].clone();
        }
    }
    panic!("{text:?} not drawn");
}

fn buffer(
    panel: &mut PromptPanel<&'static str>,
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| panel.view(frame, frame.area()))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn only_the_selected_tab_cell_is_reversed() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["first", "second"]));
    let buf = buffer(&mut panel, 80, 24);
    assert!(
        cell_at(&buf, "first")
            .modifier
            .contains(ratatui::style::Modifier::REVERSED)
    );
    assert!(
        !cell_at(&buf, "second")
            .modifier
            .contains(ratatui::style::Modifier::REVERSED)
    );
}

#[test]
fn many_tabs_show_arrows_and_the_call_key_and_the_footer_is_one_line() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a", "b"]));
    let screen = screen(&mut panel, 80, 24);
    assert!(shows(&screen, "← "), "{screen:#?}");
    assert!(shows(&screen, " →"), "{screen:#?}");
    let footer: Vec<_> = screen
        .iter()
        .filter(|row| row.contains("Esc cancel"))
        .collect();
    assert_eq!(footer.len(), 1, "{screen:#?}");
    assert!(footer[0].contains("←/→ call · Tab note · Esc cancel"));
}

#[test]
fn the_chip_is_the_title_of_the_top_rule_and_has_no_row_of_its_own() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("Approve · reviewer", open(&["a"]));
    let screen = screen(&mut panel, 40, 24);
    assert_eq!(
        screen[0],
        format!("── Approve · reviewer {}", "─".repeat(18)),
        "{screen:#?}"
    );
    assert!(screen[1].contains("□ a"), "{screen:#?}");
    assert_eq!(
        screen.iter().filter(|row| row.contains("Approve")).count(),
        1,
        "{screen:#?}"
    );
    assert_eq!(screen[23], "─".repeat(40), "{screen:#?}");
}

fn described(key: &'static str) -> PromptTab<&'static str> {
    let mut tab = tab(key, TabState::Open);
    tab.options[1].description = Some("explains the second choice at some length".into());
    tab
}

#[test]
fn a_long_prose_body_wraps_at_words() {
    let mut tab = tab("a", TabState::Open);
    tab.body = vec![BodyLine::strong(
        "alpha bravo charlie delta echo foxtrot golf hotel",
    )];
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    let screen = screen(&mut panel, 27, 24);
    let body: Vec<_> = screen
        .iter()
        .filter(|row| row.starts_with("   │ "))
        .collect();
    assert_eq!(
        body,
        [
            "   │ alpha bravo charlie",
            "   │ delta echo foxtrot",
            "   │ golf hotel"
        ]
    );
}

fn hanging(text: &str, required_lines: usize) -> PromptPanel<&'static str> {
    let mut tab = tab("a", TabState::Open);
    tab.body = vec![BodyLine::strong(text).hanging()];
    tab.required_lines = required_lines;
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    panel
}

#[test]
fn a_hanging_line_indents_every_row_but_the_first() {
    let mut panel = hanging("alpha bravo charlie delta echo foxtrot golf hotel", 0);
    let body: Vec<_> = screen(&mut panel, 27, 24)
        .into_iter()
        .filter(|row| row.starts_with("   │ "))
        .collect();
    assert_eq!(
        body,
        [
            "   │ alpha bravo",
            "   │      charlie delta",
            "   │      echo foxtrot",
            "   │      golf hotel"
        ]
    );
    // One that fits stays as it is.
    let mut panel = hanging("alpha bravo charlie", 0);
    assert!(shows(
        &screen(&mut panel, 27, 24),
        "   │ alpha bravo charlie"
    ));
}

#[test]
fn a_hanging_line_keeps_all_its_text_on_a_panel_with_no_room_for_the_indent() {
    let text = "0123456789abcdefghijklmnopqrstuvwxyz";
    for width in 8..=16 {
        let mut panel = hanging(text, 0);
        let rows: Vec<_> = screen(&mut panel, width, 60)
            .into_iter()
            .filter_map(|row| row.strip_prefix("   │ ").map(str::to_owned))
            .collect();
        let drawn: String = rows.iter().map(|row| row.trim_start()).collect();
        assert_eq!(drawn, text, "{width}: {rows:#?}");
        // The padding and the bar take 7 cells, so the indent needs more than 5 others.
        assert_eq!(
            rows[1].starts_with("     "),
            width > 12,
            "{width}: {rows:#?}"
        );
    }
}

#[test]
fn a_required_hanging_line_arms_only_once_its_last_row_was_on_screen() {
    let mut panel = hanging("alpha bravo charlie delta echo foxtrot golf hotel", 1);
    let mut last_row_seen = false;
    for _ in 0..6 {
        let shown = screen(&mut panel, 27, 8);
        last_row_seen |= shows(&shown, "   │      golf hotel");
        let committed = tap(&mut panel, Key::Enter);
        assert_eq!(committed.is_some(), last_row_seen, "{shown:#?}");
        if last_row_seen {
            return;
        }
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
    }
    panic!("the last row was never drawn");
}

#[test]
fn a_long_description_wraps_at_words_with_the_indent_on_every_row() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![described("a")]);
    let screen = screen(&mut panel, 34, 24);
    let at = screen
        .iter()
        .position(|row| row.contains("2. two"))
        .expect("option drawn");
    assert_eq!(screen[at + 1], "       explains the second", "{screen:#?}");
    assert_eq!(
        screen[at + 2],
        "       choice at some length",
        "{screen:#?}"
    );
}

#[test]
fn options_sit_on_consecutive_rows_with_their_descriptions() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![described("a")]);
    let rows = screen(&mut panel, 80, 24);
    let one = rows.iter().position(|r| r.contains("1. one")).unwrap();
    assert!(rows[one + 1].contains("2. two"), "{rows:#?}");
    assert!(rows[one + 2].contains("explains"), "{rows:#?}");
    assert!(rows[one + 3].contains("3. three"), "{rows:#?}");
}

#[test]
fn the_note_editor_sits_between_the_selected_option_and_the_next() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    for ch in "why".chars() {
        tap(&mut panel, Key::Char(ch));
    }
    let screen = screen(&mut panel, 60, 24);
    let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
    // A one-line note takes one labelled row, and the next option follows at once.
    assert_eq!(screen[one + 1], "       note: why", "{screen:#?}");
    assert!(screen[one + 2].contains("2. two"), "{screen:#?}");
}

#[test]
fn a_note_under_a_described_option_is_followed_by_the_next_option() {
    let mut tab = open(&["a"]).remove(0);
    for option in &mut tab.options {
        option.description = Some(format!("about {}", option.label));
    }
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    panel.arm();
    let closed = panel.desired_height(60);
    tap(&mut panel, Key::Tab);
    tap(&mut panel, Key::Char('x'));
    assert_eq!(panel.desired_height(60), closed + 1);

    let screen = screen(&mut panel, 60, 30);
    let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
    assert_eq!(
        &screen[one + 1..=one + 3],
        ["       about one", "       note: x", "    2. two"],
        "{screen:#?}"
    );
}

#[test]
fn a_three_line_note_takes_three_rows() {
    let mut panel = armed(&["a"]);
    tap(&mut panel, Key::Tab);
    let closed = panel.desired_height(60);
    tap(&mut panel, Key::Char('a'));
    press(&mut panel, Key::Enter, KeyModifiers::SHIFT);
    tap(&mut panel, Key::Char('b'));
    press(&mut panel, Key::Enter, KeyModifiers::SHIFT);
    tap(&mut panel, Key::Char('c'));
    assert_eq!(panel.desired_height(60), closed + 2, "1 row grew to 3");
    let screen = screen(&mut panel, 60, 24);
    let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
    assert!(screen[one + 4].contains("2. two"), "{screen:#?}");
}

#[test]
fn body_rows_start_with_the_bar() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab_with("a", 2, 1)]);
    let screen = screen(&mut panel, 40, 24);
    assert!(screen.iter().any(|row| row == "   │ row 0"), "{screen:#?}");
    assert!(screen.iter().any(|row| row == "   │ row 1"), "{screen:#?}");
}

#[test]
fn the_selected_option_is_accent_and_the_others_are_not_bold() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    let buf = buffer(&mut panel, 80, 24);
    let theme = default_theme();
    let selected = cell_at(&buf, "❯ 1. one");
    assert_eq!(selected.fg, theme.accent_bold.fg.unwrap_or_default());
    assert!(selected.modifier.contains(ratatui::style::Modifier::BOLD));
    let other = cell_at(&buf, "  2. two");
    assert!(!other.modifier.contains(ratatui::style::Modifier::BOLD));
}

#[test]
fn spacers_collapse_on_a_short_terminal_while_the_options_stay() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["a"]));
    let tall = screen(&mut panel, 80, 24);
    let blanks = |rows: &[String]| {
        rows[1..rows.len() - 1]
            .iter()
            .filter(|r| r.is_empty())
            .count()
    };
    assert!(blanks(&tall) >= 3, "{tall:#?}");

    // strip, body, 3 options and the footer, with no spare row.
    let short = screen(&mut panel, 80, 8);
    assert_eq!(blanks(&short), 0, "{short:#?}");
    for text in ["1. one", "2. two", "3. three", "body of a", "Tab note"] {
        assert!(shows(&short, text), "{text} missing from {short:#?}");
    }
}

#[test]
fn a_rejected_tab_shows_why() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs(
        "chip",
        vec![tab("a", TabState::Rejected("could not save".into()))],
    );
    assert!(shows(&screen(&mut panel, 80, 24), "could not save"));
}

#[test]
fn terminal_control_text_is_not_drawn() {
    let mut tab = tab("a", TabState::Open);
    tab.body = vec![BodyLine::strong("ls \u{1b}[31mred")];
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", vec![tab]);
    let screen = screen(&mut panel, 80, 24);
    // The drawing layer would drop the escape byte on its own, so the leftover `[31m` is what
    // shows that the whole sequence was stripped.
    assert!(shows(&screen, "ls red"), "{screen:#?}");
    assert!(!shows(&screen, "[31m"), "{screen:#?}");
}

#[test]
fn a_cleared_panel_forgets_the_editor_label_and_error() {
    let mut panel = armed(&["a"]);
    panel.set_editor(Some("max agents".into()), Some("not a number".into()));
    panel.open_editor("a", 0, String::new());
    let before = screen(&mut panel, 80, 24);
    assert!(shows(&before, "max agents"), "{before:#?}");
    assert!(shows(&before, "not a number"), "{before:#?}");

    panel.clear();
    panel.set_tabs("chip", open(&["a"]));
    panel.arm();
    tap(&mut panel, Key::Tab);
    let after = screen(&mut panel, 80, 24);
    assert!(shows(&after, "note"), "{after:#?}");
    assert!(!shows(&after, "max agents"), "{after:#?}");
    assert!(!shows(&after, "not a number"), "{after:#?}");
}

#[test]
fn a_note_keeps_the_ui_stores_cursor_over_a_theme_change() {
    use miso_core::view_state::{CursorShape, CursorStyle};
    use miso_ui_store::ui::UiAction;
    let ui = Shared::<UiStore>::default();
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("Edit", open(&["call"]));
    ui.borrow_mut().dispatch(UiAction::Cursor(CursorStyle {
        shape: CursorShape::Underline,
        blink: false,
    }));
    for theme in [ThemeName::default(), ThemeName::Dracula] {
        ui.borrow_mut().dispatch(UiAction::Theme(theme));
        panel.follow_style(&ui);
        panel.open_editor("call", 0, "note".into());
        let buffer = buffer(&mut panel, 40, 20);
        let underlined = buffer
            .content
            .iter()
            .filter(|cell| cell.modifier.contains(ratatui::style::Modifier::UNDERLINED))
            .count();
        assert_eq!(underlined, 1, "{theme:?}");
    }
}

#[test]
fn the_selected_tab_stays_in_view_after_labels_with_sound_marks() {
    let mut panel = PromptPanel::new(ThemeName::default(), system_clock()).without_dwell();
    panel.set_tabs("chip", open(&["ｶﾞｶﾞｶﾞｶﾞｶﾞ", "last"]));
    panel.arm();
    tap(&mut panel, Key::Right);
    let screen = screen(&mut panel, 26, 20);
    assert!(shows(&screen, "□ last"), "{screen:#?}");
}
