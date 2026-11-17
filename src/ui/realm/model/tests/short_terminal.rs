use super::*;
use crate::ui::realm::model::layout::STREAM_COMPOSER_GAP_HEIGHT;

/// (status, mode line) heights chosen by `layout::measure` for a Composer-heavy draft.
fn footer_heights(height: u16, activity: bool) -> (u16, u16) {
    let metrics = measured(height, 30, activity, None);
    (metrics.status_height, metrics.mode_line_height)
}

#[test]
fn short_terminals_give_up_the_mode_line_then_the_status_bar() {
    // Fixed rows: stream 1 + gap 1 + Composer 3 = 5 (+1 with the Activity Row).
    assert_eq!(footer_heights(5, false), (0, 0));
    assert_eq!(footer_heights(6, false), (1, 0));
    assert_eq!(footer_heights(7, false), (1, 1));
    assert_eq!(footer_heights(6, true), (0, 0));
    assert_eq!(footer_heights(7, true), (1, 0));
    assert_eq!(footer_heights(8, true), (1, 1));
}

#[test]
fn short_terminals_keep_a_composer_text_row() {
    for activity in [false, true] {
        let fixed = 5 + u16::from(activity);
        for height in fixed..=10 {
            let metrics = measured(height, 30, activity, None);
            let areas = metrics.areas(ratatui::layout::Rect::new(
                0,
                0,
                80,
                metrics.viewport_height,
            ));

            assert!(
                areas.composer.height >= MIN_COMPOSER_HEIGHT,
                "height {height}, activity {activity}: composer {}",
                areas.composer.height
            );
            assert!(metrics.viewport_height <= height);
            assert_eq!(areas.mode_line.height, metrics.mode_line_height.min(1));
        }
    }
}

#[test]
fn an_open_picker_keeps_its_row_in_a_short_terminal() {
    let metrics = measured(5, 1, false, Some(picker_of(3)));

    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 0);
}

#[test]
fn an_open_picker_keeps_a_composer_text_row_while_streaming() {
    // 7 rows: stream 1 + gap 1 + Activity 1 + Composer 3 leave one row for the picker.
    let metrics = measured(7, 1, true, Some(picker_of(3)));

    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 0);
    assert!(metrics.composer_height >= MIN_COMPOSER_HEIGHT);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.activity_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        7
    );
}

#[test]
fn a_tall_enough_terminal_shows_the_whole_picker() {
    // 10 rows: 1 + 1 + 3 + Mode Line 1 leave 4 rows, so a 5-item picker is capped at 4 and
    // the rows still add up to the terminal height.
    let metrics = measured(10, 1, false, Some(picker_of(5)));

    assert_eq!(metrics.status_height, 4);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        10
    );
}

#[test]
fn rows_never_exceed_the_terminal_with_a_picker_open() {
    for activity in [false, true] {
        for items in [1, 3, 5, 12] {
            // A picker always keeps one row, so the smallest fitting terminal has one more.
            let smallest = MIN_STREAM_HEIGHT
                + STREAM_COMPOSER_GAP_HEIGHT
                + if activity { ACTIVITY_HEIGHT } else { 0 }
                + MIN_COMPOSER_HEIGHT
                + 1;
            for height in smallest..=14 {
                let m = measured(height, 30, activity, Some(picker_of(items)));
                let total = m.stream_height
                    + m.stream_composer_gap_height
                    + m.activity_height
                    + m.todo_height
                    + m.composer_height
                    + m.status_height
                    + m.mode_line_height;
                assert!(
                    total <= height,
                    "height {height}, activity {activity}, items {items}: rows {total}"
                );
                assert!(m.composer_height >= MIN_COMPOSER_HEIGHT);
            }
        }
    }
}
