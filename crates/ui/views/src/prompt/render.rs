use super::wrap::{wrap_to_width, wrapped_lines};
use super::{Arming, DETAIL_INDENT, PromptPanel, TabState, Tone};
use miso_ui_components::text::sanitize_terminal_text;
use miso_ui_components::theme::colors;
use ratatui::style::Style;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Padding, Paragraph},
};
use std::hash::Hash;
use tuirealm::component::Component;

/// Starts every body row, so the call reads as quoted text.
const BAR: &str = " │ ";
const BAR_WIDTH: usize = 3;

/// Blank cells inside the panel on its left and right; the rules stay full width.
const PANEL_PADDING: u16 = 2;
/// The most rows an open note takes; a longer note scrolls inside them.
const MAX_NOTE_ROWS: u16 = 3;

/// Cells a body row has for text in a panel `width` wide, after the padding and the bar.
pub(crate) fn body_text_width(width: u16) -> usize {
    usize::from(width.saturating_sub(2 * PANEL_PADDING))
        .saturating_sub(BAR_WIDTH)
        .max(1)
}

/// Like [`wrapped_lines`], but every row, the first included, starts with [`DETAIL_INDENT`], so a
/// description or note hangs under its option's label.
fn hanging_lines(text: &str, width: u16, style: ratatui::style::Style) -> Vec<Line<'static>> {
    let text_width = usize::from(width).saturating_sub(DETAIL_INDENT.len());
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_to_width(logical, text_width))
        .map(|row| Line::styled(format!("{DETAIL_INDENT}{row}"), style))
        .collect()
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    /// One cell per call, the selected one filled. Arrows show there is more than one call.
    fn tab_strip(&self, width: u16) -> Line<'static> {
        let many = self.tabs.len() > 1;
        // The arrows and their padding take 4 cells.
        let width = usize::from(width).saturating_sub(if many { 4 } else { 0 });
        let selected = self.selected_index().unwrap_or(0);
        let cells: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| {
                let marker = match tab.state {
                    TabState::Open => '□',
                    TabState::Sent => '…',
                    TabState::Answered => '✔',
                    TabState::Rejected(_) => '!',
                };
                sanitize_terminal_text(&format!(" {marker} {} ", tab.label))
            })
            .collect();
        // Drop leading tabs until the selected one fits, so it is never scrolled off.
        let cell_width = |text: &String| unicode_width::UnicodeWidthStr::width(text.as_str());
        let mut start = 0;
        while start < selected
            && cells[start..=selected]
                .iter()
                .map(cell_width)
                .sum::<usize>()
                + (selected - start)
                > width
        {
            start += 1;
        }
        let mut spans = Vec::new();
        if many {
            spans.push(Span::styled("← ", colors(self.theme).secondary));
        }
        for (index, text) in cells.iter().enumerate().skip(start) {
            if index > start {
                spans.push(Span::raw(" "));
            }
            let style = if index == selected {
                colors(self.theme).accent_reversed
            } else {
                colors(self.theme).primary
            };
            spans.push(Span::styled(text.clone(), style));
        }
        if many {
            spans.push(Span::styled(" →", colors(self.theme).secondary));
        }
        Line::from(spans)
    }

    /// The body's lines, the row to keep in view (always the top), and how many rows from the
    /// top identify the call and must be seen before the tab arms. Each row starts with the bar.
    fn body_lines(&self, width: u16) -> (Vec<Line<'static>>, usize, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0, 0);
        };
        let text_width = usize::from(width).saturating_sub(BAR_WIDTH).max(1);
        let barred = |rows: Vec<String>, style: Style| -> Vec<Line<'static>> {
            rows.into_iter()
                .map(|row| {
                    Line::from(vec![
                        Span::styled(BAR, colors(self.theme).secondary),
                        Span::styled(row, style),
                    ])
                })
                .collect()
        };
        let status = match &tab.state {
            TabState::Open => None,
            TabState::Sent => Some("Sent; waiting for the agent."),
            TabState::Answered => Some("Answered."),
            TabState::Rejected(reason) => Some(reason.as_str()),
        };
        let mut lines = Vec::new();
        if let Some(status) = status {
            let rows = sanitize_terminal_text(status)
                .split('\n')
                .flat_map(|logical| wrap_to_width(logical, text_width))
                .collect();
            lines.extend(barred(rows, colors(self.theme).secondary));
        }
        let mut required = lines.len();
        let logical_lines = tab.body.iter().flat_map(|line| {
            let style = match line.tone {
                Tone::Strong => colors(self.theme).primary_bold,
                Tone::Muted => colors(self.theme).secondary,
            };
            sanitize_terminal_text(&line.text)
                .split('\n')
                .map(|logical| (style, line.hanging, logical.to_owned()))
                .collect::<Vec<_>>()
        });
        for (index, (style, hanging, logical)) in logical_lines.enumerate() {
            let mut wrapped = wrap_to_width(&logical, text_width);
            if hanging && wrapped.len() > 1 && text_width > DETAIL_INDENT.len() {
                wrapped = wrap_to_width(&logical, text_width - DETAIL_INDENT.len());
                for row in wrapped.iter_mut().skip(1) {
                    row.insert_str(0, DETAIL_INDENT);
                }
            }
            if index < tab.required_lines {
                required += wrapped.len();
            }
            lines.extend(barred(wrapped, style));
        }
        (lines, 0, required)
    }

    fn banner_height(&self) -> u16 {
        u16::from(self.selected_tab().is_some_and(|tab| tab.banner.is_some()))
    }

    /// The option rows, the row of the highlighted label, and the row just past the highlighted
    /// option's label and description (where the note editor opens).
    fn option_lines(&self, width: u16) -> (Vec<Line<'static>>, usize, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0, 0);
        };
        let draft = self.selected.and_then(|key| self.drafts.get(&key));
        let highlight = draft.map_or(0, |draft| draft.highlight);
        let mut lines = Vec::new();
        let mut selected_row = 0;
        let mut selected_end = 0;
        for (index, option) in tab.options.iter().enumerate() {
            let selected = index == highlight;
            if selected {
                selected_row = lines.len();
            }
            let (style, marker) = if selected {
                (colors(self.theme).accent_bold, "❯")
            } else {
                (colors(self.theme).primary, " ")
            };
            lines.extend(wrapped_lines(
                &format!("{marker} {}. {}", index + 1, option.label),
                width,
                style,
            ));
            if let Some(description) = &option.description {
                lines.extend(hanging_lines(
                    description,
                    width,
                    colors(self.theme).secondary,
                ));
            }
            if selected {
                selected_end = lines.len();
            }
            if !(selected && self.editing)
                && let Some(note) = draft
                    .and_then(|draft| draft.notes.get(&index))
                    .filter(|n| !n.is_empty())
            {
                lines.extend(hanging_lines(
                    &format!("note: {note}"),
                    width,
                    colors(self.theme).secondary,
                ));
            }
        }
        (lines, selected_row, selected_end)
    }

    /// The one-line footer: the keys, or why Enter is off while the call is not fully on screen.
    fn footer(&self, shown: bool, scrolls: bool) -> String {
        if !shown {
            return "Ctrl-↓: read the rest of the call before answering, or enlarge the terminal."
                .to_owned();
        }
        let scrolling = self.scroll_footer.as_ref().filter(|_| scrolls);
        if let Some(text) = scrolling.or(self.footer_text.as_ref()) {
            return text.clone();
        }
        let call = if self.tabs.len() > 1 {
            "←/→ call · "
        } else {
            ""
        };
        format!("{call}Tab note · Esc cancel")
    }

    /// Rows the panel needs at `width` to show its borders (the top one carries the chip), tab
    /// strip, spacers, the whole body, every option with its gaps, the note editor if open, and
    /// the footer. The caller caps it to
    /// the room it has.
    /// The label before the open note editor, `note: ` by default.
    fn editor_label_text(&self) -> String {
        format!(
            "{}: ",
            sanitize_terminal_text(self.editor_label.as_deref().unwrap_or("note"))
        )
    }

    /// Columns the open note editor gets in a row `inner_width` wide, after the indent and label.
    fn note_width(&self, inner_width: u16) -> u16 {
        let label = self.editor_label_text().chars().count() as u16;
        inner_width.saturating_sub(DETAIL_INDENT.len() as u16 + label)
    }

    /// Rows the open note editor takes in a row `inner_width` wide: the note wrapped, at least
    /// one, at most [`MAX_NOTE_ROWS`]; none when it is closed.
    fn note_rows(&mut self, inner_width: u16) -> u16 {
        if !self.editing {
            return 0;
        }
        let width = self.note_width(inner_width);
        self.editor.rows(width).min(MAX_NOTE_ROWS)
    }

    /// The error hung under the open editor, wrapped like a description.
    fn error_lines(&self, width: u16) -> Vec<Line<'static>> {
        match (&self.editor_error, self.editing) {
            (Some(error), true) => hanging_lines(error, width, colors(self.theme).accent_bold),
            _ => Vec::new(),
        }
    }

    pub(crate) fn desired_height(&mut self, width: u16) -> u16 {
        let inner = width.saturating_sub(2 * PANEL_PADDING).max(1);
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let editor = self.note_rows(inner);
        let mut body_list = std::mem::take(&mut self.body_list);
        let body_rows = body_list.fit(inner, |width| self.body_lines(width));
        self.body_list = body_list;
        // Two borders, strip, three spacers and the footer.
        7u16.saturating_add(self.banner_height())
            .saturating_add(rows(body_rows))
            .saturating_add(rows(self.option_lines(inner).0.len()))
            .saturating_add(editor)
            .saturating_add(rows(self.error_lines(inner).len()))
    }

    /// Draws the panel in `area`, then arms it: the selected tab has been shown, so Enter
    /// may act on it.
    pub(crate) fn view(&mut self, frame: &mut Frame, area: Rect) {
        // A panel squeezed to nothing shows no call and no option, so it cannot be answered.
        if area.is_empty() {
            self.arming = Arming::Disarmed;
            return;
        }
        // The top rule carries the chip: `── chip ────`.
        let mut block = Block::default()
            .borders(Borders::TOP | Borders::BOTTOM)
            .padding(Padding::horizontal(PANEL_PADDING))
            .border_style(colors(self.theme).accent_bold);
        if !self.chip.is_empty() {
            block = block.title(Line::styled(
                format!("── {} ", sanitize_terminal_text(&self.chip)),
                colors(self.theme).accent_bold,
            ));
        }
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.is_empty() {
            self.arming = Arming::Disarmed;
            return;
        }

        // Rows are handed out in priority order; whatever is left over is the content.
        let mut left = inner.height;
        let mut take = |want: u16| {
            let got = want.min(left);
            left -= got;
            got
        };
        let strip_height = take(1);
        let footer_height = take(1);
        let banner_height = take(self.banner_height());
        let editor_height = take(self.note_rows(inner.width));
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let error_lines = self.error_lines(inner.width);
        let error_height = if editor_height > 0 {
            take(rows(error_lines.len()))
        } else {
            0
        };
        let content_height = left;
        // The lists are taken out of `self` while they rebuild, since building reads the rest.
        let mut option_list = std::mem::take(&mut self.option_list);
        let option_total = option_list.fit(inner.width, |width| {
            let (lines, selected_row, _) = self.option_lines(width);
            (lines, selected_row, 0)
        });
        self.option_list = option_list;
        let mut body_list = std::mem::take(&mut self.body_list);
        let body_total = body_list.fit(inner.width, |width| self.body_lines(width));
        self.body_list = body_list;

        // Spare rows go, in order, to the gap between body and options, the gap before the
        // footer and the gap after the strip. They only take rows the options and the whole body
        // do not need, so they never hide a row that identifies the call.
        let spare = content_height.saturating_sub(rows(option_total + body_total));
        let gap_after_body = u16::from(spare >= 1);
        let gap_before_footer = u16::from(spare >= 2);
        let gap_after_strip = u16::from(spare >= 3);
        let content_height = content_height - gap_after_body - gap_before_footer - gap_after_strip;
        // A body keeps at least one row, so long options never hide all of it.
        let body_row = u16::from(body_total > 0);
        let option_height = rows(option_total).min(content_height.saturating_sub(body_row));
        // Rows nobody needs sit under the options, not between the call and its options.
        let body_height = (content_height - option_height).min(rows(body_total));
        let unused = content_height - option_height - body_height;

        let mut y = inner.y;
        let mut row = |height: u16| {
            let rect = Rect::new(inner.x, y, inner.width, height);
            y += height;
            rect
        };
        if strip_height > 0 {
            frame.render_widget(
                Paragraph::new(self.tab_strip(inner.width)),
                row(strip_height),
            );
        }
        row(gap_after_strip);
        if banner_height > 0
            && let Some(banner) = self.selected_tab().and_then(|tab| tab.banner.as_deref())
        {
            frame.render_widget(
                Paragraph::new(sanitize_terminal_text(banner))
                    .style(colors(self.theme).accent_bold),
                row(banner_height),
            );
        }
        // Rows that were on screen for less than the dwell have not been read, so a resize that cuts
        // off a required one starts the reading again. Once the dwell has passed they have been.
        // The note editor takes a row of its own, so it is not a resize: opening it cuts nothing the
        // user was shown.
        let dwelling =
            matches!(self.arming, Arming::ShownAt(_)) && !self.is_armed() && !self.editing;
        if dwelling {
            self.body_list.restart_if_cut(usize::from(body_height));
        }
        self.body_list.render(frame, row(body_height));
        if dwelling && !self.body_list.has_seen_required() {
            self.arming = Arming::Disarmed;
        }
        row(gap_after_body);
        if editor_height > 0 {
            // The note opens under its option, indented to line up with the descriptions. The
            // options are not scrolled while it is open.
            let (lines, _, end) = self.option_lines(inner.width);
            let head = end.min(usize::from(option_height));
            let tail = (lines.len() - end).min(usize::from(option_height) - head);
            frame.render_widget(Paragraph::new(lines[..head].to_vec()), row(rows(head)));
            let editor = row(editor_height);
            let indent = DETAIL_INDENT.len() as u16;
            let label_text = self.editor_label_text();
            let label = label_text.chars().count() as u16;
            if editor.width > indent + label {
                frame.render_widget(
                    Paragraph::new(label_text).style(colors(self.theme).secondary),
                    Rect::new(editor.x + indent, editor.y, label, 1),
                );
                self.editor.view(
                    frame,
                    Rect::new(
                        editor.x + indent + label,
                        editor.y,
                        editor.width - indent - label,
                        editor.height,
                    ),
                );
            }
            frame.render_widget(
                Paragraph::new(error_lines[..usize::from(error_height)].to_vec()),
                row(error_height),
            );
            frame.render_widget(
                Paragraph::new(lines[end..end + tail].to_vec()),
                row(rows(tail)),
            );
        } else {
            self.option_list.render(frame, row(option_height));
        }
        row(unused);
        row(gap_before_footer);

        // The tab arms once the options and the rows that identify the call have been on screen.
        let options_shown =
            option_height > 0 || self.selected_tab().is_none_or(|tab| tab.options.is_empty());
        // An armed tab whose options were pushed off the screen by a resize is not one the user
        // can answer from what they see: it waits until the options are drawn again.
        if !options_shown {
            self.arming = Arming::Disarmed;
        }
        let shown = matches!(self.arming, Arming::ShownAt(_))
            || (options_shown && self.body_list.has_seen_required());
        if footer_height > 0 {
            let scrolls = rows(body_total) > body_height;
            frame.render_widget(
                Paragraph::new(self.footer(shown, scrolls)).style(colors(self.theme).secondary),
                row(footer_height),
            );
        }
        if self.selected.is_some() && shown && matches!(self.arming, Arming::Disarmed) {
            self.arming = Arming::ShownAt((self.clock)());
        }
        self.drawn = self.selected;
    }
}
