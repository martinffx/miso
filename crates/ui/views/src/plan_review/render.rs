//! The review's frame, top to bottom: the plan beside the gutter for change marks, two rules, the
//! question and its choices, the Shift+Tab hint, what is hidden and the footer. In a frame too
//! short for all of it the choices win, and the plan keeps at least one row.

use super::marks::{self, LastSeen};
use super::{Choice, Drawn, PlanReviewView, RowsKey};
use crate::prompt::wrap_to_width;
use miso_core::input_limits::INPUT_LIMIT_ERROR;
use miso_ui_components::review_rows;
use miso_ui_components::text::{approval_text, sanitize_terminal_text};
use miso_ui_components::theme::{UiTheme, colors};
use miso_ui_store::agent::ItemState;
use miso_ui_store::ui::{active_theme, cursor_style};
use ratatui::style::Style;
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
    path.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}') {
                format!("\\u{{{:X}}}", u32::from(c))
            } else {
                approval_text(c.encode_utf8(&mut [0; 4]))
            }
        })
        .collect()
}

fn styled(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    wrap_to_width(text, width)
        .into_iter()
        .map(|row| Line::styled(row, style))
        .collect()
}

/// The editor key, the path and how to leave, on one row if they fit, with the path cut to its
/// file name if that makes them fit, else the name on rows of its own.
fn footer(path: &str, editor: Option<&str>, width: usize, theme: &UiTheme) -> Vec<Line<'static>> {
    let path = shown_path(path);
    let name = path.rsplit('/').next().unwrap_or(&path);
    let edit = editor.map(|editor| format!("ctrl+g to edit in {editor}"));
    let keys = edit
        .as_ref()
        .map_or_else(|| CANCEL.to_owned(), |edit| format!("{edit} · {CANCEL}"));
    for path in [path.as_str(), name] {
        let row = match &edit {
            Some(edit) => format!("{edit} · {path} · {CANCEL}"),
            None => format!("{path} · {CANCEL}"),
        };
        if row.width() <= width {
            return vec![Line::styled(row, theme.secondary)];
        }
    }
    let mut rows = styled(name, width, theme.secondary);
    match &edit {
        Some(edit) if keys.width() > width => {
            rows.extend(styled(edit, width, theme.secondary));
            rows.extend(styled(CANCEL, width, theme.secondary));
        }
        _ => rows.extend(styled(&keys, width, theme.secondary)),
    }
    rows
}

fn hint(width: usize, theme: &UiTheme) -> Vec<Line<'static>> {
    if INDENT + HINT.len() <= width {
        let row = format!("{}{HINT}", " ".repeat(INDENT));
        return vec![Line::styled(row, theme.secondary)];
    }
    styled(HINT, width, theme.secondary)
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
        if self.drawn.is_none_or(|drawn| drawn.review != review) {
            self.drawn = Some(Drawn {
                review,
                since: (self.clock)(),
                on_screen: [false; 3],
            });
        }
        let theme = colors(active);
        let width = usize::from(area.width);

        let text = self.editor.text();
        let noted = !text.trim().is_empty();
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
        if review.1 == ItemState::Sent {
            messages.extend(styled(
                "Sent; waiting for the agent.",
                width,
                theme.secondary,
            ));
        }
        let request = self.reviewed.as_ref().map(|last| last.request);
        if let Some(reason) = request.and_then(|request| {
            self.ui.borrow().select(|ui| {
                let reason = ui.turn.review_failure(request);
                reason.map(sanitize_terminal_text)
            })
        }) {
            for line in reason.lines() {
                messages.extend(styled(line, width, theme.error_accent));
            }
        }
        if self.editor.limit_error() {
            messages.extend(styled(INPUT_LIMIT_ERROR, width, theme.error_accent));
        }
        let hint = hint(width, theme);
        let path = self.reviewed.as_ref().map_or("", |last| &last.path);
        let editor = self.ui.borrow().select(|ui| ui.editor.clone());
        let footer = footer(path, editor.as_deref(), width, theme);

        // Share out the rows under the plan's first, most needed first.
        let mut left = usize::from(area.height) - 1;
        let approve_count = choices.len();
        let mut choice_count = take(&mut left, approve_count + 1);
        let mut message_count = take(&mut left, messages.len().min(1));
        let hint_count = take(&mut left, hint.len());
        let footer_count = take(&mut left, footer.len());
        message_count += take(&mut left, messages.len().saturating_sub(1));
        choice_count += take(&mut left, editor_rows - 1);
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
        if let Some(drawn) = &mut self.drawn {
            // A label starts after the marker and number, so a narrower frame shows none of it.
            let labels = width > INDENT;
            let rows = skip..skip + approve_shown;
            drawn.on_screen = [
                labels && rows.contains(&starts[0]),
                labels && rows.contains(&starts[1]),
                labels && !revise.is_empty(),
            ];
        }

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
        let (path, markdown) = agent
            .root()
            .and_then(|session| session.plan_review())
            .map_or(("", ""), |plan| (&plan.path, &plan.markdown));
        // Only here is a plan row certain to be drawn, so only here is the plan seen.
        let last_seen = &mut self.last_seen;
        let clock = &self.clock;
        let rows = self.rows.get(key, |key| {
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
