use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

use crate::slash::{PickerItem, PickerState};
use miso_ui_components::text::{self, sanitize_terminal_text};
use miso_ui_components::theme::UiTheme;
use miso_ui_store::ui::PickerKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PickerRow {
    pub primary: String,
    pub secondary: String,
}

/// The symbol `render_list` prefixes the selected row with. Shared
/// with tests so frame-based assertions identify a picker's selected row
/// without hard-coding the literal in two places.
pub(crate) const PICKER_HIGHLIGHT_SYMBOL: &str = "> ";

pub(crate) fn picker_title(kind: PickerKind) -> &'static str {
    match kind {
        PickerKind::Commands => "Commands",
        PickerKind::Help => "Help",
        PickerKind::Files => "File References",
        PickerKind::Agents => "Agents",
        PickerKind::Models => "Models",
        PickerKind::Modes => "Modes",
        PickerKind::Themes => "Themes",
    }
}

/// The hint every Modal shows beside its title.
const MODAL_CLOSE_HINT: &str = "Esc to close";

pub(crate) fn picker_rows(picker: &PickerState) -> Vec<PickerRow> {
    picker.visible_items().into_iter().map(format_row).collect()
}

/// Draws a Modal: a title row with the close hint, then the picker body. A Modal one row tall,
/// as a short terminal leaves it, has no room for a body under the title, so that row shows the
/// highlighted choice instead.
pub(crate) fn render_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    picker: &PickerState,
    theme: &UiTheme,
) {
    if area.height == 0 {
        return;
    }
    if area.height == 1 && !picker.visible_items().is_empty() {
        render_list(frame, area, picker, theme);
        return;
    }
    let title_area = Rect { height: 1, ..area };
    let body_area = Rect {
        y: area.y.saturating_add(1),
        height: area.height - 1,
        ..area
    };

    let mut left = vec![Span::styled(
        picker_title(picker.kind()),
        theme.primary_bold,
    )];
    if !picker.query().is_empty() {
        left.push(Span::styled(
            format!("  {}", sanitize_terminal_text(picker.query())),
            theme.accent_bold,
        ));
    }
    let used: usize = left.iter().map(|span| text::width(&span.content)).sum();
    let gap = usize::from(area.width)
        .saturating_sub(used + MODAL_CLOSE_HINT.len())
        .max(1);
    left.push(Span::raw(" ".repeat(gap)));
    left.push(Span::styled(MODAL_CLOSE_HINT, theme.secondary));
    frame.render_widget(Paragraph::new(Line::from(left)), title_area);

    if body_area.height > 0 {
        render_list(frame, body_area, picker, theme);
    }
}

pub(crate) fn render_list(
    frame: &mut Frame<'_>,
    area: Rect,
    picker: &PickerState,
    theme: &UiTheme,
) {
    if picker.kind() == PickerKind::Help {
        let lines = ["/ for commands", "@ for file paths", "? for help menu"]
            .into_iter()
            .map(|line| Line::from(Span::styled(line, theme.secondary)))
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let rows = picker_rows(picker);

    let items = rows
        .into_iter()
        .zip(picker.visible_items())
        .map(|(row, item)| {
            let mut spans = match &item.agent_badge {
                Some((name, color)) => {
                    let badge = miso_ui_components::agent_header::badge(name, *color, theme);
                    // In the File Reference picker the badge stands for the name.
                    if picker.kind() == PickerKind::Files {
                        vec![badge]
                    } else {
                        let mut spans = vec![badge, Span::raw(" ")];
                        spans.extend(label_spans(row.primary, item, theme));
                        spans
                    }
                }
                None => label_spans(row.primary, item, theme),
            };
            if !row.secondary.is_empty() {
                spans.push(Span::styled(" - ", theme.secondary));
                spans.push(Span::styled(row.secondary, theme.secondary));
            }
            ListItem::new(Line::from(spans))
        })
        .collect::<Vec<_>>();

    let mut state = ListState::default();
    let selected = if items.is_empty() {
        None
    } else {
        debug_assert!(picker.selected() < items.len());
        Some(picker.selected())
    };
    state.select(selected);

    let list = List::new(items)
        .highlight_style(
            if picker
                .selected_item()
                .is_some_and(|item| item.agent_badge.is_some())
            {
                Style::default().bold()
            } else {
                theme.accent_bold.reversed()
            },
        )
        .highlight_symbol(PICKER_HIGHLIGHT_SYMBOL)
        .style(Style::default());

    frame.render_stateful_widget(list, area, &mut state);
}

/// `text`, which is `item`'s label made safe to draw, with the letters that matched in the accent
/// and underlined. The underline is what shows on the selected row, which is all accent.
fn label_spans(text: String, item: &PickerItem, theme: &UiTheme) -> Vec<Span<'static>> {
    let plain = |part: &str| Span::styled(part.to_string(), theme.primary_bold);
    let marked = theme.primary_bold.fg(theme.accent).underlined();
    // The marks are places in the label: they hold only if making it safe left it as it was
    // up to the last of them.
    let end = item.marks.last().map_or(0, |range| range.end);
    if end == 0
        || !item
            .label
            .get(..end)
            .is_some_and(|label| text.starts_with(label))
    {
        return vec![Span::styled(text, theme.primary_bold)];
    }
    let mut spans = Vec::new();
    let mut drawn = 0;
    for range in &item.marks {
        spans.push(plain(&text[drawn..range.start]));
        spans.push(Span::styled(text[range.clone()].to_string(), marked));
        drawn = range.end;
    }
    spans.push(plain(&text[drawn..]));
    spans
}

fn format_row(item: &PickerItem) -> PickerRow {
    PickerRow {
        primary: sanitize_terminal_text(&item.label),
        secondary: if item.current {
            format!("{} [current]", sanitize_terminal_text(&item.description))
        } else {
            sanitize_terminal_text(&item.description)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_formatting_includes_command_names_descriptions_and_current_markers() {
        let picker = PickerState::new(
            PickerKind::Themes,
            vec![
                PickerItem::new("default", "default", "Default runtime theme"),
                PickerItem::new("catppuccin", "catppuccin", "Catppuccin Mocha theme").current(true),
            ],
        );

        let rows = picker_rows(&picker);

        assert_eq!(rows[0].primary, "default");
        assert_eq!(rows[0].secondary, "Default runtime theme");
        assert!(rows[1].primary.contains("catppuccin"));
        assert!(rows[1].secondary.contains("current"));
    }

    #[test]
    fn picker_titles_match_picker_kinds() {
        assert_eq!(picker_title(PickerKind::Commands), "Commands");
        assert_eq!(picker_title(PickerKind::Help), "Help");
        assert_eq!(picker_title(PickerKind::Models), "Models");
        assert_eq!(picker_title(PickerKind::Modes), "Modes");
        assert_eq!(picker_title(PickerKind::Themes), "Themes");
        assert_eq!(picker_title(PickerKind::Files), "File References");
        assert_eq!(picker_title(PickerKind::Agents), "Agents");
    }

    #[test]
    fn file_picker_rows_render_relative_paths() {
        let picker = PickerState::new(
            PickerKind::Files,
            vec![PickerItem::new("src/main.rs", "src/main.rs", "file")],
        );

        let rows = picker_rows(&picker);

        assert_eq!(rows[0].primary, "src/main.rs");
        assert_eq!(rows[0].secondary, "file");
    }

    #[test]
    fn row_formatting_sanitizes_terminal_escape_sequences() {
        let picker = PickerState::new(
            PickerKind::Models,
            vec![PickerItem::new(
                "model",
                "bad\u{1b}[31mname",
                "desc\u{1b}]52;c;AAAA\u{7}",
            )],
        );

        let rows = picker_rows(&picker);

        assert_eq!(rows[0].primary, "badname");
        assert_eq!(rows[0].secondary, "desc");
    }
}
