//! The review's frame, top to bottom: the plan beside the gutter for change marks, two rules, the
//! question and its choices, the Shift+Tab hint, what is hidden and the footer. In a frame too
//! short for all of it the choices win, and the plan keeps at least one row.

use super::marks::{self, LastSeen};
use super::{Choice, Drawn, PlanReviewView, RowsKey};
use crate::prompt::{wrap_to_width, wrapped_lines};
use miso_core::input_limits::INPUT_LIMIT_ERROR;
use miso_ui_components::review_rows;
use miso_ui_components::text::{self, approval_text, char_escape, moves_what_follows};
use miso_ui_components::theme::{UiTheme, colors};
use miso_ui_store::agent::{ItemState, agent_error};
use miso_ui_store::ui::{active_theme, cursor_style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, layout::Rect};
use unicode_width::UnicodeWidthStr;

/// Cells before a choice's label: `❯ 1. `.
const INDENT: usize = 5;
const SUFFIX: &str = "· with this feedback";
const HINT: &str = "shift+tab to approve with this feedback";
const CANCEL: &str = "esc to cancel";
/// The bar in the gutter beside a row that is new or changed.
const CHANGED: &str = "▎";

/// The path is the model's to choose: every character that draws nothing or moves what follows
/// shows as an escape, as in the plan.
fn shown_path(path: &str) -> String {
    let escaped = |c| {
        if moves_what_follows(c) {
            char_escape(c)
        } else {
            String::from(c)
        }
    };
    // What draws nothing depends on what is beside it, so the path is escaped as one text.
    approval_text(&path.chars().map(escaped).collect::<String>())
}

/// The editor key, the path and how to leave, on one row if they fit, with the path cut to its
/// file name if that makes them fit, else the name on rows of its own.
fn footer(path: &str, editor: &str, width: u16, theme: &UiTheme) -> Vec<Line<'static>> {
    let path = shown_path(path);
    let name = path.rsplit('/').next().unwrap_or(&path);
    let edit = format!("ctrl+g to edit in {editor}");
    for path in [path.as_str(), name] {
        let row = format!("{edit} · {path} · {CANCEL}");
        if text::width(&row) <= usize::from(width) {
            return vec![Line::styled(row, theme.secondary)];
        }
    }
    let mut rows = wrapped_lines(name, width, theme.secondary);
    let keys = format!("{edit} · {CANCEL}");
    if text::width(&keys) > usize::from(width) {
        rows.extend(wrapped_lines(&edit, width, theme.secondary));
        rows.extend(wrapped_lines(CANCEL, width, theme.secondary));
    } else {
        rows.extend(wrapped_lines(&keys, width, theme.secondary));
    }
    rows
}

fn hint(width: u16, theme: &UiTheme) -> Vec<Line<'static>> {
    if INDENT + HINT.len() <= usize::from(width) {
        let row = format!("{}{HINT}", " ".repeat(INDENT));
        return vec![Line::styled(row, theme.secondary)];
    }
    wrapped_lines(HINT, width, theme.secondary)
}

/// The marker and number that start choice `number`.
fn marker(number: usize, selected: bool, theme: &UiTheme) -> Vec<Span<'static>> {
    let (mark, style) = if selected {
        ("❯ ", theme.accent_bold)
    } else {
        ("  ", theme.secondary)
    };
    vec![
        Span::styled(mark, style),
        Span::styled(format!("{number}. "), theme.secondary),
    ]
}

/// The rows of one Approve choice, with the suffix while there is text to send with it.
fn approve_rows(
    number: usize,
    label: &str,
    selected: bool,
    noted: bool,
    width: usize,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    let room = width.saturating_sub(INDENT).max(1);
    let style = if selected {
        theme.accent_bold
    } else {
        theme.primary
    };
    let mut rows: Vec<Vec<Span<'static>>> = wrap_to_width(label, room)
        .into_iter()
        .map(|row| vec![Span::styled(row, style)])
        .collect();
    if noted {
        let last = rows
            .last()
            .map_or(0, |row| row[0].content.trim_end().width());
        if last + 1 + SUFFIX.width() <= room
            && let Some(row) = rows.last_mut()
        {
            row[0] = Span::styled(row[0].content.trim_end().to_owned(), style);
            row.push(Span::styled(format!(" {SUFFIX}"), theme.secondary));
        } else {
            rows.extend(
                wrap_to_width(SUFFIX, room)
                    .into_iter()
                    .map(|row| vec![Span::styled(row, theme.secondary)]),
            );
        }
    }
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let mut spans = if index == 0 {
                marker(number, selected, theme)
            } else {
                vec![Span::raw(" ".repeat(INDENT))]
            };
            spans.extend(row);
            Line::from(spans)
        })
        .collect()
}

/// How many plan rows are hidden above and below, or nothing.
fn counts(above: usize, below: usize, width: usize) -> String {
    let parts: Vec<String> = [("↑", above), ("↓", below)]
        .into_iter()
        .filter(|(_, hidden)| *hidden > 0)
        .map(|(arrow, hidden)| format!("{arrow} {hidden}"))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    let short = parts.join(" · ");
    let long = format!("{short} more lines");
    if long.width() <= width { long } else { short }
}

/// Takes `wanted` rows from `left`, or what there is.
fn take(left: &mut usize, wanted: usize) -> usize {
    let taken = wanted.min(*left);
    *left -= taken;
    taken
}

impl PlanReviewView {
    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let Some(review) = self.sync() else {
            return;
        };
        if area.is_empty() {
            self.drawn = None;
            return;
        }
        let (active, cursor) = self
            .ui
            .borrow()
            .select(|ui| (active_theme(ui), cursor_style(ui)));
        if self.theme != active {
            self.theme = active;
            self.editor.set_theme(colors(active).clone());
        }
        self.editor.set_cursor(cursor);
        self.editor.set_focused(self.highlight == Choice::Revise);
        let theme = colors(active);
        let width = usize::from(area.width);

        let text = self.editor.text();
        let noted = self.typed();
        let mut choices = Vec::new();
        // Where each Approve choice starts in them.
        let mut starts = [0; 2];
        // The rows of the highlighted Approve choice; Revise comes after them.
        let mut highlighted = None;
        for (number, choice, label) in [
            (1, Choice::Approve, "Approve"),
            (2, Choice::ApproveClear, "Approve and clear context"),
        ] {
            let selected = self.highlight == choice;
            let start = choices.len();
            starts[number - 1] = start;
            choices.extend(approve_rows(number, label, selected, noted, width, theme));
            if selected {
                highlighted = Some((start, choices.len()));
            }
        }
        let editor_width = area.width.saturating_sub(INDENT as u16).max(1);
        let editor_rows = usize::from(self.editor.rows(editor_width));

        let mut messages = Vec::new();
        // First, as a short frame keeps only one message row. A decision sent is not waited for.
        let gone = agent_error(self.agent.borrow().state());
        if let Some(error) = gone {
            messages.extend(wrapped_lines(error, area.width, theme.error_accent));
        } else if review.1 == ItemState::Sent {
            messages.extend(wrapped_lines(
                "Sent; waiting for the agent.",
                area.width,
                theme.secondary,
            ));
        }
        let request = self.reviewed.as_ref().map(|last| last.request);
        if let Some(reason) = request.and_then(|request| {
            self.ui
                .borrow()
                .select(|ui| ui.turn.review_failure(request).map(str::to_owned))
        }) {
            // A final line break ends the last line; it starts no blank row.
            let reason = reason.strip_suffix('\n').unwrap_or(&reason);
            messages.extend(wrapped_lines(reason, area.width, theme.error_accent));
        }
        if self.editor.limit_error() {
            messages.extend(wrapped_lines(
                INPUT_LIMIT_ERROR,
                area.width,
                theme.error_accent,
            ));
        }
        let hint = hint(area.width, theme);
        let path = self.reviewed.as_ref().map_or("", |last| &last.path);
        let footer = footer(path, &self.editor_name, area.width, theme);

        // Share out the rows under the plan's first, most needed first.
        let mut left = usize::from(area.height) - 1;
        let approve_count = choices.len();
        let mut choice_count = take(&mut left, approve_count + 1);
        let mut message_count = take(&mut left, messages.len().min(1));
        let hint_count = take(&mut left, hint.len());
        let footer_count = take(&mut left, footer.len());
        message_count += take(&mut left, messages.len().saturating_sub(1));
        // A long text scrolls past a third of the frame, so it cannot push the plan out.
        let more_text = (editor_rows - 1).min(usize::from(area.height / 3));
        choice_count += take(&mut left, more_text);
        let count_row = take(&mut left, 1);
        let question_row = take(&mut left, 1);
        let solid_row = take(&mut left, 1);
        let blank_row = take(&mut left, 1);
        let dashed_row = take(&mut left, 1);

        let plan = Rect::new(area.x, area.y, area.width, 1 + left as u16);
        let (above, below) = self.draw_plan(frame, plan, review.0.review_id);

        let mut y = plan.bottom();
        let mut band = |rows: usize| {
            let band = Rect::new(area.x, y, area.width, rows as u16);
            y = band.bottom();
            band
        };
        let mut put = |lines: Vec<Line<'static>>, rows: Rect| {
            frame.render_widget(Paragraph::new(lines), rows);
        };
        let rule = |mark: &str, style| vec![Line::styled(mark.repeat(width), style)];
        put(rule("╌", theme.subtle), band(dashed_row));
        put(rule("─", theme.accent_bold), band(solid_row));
        let question = Line::styled("Would you like to proceed?", theme.primary);
        put(vec![question], band(question_row));
        band(blank_row);

        // A block too tall for its rows scrolls to keep the highlighted choice in them.
        let skip = match highlighted {
            Some((start, end)) => end.saturating_sub(choice_count).min(start),
            None => (approve_count + 1).saturating_sub(choice_count),
        };
        let approve_shown = approve_count.saturating_sub(skip).min(choice_count);
        put(
            choices.split_off(skip.min(approve_count)),
            band(approve_shown),
        );
        let revise = band(choice_count - approve_shown);
        // A label starts after the marker and number, so a narrower frame shows none of it.
        let labels = width > INDENT;
        let rows = skip..skip + approve_shown;
        let on_screen = [
            labels && rows.contains(&starts[0]),
            labels && rows.contains(&starts[1]),
            labels && !revise.is_empty(),
        ];
        // The wait begins once the plan is drawn, however long that took.
        let since = self
            .drawn
            .filter(|drawn| drawn.review == review)
            .map_or_else(|| (self.clock)(), |drawn| drawn.since);
        self.drawn = Some(Drawn {
            review,
            since,
            on_screen,
        });

        messages.truncate(message_count);
        put(messages, band(message_count));
        put(hint, band(hint_count));
        let hidden = Line::styled(counts(above, below, width), theme.permission_accent);
        put(vec![hidden], band(count_row));
        // Cut from the top, so how to leave stays.
        let mut footer = footer;
        footer.drain(..footer.len() - footer_count);
        put(footer, band(footer_count));

        if !revise.is_empty() {
            self.draw_revise(frame, revise, &text, theme);
        }
    }

    /// Draws the plan from the scroll position, one column in, and returns how many of its rows
    /// are hidden above and below.
    fn draw_plan(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        review_id: uuid::Uuid,
    ) -> (usize, usize) {
        let width = area.width.saturating_sub(1);
        if width == 0 {
            return (0, 0);
        }
        let key = RowsKey {
            review_id,
            width,
            theme: self.theme,
        };
        let agent = self.agent.borrow();
        // Only here is a plan row certain to be drawn, so only here is the plan seen.
        let last_seen = &mut self.last_seen;
        let clock = &self.clock;
        let rows = self.rows.get(key, |key| {
            let (path, markdown) = agent
                .root()
                .and_then(|session| session.plan_review())
                .map_or(("", ""), |plan| (&plan.path, &plan.markdown));
            let rows_of = |text| review_rows(text, colors(key.theme), key.width);
            let rows = rows_of(markdown);
            let marked = match LastSeen::draw(last_seen, path, markdown) {
                Some(before) => {
                    marks::changed(&rows_of(before), &rows, clock() + marks::DIFF_TIMEOUT)
                }
                None => vec![false; rows.len()],
            };
            rows.into_iter().zip(marked).collect()
        });
        let height = usize::from(area.height);
        self.page = height;
        self.scroll = self.scroll.min(rows.len().saturating_sub(height));
        let bar = colors(self.theme).diff_add;
        let (shown, bars): (Vec<_>, Vec<_>) = rows
            .iter()
            .skip(self.scroll)
            .take(height)
            .map(|(row, marked)| {
                let mark = if *marked { CHANGED } else { "" };
                (row.clone(), Line::styled(mark, bar))
            })
            .unzip();
        let below = rows.len() - self.scroll - shown.len();
        frame.render_widget(
            Paragraph::new(bars),
            Rect::new(area.x, area.y, 1, area.height),
        );
        frame.render_widget(
            Paragraph::new(shown),
            Rect::new(area.x + 1, area.y, width, area.height),
        );
        (self.scroll, below)
    }

    /// The third choice: its label, or the typed text in its place.
    fn draw_revise(&mut self, frame: &mut Frame, area: Rect, text: &str, theme: &UiTheme) {
        let selected = self.highlight == Choice::Revise;
        frame.render_widget(Line::from(marker(3, selected, theme)), area);
        let indent = (INDENT as u16).min(area.width.saturating_sub(1));
        let mut editor = Rect::new(area.x + indent, area.y, area.width - indent, area.height);
        if text.is_empty() {
            let style = if selected {
                theme.accent_bold
            } else {
                theme.primary
            };
            // The cursor takes the cell before the label.
            let gap = u16::from(selected).min(editor.width);
            let label = Rect::new(editor.x + gap, editor.y, editor.width - gap, 1);
            frame.render_widget(Line::styled("Revise", style), label);
            if !selected {
                return;
            }
            editor.width = gap;
            editor.height = 1;
        }
        self.editor.blink();
        self.editor.draw(frame, editor);
    }
}
