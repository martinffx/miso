//! The root layout: how many rows each band of the frame gets, and where they sit.
//!
//! Pure arithmetic over plain values. The App view asks the mounted components for their heights
//! ([`Measure`]), reads them into [`LayoutInputs`] and calls [`measure`] once per frame;
//! everything about who gives way to whom lives here.

use ratatui::layout::{Constraint, Direction, Rect};

/// A component that knows how many rows it wants. The layout asks it, once a frame, before any
/// component draws; a draw writes nothing but its own clamp.
pub(super) trait Measure {
    /// Rows wanted at `width`, 0 when there is nothing to show. `budget` is the rows the layout
    /// can spare; a component that fills what it is given (the agent blocks) answers within it,
    /// the rest ignore it. The Composer answers in lines of text, without its border.
    fn desired_height(&mut self, width: u16, budget: u16) -> u16;
}

/// Rows the stream keeps at least, however little room there is.
pub(super) const MIN_STREAM_HEIGHT: u16 = 1;
/// Most rows a prompt may take above the composer.
pub(super) const PROMPT_MAX_HEIGHT: u16 = 28;
/// Fewest rows a prompt needs to be usable above the composer: borders, a banner, the footer, a
/// few options and a few rows of the call. Below this it takes the whole frame.
pub(super) const PROMPT_MIN_ROWS: u16 = 12;
pub(super) const STREAM_COMPOSER_GAP_HEIGHT: u16 = 1;
pub(super) const ACTIVITY_HEIGHT: u16 = 1;
pub(super) const STATUS_HEIGHT: u16 = 1;
const MODE_LINE_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
pub(super) const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;
const MAX_PICKER_STATUS_HEIGHT: u16 = 10;

/// An open picker, which takes the Status Bar's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PickerFooter {
    /// A Modal hides the Composer and pays for its title row.
    pub modal: bool,
    /// Rows its body wants, before the cap.
    pub body_rows: u16,
}

/// What the layout needs to know, as plain values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LayoutInputs {
    pub terminal_height: u16,
    pub composer_lines: usize,
    pub stream_lines: usize,
    pub activity_visible: bool,
    pub picker: Option<PickerFooter>,
    /// Rows the Checklist wants.
    pub todo_rows: u16,
    /// Rows the prompt on screen wants; a prompt on screen hides the Composer. `None` with none.
    pub prompt_rows: Option<u16>,
}

/// Heights of each band of the frame, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    pub viewport_height: u16,
    pub stream_height: u16,
    pub stream_composer_gap_height: u16,
    pub activity_height: u16,
    pub todo_height: u16,
    pub agents_height: u16,
    pub prompt_height: u16,
    pub composer_height: u16,
    pub status_height: u16,
    pub mode_line_height: u16,
}

/// Where each band sits in a frame area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Areas {
    pub stream: Rect,
    pub activity: Rect,
    pub todos: Rect,
    pub agents: Rect,
    pub prompt: Rect,
    pub composer: Rect,
    pub status: Rect,
    pub mode_line: Rect,
}

/// Measures the frame in two passes. The first sizes everything but the prompt and the subagent
/// blocks; the prompt then takes what it needs above the composer, up to a cap, and always
/// leaves the stream its minimum. `agents_for` is given the rows the subagent blocks may take
/// (half of what the prompt leaves) and returns the rows they want: they share what is left, a
/// prompt squeezed to a few rows being unable to show the call it asks about. The second pass
/// sizes the rest in what remains.
pub(super) fn measure(inputs: LayoutInputs, agents_for: impl FnOnce(u16) -> u16) -> Layout {
    let base = pass(&inputs, inputs.terminal_height);
    let available = inputs.terminal_height.saturating_sub(
        base.composer_height
            + base.status_height
            + base.mode_line_height
            + base.stream_composer_gap_height
            + base.activity_height
            + base.todo_height,
    );
    let prompt_height = inputs
        .prompt_rows
        .unwrap_or(0)
        .min(PROMPT_MAX_HEIGHT)
        .min(available.saturating_sub(MIN_STREAM_HEIGHT));
    let agents_height = agents_for(available.saturating_sub(prompt_height) / 2);
    let mut layout = pass(
        &inputs,
        inputs
            .terminal_height
            .saturating_sub(agents_height + prompt_height),
    );
    layout.agents_height = agents_height;
    layout.prompt_height = prompt_height;
    layout.viewport_height = layout
        .viewport_height
        .saturating_add(agents_height)
        .saturating_add(prompt_height)
        .min(inputs.terminal_height);
    layout
}

impl Layout {
    /// Splits `area` into the bands, in order.
    pub(super) fn areas(&self, area: Rect) -> Areas {
        let chunks = ratatui::layout::Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(self.stream_height),
                Constraint::Length(self.stream_composer_gap_height),
                Constraint::Length(self.activity_height),
                Constraint::Length(self.todo_height),
                Constraint::Length(self.agents_height),
                Constraint::Length(self.prompt_height),
                Constraint::Length(self.composer_height),
                Constraint::Length(self.status_height),
                Constraint::Length(self.mode_line_height),
            ])
            .split(area);

        Areas {
            stream: chunks[0],
            activity: chunks[2],
            todos: chunks[3],
            agents: chunks[4],
            prompt: chunks[5],
            composer: chunks[6],
            status: chunks[7],
            mode_line: chunks[8],
        }
    }
}

/// Rows that must stay free for the stream, its gap and the Activity Row; the Composer's own
/// minimum is reserved on top unless the Composer is hidden.
fn rows_above_composer(activity_visible: bool) -> u16 {
    MIN_STREAM_HEIGHT
        + STREAM_COMPOSER_GAP_HEIGHT
        + if activity_visible { ACTIVITY_HEIGHT } else { 0 }
}

/// Heights of the Status Bar and Mode Line rows. In a short terminal they give way so the
/// Composer keeps its text row: the Mode Line first, then the Status Bar. An open picker takes
/// the Status Bar's place and always keeps at least one row. A Modal also pays for its title
/// row and, with the Composer hidden, keeps none of the Composer's minimum height.
fn footer_rows(
    terminal_height: u16,
    activity_visible: bool,
    picker: Option<PickerFooter>,
) -> (u16, u16) {
    let composer_hidden = picker.is_some_and(|picker| picker.modal);
    let composer_reserve = if composer_hidden {
        0
    } else {
        MIN_COMPOSER_HEIGHT
    };
    let fixed = rows_above_composer(activity_visible) + composer_reserve;
    let mode_line = if terminal_height >= fixed + STATUS_HEIGHT + MODE_LINE_HEIGHT {
        MODE_LINE_HEIGHT
    } else {
        0
    };
    let status = match picker {
        None if terminal_height >= fixed + STATUS_HEIGHT => STATUS_HEIGHT,
        None => 0,
        Some(picker) => {
            let desired_height = picker
                .body_rows
                .saturating_add(u16::from(picker.modal))
                .min(MAX_PICKER_STATUS_HEIGHT);
            let max_height = terminal_height
                .saturating_sub(fixed)
                .saturating_sub(mode_line)
                .max(STATUS_HEIGHT);
            desired_height.min(max_height)
        }
    };
    (status, mode_line)
}

fn composer_height(
    line_count: usize,
    terminal_height: u16,
    activity_visible: bool,
    status: u16,
    mode_line: u16,
) -> u16 {
    let preferred_height = u16::try_from(line_count)
        .unwrap_or(u16::MAX)
        .saturating_add(COMPOSER_BORDER_HEIGHT)
        .max(MIN_COMPOSER_HEIGHT);
    let reserved_height = rows_above_composer(activity_visible) + status + mode_line;
    let max_height = terminal_height
        .saturating_sub(reserved_height)
        .max(MIN_COMPOSER_HEIGHT);

    preferred_height.min(max_height)
}

/// One pass: every band but the prompt and the subagent blocks, in `terminal_height` rows.
fn pass(inputs: &LayoutInputs, terminal_height: u16) -> Layout {
    let composer_hidden =
        inputs.prompt_rows.is_some() || inputs.picker.is_some_and(|picker| picker.modal);
    let activity_height = if inputs.activity_visible {
        ACTIVITY_HEIGHT
    } else {
        0
    };
    let (status_height, mode_line_height) =
        footer_rows(terminal_height, inputs.activity_visible, inputs.picker);
    let composer_height = if composer_hidden {
        0
    } else {
        composer_height(
            inputs.composer_lines,
            terminal_height,
            inputs.activity_visible,
            status_height,
            mode_line_height,
        )
    };
    let reserved_height = STREAM_COMPOSER_GAP_HEIGHT
        + activity_height
        + status_height
        + mode_line_height
        + composer_height;
    // The Composer takes priority: long drafts may intentionally hide the checklist entirely.
    let todo_height = inputs
        .todo_rows
        .min(terminal_height.saturating_sub(reserved_height + MIN_STREAM_HEIGHT));
    let reserved_height = reserved_height + todo_height;
    let desired_stream_height = u16::try_from(inputs.stream_lines)
        .unwrap_or(u16::MAX)
        .max(MIN_STREAM_HEIGHT);
    let viewport_height = reserved_height
        .saturating_add(desired_stream_height)
        .min(terminal_height);
    let stream_height = viewport_height
        .saturating_sub(status_height)
        .saturating_sub(mode_line_height)
        .saturating_sub(STREAM_COMPOSER_GAP_HEIGHT)
        .saturating_sub(activity_height)
        .saturating_sub(todo_height)
        .saturating_sub(composer_height)
        .max(MIN_STREAM_HEIGHT.min(viewport_height));

    Layout {
        viewport_height,
        stream_height,
        stream_composer_gap_height: STREAM_COMPOSER_GAP_HEIGHT,
        activity_height,
        todo_height,
        agents_height: 0,
        prompt_height: 0,
        composer_height,
        status_height,
        mode_line_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(terminal_height: u16) -> LayoutInputs {
        LayoutInputs {
            terminal_height,
            composer_lines: 1,
            stream_lines: 0,
            activity_visible: false,
            picker: None,
            todo_rows: 0,
            prompt_rows: None,
        }
    }

    fn total(layout: &Layout) -> u16 {
        layout.stream_height
            + layout.stream_composer_gap_height
            + layout.activity_height
            + layout.todo_height
            + layout.agents_height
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
    fn the_subagent_blocks_are_offered_half_of_what_the_prompt_leaves() {
        let mut offered = None;
        let layout = measure(
            LayoutInputs {
                prompt_rows: Some(10),
                ..inputs(30)
            },
            |budget| {
                offered = Some(budget);
                budget
            },
        );

        // 30 less gap, Status Bar and Mode Line is 27; the prompt takes 10; half of 17.
        assert_eq!(layout.prompt_height, 10);
        assert_eq!(offered, Some(8));
        assert_eq!(layout.agents_height, 8);
        assert_eq!(layout.viewport_height, layout.stream_height + 3 + 18);
        assert_eq!(total(&layout), layout.viewport_height);
    }

    #[test]
    fn the_prompt_is_placed_before_the_subagent_blocks_in_a_short_terminal() {
        let layout = measure(
            LayoutInputs {
                prompt_rows: Some(30),
                ..inputs(12)
            },
            |budget| budget,
        );

        // The prompt takes all but the stream's row, so the blocks get nothing.
        assert_eq!(layout.agents_height, 0);
        assert!(layout.prompt_height > 0);
        assert!(layout.stream_height >= MIN_STREAM_HEIGHT);
        assert!(total(&layout) <= 12);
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
                activity_visible: true,
                ..inputs(10)
            },
            |_| 0,
        );
        let areas = layout.areas(Rect::new(0, 0, 80, layout.viewport_height));

        assert_eq!(areas.activity.y, areas.stream.bottom() + 1);
        assert_eq!(areas.composer.y, areas.activity.bottom());
        assert_eq!(areas.status.y, areas.composer.bottom());
        assert_eq!(areas.mode_line.bottom(), layout.viewport_height);
    }
}
