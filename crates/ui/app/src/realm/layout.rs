//! The root layout: how many rows each band of the frame gets, and where they sit.
//!
//! Pure arithmetic over plain values. The App view asks the mounted Views for their heights
//! ([`Measure`]), reads them into [`LayoutInputs`] and calls [`measure`] once per frame;
//! everything about who gives way to whom lives here.

use ratatui::layout::{Constraint, Direction, Rect};

use miso_ui_views::ACTIVITY_HEIGHT;

/// Rows the Transcript keeps at least: its Follow Control row.
pub(super) const MIN_TRANSCRIPT_HEIGHT: u16 = 1;
/// Most rows a prompt may take above the composer.
pub(super) const PROMPT_MAX_HEIGHT: u16 = 28;
/// Fewest rows a prompt needs to be usable above the composer: borders, a banner, the footer, a
/// few options and a few rows of the call. Below this it takes the whole frame.
pub(super) const PROMPT_MIN_ROWS: u16 = 12;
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
    pub composer_lines: u16,
    /// Rows the Activity Row wants with its blank one, 0 while hidden. Those past [`ACTIVITY_HEIGHT`]
    /// come from what the prompt and the Agent Rows leave, before the MCP status.
    pub activity_rows: u16,
    pub picker: Option<PickerFooter>,
    /// Rows the Checklist wants.
    pub todo_rows: u16,
    /// Rows the MCP status wants; they give way to a prompt and the Agent Rows, and always leave
    /// the Transcript its minimum row.
    pub mcp_rows: u16,
    /// Rows the prompt on screen wants; a prompt on screen hides the Composer. `None` with none.
    pub prompt_rows: Option<u16>,
}

/// Heights of each band of the frame, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    pub viewport_height: u16,
    /// Main's Transcript and its Follow Control.
    pub transcript_height: u16,
    pub activity_height: u16,
    pub todo_height: u16,
    pub mcp_height: u16,
    pub prompt_height: u16,
    pub composer_height: u16,
    pub status_height: u16,
    pub agents_height: u16,
    pub mode_line_height: u16,
}

/// Where each band sits in a frame area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Areas {
    /// Main's Transcript and its Follow Control.
    pub transcript: Rect,
    pub activity: Rect,
    pub todos: Rect,
    pub mcp: Rect,
    pub prompt: Rect,
    pub composer: Rect,
    pub status: Rect,
    pub agents: Rect,
    pub mode_line: Rect,
}

/// Measures the frame in two passes. The first sizes everything but the prompt and the Agent
/// Rows; the prompt then takes what it needs above the composer, up to a cap, and always leaves
/// the Transcript its minimum. `rows_for` is given the rows the Agent Rows may take (at most
/// [`AGENT_ROWS_MAX`], and never the Transcript's minimum row) and returns the rows they want.
/// Rows come last, so they shrink to nothing before the Status Bar or the Mode Line, which the
/// first pass has already kept. The MCP status comes after the Agent Rows and shrinks first of
/// all. The second pass sizes the rest in what remains, and [`Layout::fill`] gives the Transcript
/// what the frame leaves.
pub(super) fn measure(inputs: LayoutInputs, rows_for: impl FnOnce(u16) -> u16) -> Layout {
    let base = pass(&inputs, inputs.terminal_height);
    let available = inputs.terminal_height.saturating_sub(
        base.composer_height
            + base.status_height
            + base.mode_line_height
            + gap_rows(&base)
            + base.activity_height
            + base.todo_height,
    );
    let prompt_height = prompt_band(inputs.prompt_rows.unwrap_or(0), available);
    let agents_height = agents_band(
        agents_cap(available.saturating_sub(prompt_height)),
        rows_for,
    );
    let spare = available
        .saturating_sub(prompt_height + agents_height)
        .saturating_sub(MIN_TRANSCRIPT_HEIGHT);
    let activity_extra = activity_extra(inputs.activity_rows, spare);
    let mcp_height = inputs.mcp_rows.min(spare - activity_extra);
    let mut layout = pass(
        &inputs,
        inputs
            .terminal_height
            .saturating_sub(agents_height + prompt_height + mcp_height + activity_extra),
    );
    layout.activity_height += activity_extra;
    layout.agents_height = agents_height;
    layout.prompt_height = prompt_height;
    layout.mcp_height = mcp_height;
    layout.fill(inputs.terminal_height);
    layout
}

impl Layout {
    /// Takes all `height` rows. The Composer and a prompt keep theirs first, then the Follow
    /// Control its row; the other bands keep what is left in turn, and the Transcript has the
    /// rest of the frame.
    fn fill(&mut self, height: u16) {
        self.transcript_height = MIN_TRANSCRIPT_HEIGHT;
        let mut spare = height;
        for band in [
            &mut self.composer_height,
            &mut self.prompt_height,
            &mut self.transcript_height,
            &mut self.status_height,
            &mut self.activity_height,
            &mut self.mode_line_height,
            &mut self.todo_height,
            &mut self.mcp_height,
            &mut self.agents_height,
        ] {
            *band = (*band).min(spare);
            spare -= *band;
        }
        self.transcript_height += spare;
        self.viewport_height = height;
    }

    /// Splits `area` into the bands, in order.
    pub(super) fn areas(&self, area: Rect) -> Areas {
        let chunks = ratatui::layout::Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(self.transcript_height),
                Constraint::Length(self.todo_height),
                Constraint::Length(self.activity_height),
                Constraint::Length(self.mcp_height),
                Constraint::Length(self.prompt_height),
                Constraint::Length(self.composer_height),
                Constraint::Length(self.status_height),
                Constraint::Length(self.mode_line_height),
                Constraint::Length(self.agents_height),
            ])
            .split(area);

        Areas {
            transcript: chunks[0],
            todos: chunks[1],
            activity: chunks[2],
            mcp: chunks[3],
            prompt: chunks[4],
            composer: chunks[5],
            status: chunks[6],
            mode_line: chunks[7],
            agents: below_gap(chunks[8]),
        }
    }
}

/// The footer under a Viewed Subagent's Transcript: heights of the working line, the prompt, the Composer,
/// the Status Bar, the Mode Line and the Agent Rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SubagentFooter {
    pub activity: u16,
    pub prompt: u16,
    pub composer: u16,
    pub status: u16,
    pub agents: u16,
    pub mode_line: u16,
}

/// Where each band sits in a Viewed Subagent's view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SubagentAreas {
    pub transcript: Rect,
    pub activity: Rect,
    pub prompt: Rect,
    pub composer: Rect,
    pub status: Rect,
    pub agents: Rect,
    pub mode_line: Rect,
}

/// Sizes the footer under a Subagent's Transcript with the root's rules: the working line, when it has
/// something to say, keeps its rows only while the transcript and the Composer keep theirs; the
/// Status Bar and Mode Line give way in a short terminal, before the Composer's text row; the
/// prompt takes the rows it wants, up to a cap, before the Agent Rows; and the Agent Rows get
/// `rows_for` at most [`AGENT_ROWS_MAX`], never the transcript's minimum row. The Composer
/// wants `composer_lines` of text, or is `None` while a prompt or a Modal hides it. An open
/// `picker` takes the Status Bar's place.
pub(super) fn subagent_footer(
    terminal_height: u16,
    activity_rows: u16,
    composer_lines: Option<u16>,
    picker: Option<PickerFooter>,
    prompt_rows: u16,
    rows_for: impl FnOnce(u16) -> u16,
) -> SubagentFooter {
    let composer_reserve = composer_lines.map_or(0, |_| MIN_COMPOSER_HEIGHT);
    let activity = if activity_rows > 0
        && terminal_height >= MIN_TRANSCRIPT_HEIGHT + ACTIVITY_HEIGHT + composer_reserve
    {
        ACTIVITY_HEIGHT
    } else {
        0
    };
    let above = MIN_TRANSCRIPT_HEIGHT + activity;
    let (status, mode_line) = footer_rows_in(terminal_height, above + composer_reserve, picker);
    let composer = composer_lines.map_or(0, |lines| {
        composer_height(lines, terminal_height, above, status, mode_line)
    });
    let available = terminal_height.saturating_sub(activity + composer + status + mode_line);
    let prompt = prompt_band(prompt_rows, available);
    let agents = agents_band(agents_cap(available.saturating_sub(prompt)), rows_for);
    let spare = available.saturating_sub(prompt + agents + MIN_TRANSCRIPT_HEIGHT);
    let activity = if activity > 0 {
        activity + activity_extra(activity_rows, spare)
    } else {
        0
    };
    SubagentFooter {
        activity,
        prompt,
        composer,
        status,
        agents,
        mode_line,
    }
}

/// Splits `area` for a Subagent's view: the Transcript keeps what the footer leaves, and the working
/// line sits between it and the prompt or the Composer.
pub(super) fn subagent_areas(area: Rect, footer: SubagentFooter) -> SubagentAreas {
    let transcript = area.height.saturating_sub(
        footer.activity
            + footer.prompt
            + footer.composer
            + footer.status
            + footer.agents
            + footer.mode_line,
    );
    let chunks = ratatui::layout::Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(transcript),
            Constraint::Length(footer.activity),
            Constraint::Length(footer.prompt),
            Constraint::Length(footer.composer),
            Constraint::Length(footer.status),
            Constraint::Length(footer.mode_line),
            Constraint::Length(footer.agents),
        ])
        .split(area);
    SubagentAreas {
        transcript: chunks[0],
        activity: chunks[1],
        prompt: chunks[2],
        composer: chunks[3],
        status: chunks[4],
        mode_line: chunks[5],
        agents: below_gap(chunks[6]),
    }
}

/// The rows a pass's bands keep besides the Transcript's own: the Follow Control's row, unless a
/// visible Activity Row's blank top row already stands it off the Composer with no Checklist
/// between them.
fn gap_rows(layout: &Layout) -> u16 {
    if layout.activity_height > 0 && layout.todo_height == 0 {
        0
    } else {
        MIN_TRANSCRIPT_HEIGHT
    }
}

/// The rows past [`ACTIVITY_HEIGHT`] that a long message in the Activity Row gets of the `spare`.
fn activity_extra(wanted: u16, spare: u16) -> u16 {
    wanted.saturating_sub(ACTIVITY_HEIGHT).min(spare)
}

/// The prompt band: the rows it wants, up to its cap, leaving the Transcript its minimum row of
/// the `available` rows. It is sized before the Agent Rows.
fn prompt_band(wanted: u16, available: u16) -> u16 {
    wanted
        .min(PROMPT_MAX_HEIGHT)
        .min(available.saturating_sub(MIN_TRANSCRIPT_HEIGHT))
}

/// Most rows of the Agent List: `main` and five Subagents. More scroll within them.
pub(super) const AGENT_ROWS_MAX: u16 = 6;

/// Most rows the Agent Rows' band may take: [`AGENT_ROWS_MAX`] and the blank row above them, and
/// never the Transcript's minimum row of the `spare` rows left once everything else is sized.
fn agents_cap(spare: u16) -> u16 {
    (AGENT_ROWS_MAX + 1).min(spare.saturating_sub(MIN_TRANSCRIPT_HEIGHT))
}

/// The Agent Rows band within `cap`: a blank row above the rows, or nothing when there are none.
fn agents_band(cap: u16, rows_for: impl FnOnce(u16) -> u16) -> u16 {
    match rows_for(cap.saturating_sub(1)) {
        0 => 0,
        rows => rows + 1,
    }
}

/// The Agent Rows inside their band, under its blank row.
fn below_gap(band: Rect) -> Rect {
    let gap = band.height.min(1);
    Rect {
        y: band.y + gap,
        height: band.height - gap,
        ..band
    }
}

/// Rows that must stay free for the Transcript, its Follow Control and the Activity Row; the
/// Composer's own minimum is reserved on top unless the Composer is hidden.
fn rows_above_composer(activity_visible: bool) -> u16 {
    // A visible Activity Row's blank top row stands in for the Follow Control's.
    MIN_TRANSCRIPT_HEIGHT
        + if activity_visible {
            ACTIVITY_HEIGHT
        } else {
            MIN_TRANSCRIPT_HEIGHT
        }
}

/// Heights of the Status Bar and Mode Line rows. In a short terminal they give way so the
/// Composer keeps its text row: the Mode Line first, then the Status Bar. An open picker takes
/// the Status Bar's place and always keeps at least one row. A Modal also pays for its title
/// row. With the Composer hidden, by a Modal or a prompt, they keep none of its minimum height.
fn footer_rows(
    terminal_height: u16,
    activity_visible: bool,
    composer_hidden: bool,
    picker: Option<PickerFooter>,
) -> (u16, u16) {
    let composer_reserve = if composer_hidden {
        0
    } else {
        MIN_COMPOSER_HEIGHT
    };
    footer_rows_in(
        terminal_height,
        rows_above_composer(activity_visible) + composer_reserve,
        picker,
    )
}

/// [`footer_rows`] when `fixed` rows above the footer must stay free.
fn footer_rows_in(terminal_height: u16, fixed: u16, picker: Option<PickerFooter>) -> (u16, u16) {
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

/// The Composer's rows for `line_count` lines of text, given the `above` rows that must stay free
/// over it and the `status` and `mode_line` rows under it.
fn composer_height(
    line_count: u16,
    terminal_height: u16,
    above: u16,
    status: u16,
    mode_line: u16,
) -> u16 {
    let preferred_height = line_count
        .saturating_add(COMPOSER_BORDER_HEIGHT)
        .max(MIN_COMPOSER_HEIGHT);
    let reserved_height = above + status + mode_line;
    let max_height = terminal_height
        .saturating_sub(reserved_height)
        .max(MIN_COMPOSER_HEIGHT);

    preferred_height.min(max_height)
}

/// One pass: every band but the prompt and the Agent Rows, in `terminal_height` rows.
fn pass(inputs: &LayoutInputs, terminal_height: u16) -> Layout {
    let composer_hidden =
        inputs.prompt_rows.is_some() || inputs.picker.is_some_and(|picker| picker.modal);
    let activity_height = if inputs.activity_rows > 0 {
        ACTIVITY_HEIGHT
    } else {
        0
    };
    let (status_height, mode_line_height) = footer_rows(
        terminal_height,
        inputs.activity_rows > 0,
        composer_hidden,
        inputs.picker,
    );
    let composer_height = if composer_hidden {
        0
    } else {
        composer_height(
            inputs.composer_lines,
            terminal_height,
            rows_above_composer(inputs.activity_rows > 0),
            status_height,
            mode_line_height,
        )
    };
    let reserved_height = MIN_TRANSCRIPT_HEIGHT
        + activity_height
        + status_height
        + mode_line_height
        + composer_height;
    // The Composer takes priority: long drafts may intentionally hide the checklist entirely.
    let todo_height = inputs
        .todo_rows
        .min(terminal_height.saturating_sub(reserved_height + MIN_TRANSCRIPT_HEIGHT));
    Layout {
        viewport_height: terminal_height,
        transcript_height: 0,
        activity_height,
        todo_height,
        agents_height: 0,
        mcp_height: 0,
        prompt_height: 0,
        composer_height,
        status_height,
        mode_line_height,
    }
}

#[cfg(test)]
mod tests;
