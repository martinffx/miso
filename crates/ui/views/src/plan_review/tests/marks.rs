use super::*;
use crate::plan_review::marks::changed;
use miso_ui_components::theme::colors;
use ratatui::text::Line;

const FIRST: &str = "# Title\n\nAlpha\n\nBravo\n\nCharlie";
const SECOND: &str = "# Title\n\nAlpha\n\nBravo two\n\nCharlie\n\nDelta";

/// The text of each plan row with a bar.
fn barred(screen: &[String]) -> Vec<&str> {
    screen
        .iter()
        .filter_map(|row| row.strip_prefix('▎'))
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .collect()
}

fn marked(rig: &mut Rig) -> Vec<String> {
    let screen = rig.screen(80, 30);
    barred(&screen).into_iter().map(str::to_owned).collect()
}

/// `FIRST` drawn, then replaced by `SECOND`.
fn revised() -> Rig {
    let mut rig = Rig::with(PATH, FIRST);
    rig.screen(80, 30);
    rig.replace(PATH, SECOND);
    rig
}

#[test]
fn a_first_review_marks_nothing() {
    let mut rig = Rig::with(PATH, FIRST);
    let screen = rig.screen(80, 30);
    assert!(!screen.iter().any(|row| row.contains('▎')), "{screen:#?}");
}

#[test]
fn a_revision_marks_the_new_and_changed_rows() {
    assert_eq!(marked(&mut revised()), ["Bravo two", "Delta"]);
}

#[test]
fn a_removal_marks_nothing() {
    let mut rig = Rig::with(PATH, FIRST);
    rig.screen(80, 30);
    rig.replace(PATH, "# Title\n\nAlpha\n\nCharlie");
    let screen = rig.screen(80, 30);
    assert!(!screen.iter().any(|row| row.contains('▎')), "{screen:#?}");
}

#[test]
fn each_revision_is_compared_with_the_one_before_it() {
    let mut rig = revised();
    rig.screen(80, 30);
    rig.replace(PATH, &SECOND.replace("Alpha", "Alpha two"));
    assert_eq!(marked(&mut rig), ["Alpha two"]);
}

#[test]
fn a_refresh_without_an_edit_keeps_the_marks() {
    let mut rig = revised();
    rig.screen(80, 30);
    rig.replace(PATH, SECOND);
    assert_eq!(marked(&mut rig), ["Bravo two", "Delta"]);
}

#[test]
fn another_path_has_no_marks_and_forgets_the_earlier_one() {
    let mut rig = revised();
    rig.screen(80, 30);
    rig.replace("/tmp/plans/other.md", FIRST);
    assert_eq!(marked(&mut rig), [""; 0]);
    rig.replace(PATH, FIRST);
    assert_eq!(marked(&mut rig), [""; 0]);
}

#[test]
fn the_last_plan_drawn_is_compared_with_after_its_review_closed() {
    let mut rig = Rig::with(PATH, FIRST);
    rig.screen(80, 30);
    rig.request_again(PATH, SECOND);
    assert_eq!(marked(&mut rig), ["Bravo two", "Delta"]);
}

#[test]
fn marks_survive_a_resize_and_leave_unchanged_paragraphs_unmarked() {
    let long = "one two three four five six seven eight nine ten";
    let before = format!("{long}\n\nUnchanged paragraph\n\nTail");
    let mut rig = Rig::with(PATH, &before);
    rig.screen(80, 30);
    rig.replace(PATH, &before.replace("two", "changed"));
    for width in [80, 24, 80] {
        let screen = rig.screen(width, 30);
        let marks = barred(&screen);
        assert!(
            marks.iter().any(|row| row.contains("changed")),
            "{screen:#?}"
        );
        assert!(
            !marks
                .iter()
                .any(|row| row.contains("paragraph") || *row == "Tail"),
            "{screen:#?}"
        );
    }
}

#[test]
fn a_frame_with_no_plan_row_is_not_seen() {
    let mut rig = Rig::with(PATH, FIRST);
    rig.screen(80, 30);
    rig.replace(PATH, SECOND);
    rig.screen(1, 30);
    rig.screen(80, 0);
    rig.replace(PATH, &SECOND.replace("Alpha", "Alpha two"));
    assert_eq!(marked(&mut rig), ["Alpha two", "Bravo two", "Delta"]);
}

#[test]
fn the_bar_takes_the_themes_colour_and_draws_the_same_twice() {
    let mut rig = revised();
    for theme in [
        ThemeName::Default,
        ThemeName::Catppuccin,
        ThemeName::Dracula,
        ThemeName::Gruvbox,
        ThemeName::Solarized,
    ] {
        rig.ui.borrow_mut().dispatch(UiAction::Theme(theme));
        let buffer = rig.buffer(80, 30);
        let bar = buffer.content().iter().find(|cell| cell.symbol() == "▎");
        assert_eq!(
            bar.map(|cell| Some(cell.fg)),
            Some(colors(theme).diff_add.fg)
        );
        assert_eq!(buffer, rig.buffer(80, 30));
    }
}

/// The barred rows after `before` is drawn and replaced by `after`.
fn marks_between(before: &str, after: &str) -> Vec<String> {
    let mut rig = Rig::with(PATH, before);
    rig.screen(80, 30);
    rig.replace(PATH, after);
    marked(&mut rig)
}

#[test]
fn a_change_of_style_alone_is_marked() {
    let before = "Keep the old step\n\nRun the tests";
    for (after, row) in [
        (
            "~~Keep the old step~~\n\nRun the tests",
            "Keep the old step",
        ),
        (
            "Keep the **old** step\n\nRun the tests",
            "Keep the old step",
        ),
        ("Keep the old step\n\nRun the *tests*", "Run the tests"),
        ("Keep the old step\n\nRun the `tests`", "Run the tests"),
    ] {
        assert_eq!(marks_between(before, after), [row], "{after:?}");
    }
}

#[test]
fn highlighted_code_marks_only_the_changed_line_and_nothing_before_it() {
    let code = "```rust\nlet a = 1;\nlet b = 2;\nlet c = 3;\n```";
    let marks = marks_between(code, &code.replace("b = 2", "b = 20"));
    assert_eq!(marks, ["let b = 20;"]);
}

#[test]
fn another_theme_marks_nothing_more() {
    let code = format!("{FIRST}\n\n```rust\nlet a = 1;\n```");
    let mut rig = Rig::with(PATH, &code);
    rig.screen(80, 30);
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::Theme(ThemeName::Dracula));
    assert_eq!(marked(&mut rig), [""; 0]);

    rig.replace(PATH, &code.replace("Bravo", "Bravo two"));
    assert_eq!(marked(&mut rig), ["Bravo two"]);
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::Theme(ThemeName::Gruvbox));
    assert_eq!(marked(&mut rig), ["Bravo two"]);
}

#[test]
fn the_comparisons_time_is_counted_from_the_views_clock() {
    let mut rig = Rig::with(PATH, FIRST);
    rig.screen(80, 30);
    // Out of time before it starts, so what lies between the two changes is marked too.
    *rig.now.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    rig.replace(
        PATH,
        &FIRST
            .replace("Alpha", "Alpha two")
            .replace("Charlie", "Charlie two"),
    );
    assert_eq!(marked(&mut rig), ["Alpha two", "Bravo", "Charlie two"]);
}

#[test]
fn a_removal_under_an_approval_gives_the_reason_without_a_mark() {
    let mut rig = Rig::with(PATH, FIRST);
    rig.arm();
    rig.press(Key::Enter);
    rig.sent();
    rig.fail("The plan changed on disk. Read it again before deciding.");
    rig.replace(PATH, "# Title\n\nAlpha\n\nCharlie");
    let screen = rig.screen(80, 30);
    assert!(shows(&screen, "The plan changed on disk."), "{screen:#?}");
    assert!(!screen.iter().any(|row| row.contains('▎')), "{screen:#?}");
}

#[test]
fn a_comparison_out_of_time_marks_every_changed_row() {
    let rows = |step: usize| -> Vec<Line<'static>> {
        (0..20_000)
            .map(|i| Line::from(format!("row {}", i * step % 20_011)))
            .collect()
    };
    let (before, now) = (rows(1), rows(7));
    let marks = changed(&before, &now, Instant::now());
    let kept = marks.iter().filter(|marked| !**marked).count();
    // Without time only the ends the two share may stay unmarked.
    assert!(
        before
            .iter()
            .zip(&now)
            .zip(&marks)
            .all(|((a, b), marked)| *marked || a == b)
    );
    assert!(kept < 100, "{kept}");
}
