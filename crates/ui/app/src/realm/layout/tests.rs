use super::*;

fn inputs(terminal_height: u16) -> LayoutInputs {
    LayoutInputs {
        display_mode: DisplayMode::Scrollback,
        terminal_height,
        composer_lines: 1,
        stream_lines: 0,
        activity_rows: 0,
        picker: None,
        todo_rows: 0,
        mcp_rows: 0,
        prompt_rows: None,
    }
}

fn total(layout: &Layout) -> u16 {
    layout.transcript_height
        + layout.stream_height
        + layout.stream_composer_gap_height
        + layout.activity_height
        + layout.todo_height
        + layout.agents_height
        + layout.mcp_height
        + layout.prompt_height
        + layout.composer_height
        + layout.status_height
        + layout.mode_line_height
}

#[test]
fn a_prompt_takes_the_composers_place_and_leaves_the_stream_its_minimum() {
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(40),
            ..inputs(20)
        },
        |_| 0,
    );

    assert_eq!(layout.composer_height, 0);
    // 20 rows less gap, Status Bar and Mode Line, less the stream's minimum row.
    assert_eq!(layout.prompt_height, 16);
    assert_eq!(layout.stream_height, MIN_STREAM_HEIGHT);
    assert!(total(&layout) <= 20);
}

#[test]
fn a_prompt_is_capped_at_its_maximum() {
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(60),
            ..inputs(80)
        },
        |_| 0,
    );

    assert_eq!(layout.prompt_height, PROMPT_MAX_HEIGHT);
}

#[test]
fn the_agent_rows_are_offered_what_the_prompt_leaves_up_to_the_cap() {
    let mut offered = None;
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(10),
            ..inputs(30)
        },
        |cap| {
            offered = Some(cap);
            cap
        },
    );

    // 30 less gap, Status Bar and Mode Line is 27; the prompt takes 10, which leaves 17 less the
    // stream's row, so the constant cap bounds the band, and its blank row leaves 6 rows.
    assert_eq!(layout.prompt_height, 10);
    assert_eq!(offered, Some(AGENT_ROWS_MAX));
    assert_eq!(layout.agents_height, AGENT_ROWS_MAX + 1);
    assert_eq!(layout.viewport_height, layout.stream_height + 3 + 10 + 7);
    assert_eq!(total(&layout), layout.viewport_height);
}

#[test]
fn the_prompt_is_placed_before_the_agent_rows_in_a_short_terminal() {
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(30),
            ..inputs(12)
        },
        |cap| cap,
    );

    // The prompt takes all but the stream's row, so the rows get nothing.
    assert_eq!(layout.agents_height, 0);
    assert!(layout.prompt_height > 0);
    assert!(layout.stream_height >= MIN_STREAM_HEIGHT);
    assert!(total(&layout) <= 12);
}

#[test]
fn a_tall_prompt_and_the_agent_rows_keep_the_status_bar_and_the_mode_line() {
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(14),
            ..inputs(24)
        },
        |cap| cap.min(6),
    );

    assert_eq!(layout.prompt_height, 14);
    assert_eq!(layout.agents_height, 6);
    assert_eq!(layout.status_height, STATUS_HEIGHT);
    assert_eq!(layout.mode_line_height, MODE_LINE_HEIGHT);
    assert_eq!(layout.stream_height, MIN_STREAM_HEIGHT);
    assert!(total(&layout) <= 24);
}

#[test]
fn the_agent_rows_sit_below_the_mode_line() {
    let layout = measure(inputs(24), |cap| cap.min(3));
    let areas = layout.areas(Rect::new(0, 0, 80, layout.viewport_height));

    assert_eq!(areas.agents.height, 3);
    assert_eq!(areas.mode_line.y, areas.status.bottom());
    // One blank row separates the Mode Line from the rows.
    assert_eq!(areas.agents.y, areas.mode_line.bottom() + 1);
    assert_eq!(areas.agents.bottom(), layout.viewport_height);
    assert_eq!(total(&layout), layout.viewport_height);
}

#[test]
fn the_agent_rows_sit_below_the_mode_line_under_a_picker() {
    let layout = measure(
        LayoutInputs {
            picker: Some(picker_of(3)),
            ..inputs(24)
        },
        |cap| cap.min(2),
    );
    let areas = layout.areas(Rect::new(0, 0, 80, layout.viewport_height));

    assert_eq!(areas.status.height, 3);
    assert_eq!(areas.agents.height, 2);
    assert_eq!(areas.mode_line.y, areas.status.bottom());
    assert_eq!(areas.agents.y, areas.mode_line.bottom() + 1);
}

#[test]
fn the_agent_rows_are_capped_at_a_constant_not_a_third_of_the_height() {
    let layout = measure(inputs(60), |cap| cap.min(20));

    assert_eq!(layout.agents_height, AGENT_ROWS_MAX + 1);
    assert_eq!(total(&layout), layout.viewport_height);
}

#[test]
fn the_agent_rows_give_way_before_the_status_bar_and_the_mode_line() {
    let rows = |height| {
        let layout = measure(inputs(height), |cap| cap.min(5));
        assert_eq!(total(&layout), layout.viewport_height);
        (
            layout.agents_height,
            layout.status_height,
            layout.mode_line_height,
        )
    };

    // Stream 1 + gap 1 + Composer 3 + Status Bar 1 + Mode Line 1 fill 7 rows; the rows take
    // only what is left above the stream's minimum, and need a row more for their blank row.
    // The cap is the spare rows, not a share of the terminal.
    assert_eq!(rows(7), (0, 1, 1));
    assert_eq!(rows(8), (0, 1, 1));
    assert_eq!(rows(9), (2, 1, 1));
    assert_eq!(rows(12), (5, 1, 1));
    assert_eq!(rows(14), (6, 1, 1));
}

#[test]
fn a_long_draft_hides_the_checklist_before_the_composer_shrinks() {
    let layout = measure(
        LayoutInputs {
            composer_lines: 30,
            todo_rows: 6,
            ..inputs(14)
        },
        |_| 0,
    );

    assert_eq!(layout.todo_height, 0);
    assert!(layout.composer_height > MIN_COMPOSER_HEIGHT);
    assert_eq!(total(&layout), 14);
}

#[test]
fn the_checklist_takes_the_rows_the_composer_leaves() {
    let layout = measure(
        LayoutInputs {
            todo_rows: 4,
            stream_lines: 50,
            ..inputs(14)
        },
        |_| 0,
    );

    assert_eq!(layout.todo_height, 4);
    assert_eq!(total(&layout), 14);
}

#[test]
fn a_modal_hides_the_composer_and_pays_for_its_title_row() {
    let layout = measure(
        LayoutInputs {
            picker: Some(PickerFooter {
                modal: true,
                body_rows: 3,
            }),
            ..inputs(24)
        },
        |_| 0,
    );

    assert_eq!(layout.composer_height, 0);
    assert_eq!(layout.status_height, 4);
}

#[test]
fn the_mode_line_gives_way_before_the_status_bar() {
    let heights = |height| {
        let layout = measure(inputs(height), |_| 0);
        (layout.status_height, layout.mode_line_height)
    };

    assert_eq!(heights(5), (0, 0));
    assert_eq!(heights(6), (1, 0));
    assert_eq!(heights(7), (1, 1));
}

#[test]
fn areas_stack_the_bands_in_order() {
    let layout = measure(
        LayoutInputs {
            activity_rows: ACTIVITY_HEIGHT,
            ..inputs(10)
        },
        |_| 0,
    );
    let areas = layout.areas(Rect::new(0, 0, 80, layout.viewport_height));

    assert_eq!(areas.activity.y, areas.stream.bottom());
    assert_eq!(areas.composer.y, areas.activity.bottom());
    assert_eq!(areas.status.y, areas.composer.bottom());
    assert_eq!(areas.mode_line.bottom(), layout.viewport_height);
}

#[test]
fn one_blank_row_stands_the_activity_row_off_the_stream() {
    let rows_between = |todo_rows| {
        let layout = measure(
            LayoutInputs {
                activity_rows: ACTIVITY_HEIGHT,
                stream_lines: 3,
                todo_rows,
                ..inputs(20)
            },
            |_| 0,
        );
        let areas = layout.areas(Rect::new(0, 0, 80, layout.viewport_height));
        // The Activity Row draws its text on its bottom row.
        (areas.activity.bottom() - 1) - areas.stream.bottom() - todo_rows
    };

    assert_eq!(rows_between(0), 1, "no Checklist");
    assert_eq!(
        rows_between(2),
        2,
        "a blank row on each side of the Checklist"
    );
}

#[test]
fn a_long_message_takes_only_the_rows_the_other_bands_leave() {
    let wanted = ACTIVITY_HEIGHT + 4;
    for display_mode in [DisplayMode::Scrollback, DisplayMode::Fullscreen] {
        let with = |height, activity_rows, prompt_rows| {
            measure(
                LayoutInputs {
                    display_mode,
                    composer_lines: 3,
                    mcp_rows: 2,
                    activity_rows,
                    prompt_rows,
                    ..inputs(height)
                },
                |cap| cap.min(2),
            )
        };
        assert_eq!(with(30, wanted, None).activity_height, wanted);
        for prompt in [None, Some(12)] {
            for height in 8..=30 {
                let long = with(height, wanted, prompt);
                let short = with(height, ACTIVITY_HEIGHT, prompt);
                assert!(long.activity_height >= short.activity_height, "{height}");
                assert_eq!(long.composer_height, short.composer_height, "{height}");
                assert_eq!(long.prompt_height, short.prompt_height, "{height}");
                assert_eq!(long.agents_height, short.agents_height, "{height}");
                assert_eq!(long.status_height, short.status_height, "{height}");
                assert_eq!(long.mode_line_height, short.mode_line_height, "{height}");
                assert!(total(&long) <= height, "{height}: {long:?}");
            }
        }
    }
}

#[test]
fn a_long_message_under_a_subagent_takes_only_the_rows_the_footer_leaves() {
    let wanted = ACTIVITY_HEIGHT + 4;
    let with = |height, rows| subagent_footer(height, rows, Some(3), None, 0, |cap| cap.min(2));
    assert_eq!(with(30, wanted).activity, wanted);
    for height in 4..=30 {
        let long = with(height, wanted);
        let short = with(height, ACTIVITY_HEIGHT);
        assert!(long.activity >= short.activity, "{height}");
        assert_eq!(
            SubagentFooter {
                activity: short.activity,
                ..long
            },
            short,
            "{height}"
        );
        let areas = subagent_areas(Rect::new(0, 0, 40, height), long);
        assert!(areas.transcript.height >= MIN_STREAM_HEIGHT, "{height}");
    }
}

/// The layout of a `height`-row terminal with a draft of `composer_lines`, no stream, no
/// checklist and no prompt.
fn measured(
    height: u16,
    composer_lines: u16,
    activity_visible: bool,
    picker: Option<PickerFooter>,
) -> Layout {
    measure(
        LayoutInputs {
            composer_lines,
            activity_rows: if activity_visible { ACTIVITY_HEIGHT } else { 0 },
            picker,
            ..inputs(height)
        },
        |_| 0,
    )
}

/// A non-modal picker with `items` rows, like the Command Picker.
fn picker_of(items: usize) -> PickerFooter {
    PickerFooter {
        modal: false,
        body_rows: u16::try_from(items.max(1)).unwrap(),
    }
}

#[test]
fn the_composer_follows_its_draft_up_to_the_room_the_terminal_leaves() {
    assert_eq!(measured(24, 1, false, None).composer_height, 3);
    assert_eq!(measured(24, 2, false, None).composer_height, 4);
    assert_eq!(measured(24, 30, false, None).composer_height, 20);
    assert_eq!(measured(4, 30, false, None).composer_height, 3);
}

#[test]
fn a_long_draft_in_a_small_terminal_fills_the_whole_terminal_height() {
    let metrics = measured(10, 30, false, None);

    assert_eq!(metrics.viewport_height, 10);
    assert_eq!(metrics.stream_height, 1);
    assert_eq!(metrics.stream_composer_gap_height, 1);
    assert_eq!(metrics.activity_height, 0);
    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(metrics.composer_height, 6);
    assert_eq!(total(&metrics), 10);
}

#[test]
fn the_areas_run_stream_composer_status_mode_line() {
    let metrics = measured(10, 2, false, None);
    let areas = metrics.areas(Rect::new(0, 0, 80, metrics.viewport_height));

    assert_eq!(areas.stream.y, 0);
    assert_eq!(areas.activity.height, 0);
    assert_eq!(areas.composer.y, areas.stream.bottom() + 1);
    assert_eq!(areas.status.y, areas.composer.bottom());
    assert_eq!(areas.mode_line.y, areas.status.bottom());
    assert_eq!(areas.mode_line.height, 1);
    assert_eq!(areas.mode_line.bottom(), metrics.viewport_height);
}

#[test]
fn the_activity_row_sits_between_the_stream_and_the_composer() {
    let metrics = measured(10, 2, true, None);
    let areas = metrics.areas(Rect::new(0, 0, 80, metrics.viewport_height));

    assert_eq!(areas.stream.y, 0);
    assert_eq!(areas.activity.height, 2);
    assert_eq!(areas.activity.y, areas.stream.bottom());
    assert_eq!(areas.composer.y, areas.activity.bottom());
    assert_eq!(areas.status.y, areas.composer.bottom());
}

#[test]
fn a_five_row_terminal_keeps_the_streams_row_under_a_running_turn() {
    let metrics = measured(5, 1, true, None);
    let areas = metrics.areas(Rect::new(0, 0, 80, metrics.viewport_height));

    assert_eq!(areas.stream, Rect::new(0, 0, 80, 1));
    assert_eq!(areas.activity, Rect::new(0, 1, 80, 1));
    assert_eq!(areas.composer, Rect::new(0, 2, 80, 3));
}

#[test]
fn a_long_draft_still_leaves_the_mode_line_its_row() {
    let metrics = measured(10, 30, false, None);

    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(total(&metrics), 10);
}

#[test]
fn a_picker_is_capped_by_its_rows_and_clamped_by_the_terminal_space() {
    assert_eq!(
        measured(24, 1, false, Some(picker_of(20))).status_height,
        10
    );
    assert_eq!(measured(5, 1, false, Some(picker_of(20))).status_height, 1);
    // 8 rows: stream 1 + gap 1 + Composer 3 + Mode Line 1 leaves 2 for the picker.
    assert_eq!(measured(8, 1, false, Some(picker_of(20))).status_height, 2);
    // 6 rows: too short for the Mode Line, which gives way; stream + gap + Composer leave 1.
    assert_eq!(measured(6, 1, false, Some(picker_of(20))).status_height, 1);
}

fn footer_heights(height: u16, activity: bool) -> (u16, u16) {
    let metrics = measured(height, 30, activity, None);
    (metrics.status_height, metrics.mode_line_height)
}

#[test]
fn short_terminals_give_up_the_mode_line_then_the_status_bar() {
    // Fixed rows: stream 1 + gap 1 + Composer 3 = 5. The Activity Row's blank top row
    // replaces the gap, so it adds one row.
    let activity_rows = ACTIVITY_HEIGHT - 1;
    assert_eq!(footer_heights(5, false), (0, 0));
    assert_eq!(footer_heights(6, false), (1, 0));
    assert_eq!(footer_heights(7, false), (1, 1));
    assert_eq!(footer_heights(5 + activity_rows, true), (0, 0));
    assert_eq!(footer_heights(6 + activity_rows, true), (1, 0));
    assert_eq!(footer_heights(7 + activity_rows, true), (1, 1));
}

#[test]
fn short_terminals_keep_a_composer_text_row() {
    for activity in [false, true] {
        let fixed = 5 + if activity { ACTIVITY_HEIGHT } else { 0 };
        for height in fixed..=10 {
            let metrics = measured(height, 30, activity, None);
            let areas = metrics.areas(Rect::new(0, 0, 80, metrics.viewport_height));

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
    // 7 rows: stream 1 + Activity 2 (its blank row is the gap) + Composer 3 leave one row
    // for the picker.
    let metrics = measured(7, 1, true, Some(picker_of(3)));

    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 0);
    assert!(metrics.composer_height >= MIN_COMPOSER_HEIGHT);
    assert_eq!(total(&metrics), 7);
}

#[test]
fn a_tall_enough_terminal_shows_the_whole_picker() {
    // 10 rows: 1 + 1 + 3 + Mode Line 1 leave 4 rows, so a 5-item picker is capped at 4 and
    // the rows still add up to the terminal height.
    let metrics = measured(10, 1, false, Some(picker_of(5)));

    assert_eq!(metrics.status_height, 4);
    assert_eq!(total(&metrics), 10);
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
                assert!(
                    total(&m) <= height,
                    "height {height}, activity {activity}, items {items}: rows {}",
                    total(&m)
                );
                assert!(m.composer_height >= MIN_COMPOSER_HEIGHT);
            }
        }
    }
}

fn footer(status: u16, agents: u16, mode_line: u16) -> SubagentFooter {
    SubagentFooter {
        activity: 0,
        prompt: 0,
        composer: 0,
        status,
        agents,
        mode_line,
    }
}

#[test]
fn the_inspector_footer_sits_below_the_prompt_and_the_transcript() {
    let footer = SubagentFooter {
        prompt: 4,
        ..footer(1, 3, 1)
    };
    let areas = subagent_areas(Rect::new(0, 0, 40, 30), footer);

    assert_eq!(areas.transcript, Rect::new(0, 0, 40, 21));
    assert_eq!(areas.prompt, Rect::new(0, 21, 40, 4));
    assert_eq!(areas.status, Rect::new(0, 25, 40, 1));
    assert_eq!(areas.mode_line, Rect::new(0, 26, 40, 1));
    // The rows sit under the band's blank row.
    assert_eq!(areas.agents, Rect::new(0, 28, 40, 2));
}

#[test]
fn the_inspector_prompt_takes_all_but_the_transcripts_row_before_the_agent_rows() {
    // 8 rows less the Status Bar and Mode Line leaves 6: the prompt takes 5 and the rows none.
    let footer = subagent_footer(8, 0, None, None, 40, |cap| cap);
    let areas = subagent_areas(Rect::new(0, 0, 40, 8), footer);

    assert_eq!(footer.prompt, 5);
    assert_eq!(footer.agents, 0);
    assert_eq!(areas.prompt.height, 5);
    assert_eq!(areas.transcript.height, MIN_STREAM_HEIGHT);
}

#[test]
fn the_inspector_sizes_the_prompt_before_the_agent_rows() {
    let footer = subagent_footer(24, 0, None, None, 14, |cap| cap.min(3));
    let areas = subagent_areas(Rect::new(0, 0, 40, 24), footer);

    assert_eq!(areas.prompt.height, 14);
    assert_eq!(areas.agents.height, 3);
    assert_eq!(areas.status.height, STATUS_HEIGHT);
    assert_eq!(areas.mode_line.height, MODE_LINE_HEIGHT);
    assert_eq!(areas.transcript.height, 4);
}

#[test]
fn a_tall_inspector_prompt_and_the_agent_rows_keep_the_footer() {
    let footer = subagent_footer(24, 0, None, None, 14, |cap| cap.min(6));
    let areas = subagent_areas(Rect::new(0, 0, 40, 24), footer);

    assert_eq!(areas.prompt.height, 14);
    assert_eq!(areas.agents.height, 6);
    assert_eq!(areas.status.height, STATUS_HEIGHT);
    assert_eq!(areas.mode_line.height, MODE_LINE_HEIGHT);
    assert_eq!(areas.transcript.height, MIN_STREAM_HEIGHT);
}

#[test]
fn the_inspector_transcript_keeps_a_row_with_the_tightest_footer() {
    for height in 3..=12 {
        let footer = subagent_footer(height, 0, None, None, 40, |cap| cap);
        let areas = subagent_areas(Rect::new(0, 0, 40, height), footer);

        assert!(areas.transcript.height >= MIN_STREAM_HEIGHT, "{height}");
        assert_eq!(
            areas.transcript.height
                + areas.prompt.height
                + footer.status
                + footer.agents
                + footer.mode_line,
            height
        );
    }
}

#[test]
fn the_inspector_footer_gives_way_in_a_short_terminal_and_caps_the_rows() {
    // The band gets the constant cap: a blank row and AGENT_ROWS_MAX rows.
    let mut offered = None;
    let tall = subagent_footer(12, 0, None, None, 0, |cap| {
        offered = Some(cap);
        cap
    });
    assert_eq!(offered, Some(AGENT_ROWS_MAX));
    assert_eq!(tall, footer(1, AGENT_ROWS_MAX + 1, 1));

    // Two rows keep the stream's row and the Status Bar; the Mode Line gives way first.
    assert_eq!(
        subagent_footer(2, 0, None, None, 0, |cap| cap),
        footer(1, 0, 0)
    );
    assert_eq!(
        subagent_footer(1, 0, None, None, 0, |cap| cap),
        footer(0, 0, 0)
    );
}

#[test]
fn the_inspector_working_line_sits_between_the_transcript_and_the_footer() {
    let footer = subagent_footer(30, ACTIVITY_HEIGHT, None, None, 0, |cap| cap.min(2));
    assert_eq!(footer.activity, ACTIVITY_HEIGHT);

    let areas = subagent_areas(Rect::new(0, 0, 40, 30), footer);

    assert_eq!(areas.activity.height, ACTIVITY_HEIGHT);
    assert_eq!(areas.activity.bottom(), areas.status.y);
    assert_eq!(areas.transcript.bottom(), areas.activity.y);
}

#[test]
fn the_inspector_working_line_gives_way_before_the_transcript_loses_its_row() {
    for height in 1..=12 {
        let footer = subagent_footer(height, ACTIVITY_HEIGHT, None, None, 40, |cap| cap);
        let areas = subagent_areas(Rect::new(0, 0, 40, height), footer);

        assert!(
            areas.transcript.height >= MIN_STREAM_HEIGHT.min(height),
            "{height}"
        );
        assert_eq!(
            areas.transcript.height
                + areas.prompt.height
                + footer.activity
                + footer.status
                + footer.agents
                + footer.mode_line,
            height
        );
    }
}

#[test]
fn the_inspector_composer_sits_under_the_working_line_and_above_the_footer() {
    let footer = subagent_footer(30, ACTIVITY_HEIGHT, Some(2), None, 0, |cap| cap.min(2));
    assert_eq!(footer.composer, 2 + COMPOSER_BORDER_HEIGHT);

    let areas = subagent_areas(Rect::new(0, 0, 40, 30), footer);

    assert_eq!(areas.composer.height, 4);
    assert_eq!(areas.activity.bottom(), areas.composer.y);
    assert_eq!(areas.composer.bottom(), areas.status.y);
    assert_eq!(areas.mode_line.bottom(), areas.agents.y - 1);
    assert_eq!(
        areas.transcript.height
            + footer.activity
            + footer.composer
            + footer.status
            + footer.mode_line
            + footer.agents,
        30
    );
}

#[test]
fn the_inspector_composer_gives_the_transcript_its_row_and_keeps_its_own_text_row() {
    for height in 4..=14 {
        for lines in [1, 6, 40] {
            let footer = subagent_footer(height, ACTIVITY_HEIGHT, Some(lines), None, 0, |cap| cap);
            let areas = subagent_areas(Rect::new(0, 0, 40, height), footer);

            assert!(areas.transcript.height >= MIN_STREAM_HEIGHT, "{height}");
            assert!(footer.composer >= MIN_COMPOSER_HEIGHT, "{height}");
            assert_eq!(
                areas.transcript.height
                    + footer.activity
                    + footer.composer
                    + footer.status
                    + footer.agents
                    + footer.mode_line,
                height.max(MIN_STREAM_HEIGHT + MIN_COMPOSER_HEIGHT),
                "height {height}, {lines} lines"
            );
        }
    }
}

#[test]
fn the_inspector_composer_makes_the_footer_give_way_before_its_text_row() {
    // 5 rows: the transcript's row and the Composer's three leave the Status Bar one.
    let footer = subagent_footer(5, 0, Some(1), None, 0, |cap| cap);
    assert_eq!((footer.status, footer.mode_line), (1, 0));
    let footer = subagent_footer(4, 0, Some(1), None, 0, |cap| cap);
    assert_eq!((footer.status, footer.mode_line), (0, 0));
}

#[test]
fn an_inspector_picker_takes_the_status_bars_rows_and_a_modal_pays_for_its_title() {
    let picker = PickerFooter {
        modal: false,
        body_rows: 3,
    };
    let footer = subagent_footer(24, 0, Some(1), Some(picker), 0, |cap| cap.min(2));
    assert_eq!((footer.composer, footer.status), (3, 3));

    let modal = PickerFooter {
        modal: true,
        ..picker
    };
    let footer = subagent_footer(24, 0, None, Some(modal), 0, |cap| cap.min(2));
    assert_eq!(
        (footer.composer, footer.status),
        (0, 4),
        "a Modal hides the Composer"
    );
}

#[test]
fn the_mcp_rows_sit_above_the_composer_and_never_push_out_the_composer_or_the_stream() {
    let wanted = |height, mcp_rows| {
        measure(
            LayoutInputs {
                mcp_rows,
                ..inputs(height)
            },
            |_| 0,
        )
    };
    let roomy = wanted(24, 5);
    assert_eq!(roomy.mcp_height, 5);
    assert_eq!(roomy.composer_height, 3);
    assert!(total(&roomy) <= 24);
    let areas = roomy.areas(Rect::new(0, 0, 80, roomy.viewport_height));
    assert_eq!(areas.mcp.height, 5);
    assert_eq!(areas.mcp.bottom(), areas.composer.y);

    for height in 1..=12 {
        let layout = wanted(height, 5);
        let without = wanted(height, 0);
        assert_eq!(layout.composer_height, without.composer_height, "{height}");
        assert_eq!(layout.status_height, without.status_height, "{height}");
        assert_eq!(
            layout.mode_line_height, without.mode_line_height,
            "{height}"
        );
        assert!(layout.stream_height >= without.stream_height.min(MIN_STREAM_HEIGHT));
        assert!(layout.viewport_height <= height, "{height}");
        // A terminal too short for the Composer overflows with or without the MCP rows.
        assert_eq!(
            total(&layout),
            total(&without) + layout.mcp_height,
            "{height}"
        );
    }
    assert_eq!(wanted(6, 5).mcp_height, 0, "a short terminal shows none");
}

#[test]
fn a_prompt_and_the_agent_rows_take_their_rows_before_the_mcp_rows() {
    let layout = measure(
        LayoutInputs {
            prompt_rows: Some(40),
            mcp_rows: 5,
            ..inputs(20)
        },
        |_| 0,
    );
    assert_eq!(layout.prompt_height, 16);
    assert_eq!(layout.mcp_height, 0);

    let layout = measure(
        LayoutInputs {
            mcp_rows: 5,
            ..inputs(20)
        },
        |cap| cap.min(3),
    );
    // Three rows and the blank row above them.
    assert_eq!(layout.agents_height, 4);
    assert_eq!(layout.mcp_height, 5);
    assert!(total(&layout) <= 20);
}

#[test]
fn fullscreen_fills_the_screen_and_always_keeps_the_follow_controls_row() {
    let fullscreen = |height, activity_visible| LayoutInputs {
        display_mode: DisplayMode::Fullscreen,
        activity_rows: if activity_visible { ACTIVITY_HEIGHT } else { 0 },
        ..inputs(height)
    };
    let area = |layout: &Layout| layout.areas(Rect::new(0, 0, 80, layout.viewport_height));

    let roomy = measure(fullscreen(30, true), |_| 0);
    assert_eq!(roomy.viewport_height, 30);
    // 30 rows less the Composer, the Activity Row, the Status Bar and the Mode Line.
    assert_eq!(roomy.transcript_height, 23);
    assert_eq!(total(&roomy), 30);
    assert_eq!(area(&roomy).transcript.bottom(), area(&roomy).activity.y);
    assert!(area(&roomy).stream.is_empty());

    // The Composer keeps its rows first, then the follow control, then the Transcript.
    for height in 0..6 {
        let layout = measure(fullscreen(height, true), |_| 0);
        assert_eq!(layout.composer_height, height.min(MIN_COMPOSER_HEIGHT));
        assert_eq!(
            layout.transcript_height,
            height.saturating_sub(MIN_COMPOSER_HEIGHT).min(1)
        );
        assert!(total(&layout) <= height, "{layout:?}");
    }

    // A prompt's band leaves the follow control its row, before the Transcript has any.
    let prompting = measure(
        LayoutInputs {
            prompt_rows: Some(40),
            ..fullscreen(12, true)
        },
        |_| 0,
    );
    assert_eq!(prompting.prompt_height, 7);
    assert_eq!(prompting.transcript_height, 1);
    assert_eq!(total(&prompting), 12);

    // An open picker keeps its row, and the Activity Row gives way.
    let picking = measure(
        LayoutInputs {
            picker: Some(picker_of(3)),
            ..fullscreen(6, true)
        },
        |_| 0,
    );
    assert_eq!(picking.status_height, 1);
}
