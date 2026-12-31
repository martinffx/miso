//! The Usage tab's scrollable body. The View supplies the root totals, including running Subagents.

use crate::footer::{format_cost, format_tokens};
use crate::text::{one_line, width as cells, wrap_words};
use crate::theme::UiTheme;
use miso_core::provider::types::{MicroUsd, TokenCounts};
use miso_core::types::SessionUsage;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

const HEADERS: [&str; 5] = ["Input", "Output", "Cached", "Cache", "Cost"];

/// One line per terminal row, in first-use order, with any unattributed spend last.
pub fn lines(usage: &SessionUsage, theme: &UiTheme, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let mut lines = Vec::new();
    if width == 0 {
        return lines;
    }
    if usage.is_empty() {
        wrap(
            &mut lines,
            "Waiting for model usage.",
            theme.secondary,
            width,
        );
        return lines;
    }

    let total = amounts(usage.tokens, usage.cost, usage.cost_incomplete);
    let cost = format!("Cost  {}", total[4]);
    let gap = width.saturating_sub("Session".len() + cost.width());
    if gap >= 2 {
        lines.push(Line::from(vec![
            Span::styled("Session", theme.primary_bold),
            Span::raw(" ".repeat(gap)),
            Span::styled(cost, theme.accent_bold),
        ]));
    } else {
        wrap(&mut lines, "Session", theme.primary_bold, width);
        wrap(&mut lines, &cost, theme.accent_bold, width);
    }
    metrics(&mut lines, &total[..4], theme, width);
    lines.push(Line::default());
    wrap(&mut lines, "Usage by model", theme.primary_bold, width);

    let mut rows = vec![("Model".to_string(), HEADERS.map(String::from))];
    for row in &usage.by_model {
        rows.push((
            one_line(&row.model.to_string()),
            amounts(row.tokens, row.cost, row.cost_incomplete),
        ));
    }
    if let Some(rest) = usage.unattributed() {
        rows.push((
            "Unknown model".into(),
            amounts(rest.tokens, rest.cost, rest.cost_incomplete),
        ));
    }

    let mut widths = [0; 5];
    for (_, values) in &rows {
        for (size, value) in widths.iter_mut().zip(values) {
            *size = (*size).max(value.width() + 2);
        }
    }
    let room = width.saturating_sub(widths.iter().sum());
    for (index, (name, values)) in rows.into_iter().enumerate() {
        if room < "Model".len() {
            // Repeat labels with the numbers when a table cannot fit.
            if index > 0 {
                lines.push(Line::default());
                wrap(&mut lines, &name, theme.primary_bold, width);
                metrics(&mut lines, &values, theme, width);
            }
            continue;
        }
        let style = if index == 0 {
            theme.secondary
        } else {
            theme.primary
        };
        let mut line = Line::default();
        if cells(&name) > room {
            wrap(&mut lines, &name, style, width);
            line.push_span(" ".repeat(room));
        } else {
            line.push_span(format!("{name}{}", " ".repeat(room - cells(&name))));
        }
        for (value, size) in values.iter().zip(widths) {
            line.push_span(format!("{value:>size$}"));
        }
        lines.push(line.style(style));
    }
    lines
}

fn amounts(tokens: TokenCounts, cost: MicroUsd, incomplete: bool) -> [String; 5] {
    let input = u128::from(tokens.input);
    let share = (u128::from(tokens.cached) * 100 + input / 2)
        .checked_div(input)
        .map_or_else(|| "—".into(), |percent| format!("{percent}%"));
    [
        format_tokens(tokens.input),
        format_tokens(tokens.output),
        format_tokens(tokens.cached),
        share,
        format_cost(cost, incomplete).unwrap_or_else(|| "—".into()),
    ]
}

fn metrics(lines: &mut Vec<Line<'static>>, amounts: &[String], theme: &UiTheme, width: usize) {
    let mut line = Line::default();
    for (label, amount) in HEADERS.iter().zip(amounts) {
        let field = format!("{label}  {amount}");
        if line.width() > 0 && line.width() + 4 + field.width() > width {
            lines.push(std::mem::take(&mut line));
        }
        if field.width() > width {
            wrap(lines, &field, theme.primary, width);
            continue;
        }
        if line.width() > 0 {
            line.push_span("    ");
        }
        line.push_span(Span::styled(format!("{label}  "), theme.secondary));
        line.push_span(Span::styled(amount.clone(), theme.primary));
    }
    if line.width() > 0 {
        lines.push(line);
    }
}

fn wrap(lines: &mut Vec<Line<'static>>, text: &str, style: Style, width: usize) {
    lines.extend(
        wrap_words(text, width)
            .into_iter()
            .map(|row| Line::styled(row.text, style)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::test_support::child_with_outcome;
    use miso_core::types::{
        CallCost, CallUsage, ContextFill, RunOutcome, Session, apply_certain_decider, apply_decider,
    };

    fn call(input: u64, cached: u64, output: u64, cost: CallCost) -> CallUsage {
        CallUsage {
            tokens: TokenCounts {
                input,
                cached,
                output,
            },
            cost,
            context: ContextFill {
                used: input,
                window: None,
            },
        }
    }

    fn rows(usage: &SessionUsage, width: u16) -> Vec<String> {
        let theme = UiTheme::default();
        let rendered = lines(usage, &theme, width);
        assert_eq!(rendered, lines(usage, &theme, width));
        assert!(
            rendered
                .iter()
                .all(|line| line.width() <= usize::from(width))
        );
        rendered
            .iter()
            .map(|line| {
                line.to_string()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[test]
    fn usage_waits_for_the_first_report() {
        assert_eq!(
            rows(&SessionUsage::default(), 80),
            ["Waiting for model usage."]
        );
    }

    #[test]
    fn usage_counts_cached_input_once_and_lists_models_in_first_use_order() {
        let mut usage = SessionUsage::default();
        let first = "openai/z".parse().unwrap();
        usage.record(
            call(800, 480, 100, CallCost::Billed(MicroUsd(420_000))),
            Some(&first),
        );
        usage.record(
            call(0, 0, 1, CallCost::Unknown),
            Some(&"openai/a".parse().unwrap()),
        );
        usage.record(call(100, 60, 10, CallCost::Unknown), Some(&first));
        usage.record(call(100, 60, 0, CallCost::Estimated(MicroUsd(1))), None);
        assert_eq!(
            rows(&usage, 80),
            [
                "Session Cost $0.42+",
                "Input 1.0k Output 111 Cached 600 Cache 60%",
                "",
                "Usage by model",
                "Model Input Output Cached Cache Cost",
                "openai/z 900 110 540 60% $0.42+",
                "openai/a 0 1 0 — —",
                "Unknown model 100 0 60 60% <$0.01+",
            ]
        );
    }

    #[test]
    fn usage_wraps_the_whole_model_id_and_keeps_amounts_at_small_widths() {
        let mut usage = SessionUsage::default();
        let model = "openrouter/provider/very-long-模型-name-that-spans-a-row";
        usage.record(
            call(800, 320, 100, CallCost::Unknown),
            Some(&model.parse().unwrap()),
        );
        for width in [14, 28, 48, 65] {
            let text = rows(&usage, width).join("").replace(' ', "");
            assert!(text.contains(model), "{text}");
            for value in ["800", "100", "320", "40%", "—"] {
                assert_eq!(text.matches(value).count(), 2, "{text}");
            }
        }
    }

    #[test]
    fn usage_shows_only_the_current_assignments_delta_while_a_child_runs() {
        let mut root = Session::new();
        let mut child = child_with_outcome(&root, "general", None);
        let model = "openai/a".parse().unwrap();
        for (input, total) in [(100, 100), (50, 150)] {
            apply_certain_decider(&mut child, |s| {
                s.record_usage(&model, call(input, 0, 1, CallCost::Unknown))
            });
            root.live_mut().put_child(child.clone());
            let running = rows(&root.usage_with_running_subagents(), 80);
            assert!(running[1].starts_with(&format!("Input {total} ")));
            assert!(
                running
                    .last()
                    .unwrap()
                    .starts_with(&format!("openai/a {total} "))
            );
            apply_decider(&mut child, |s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap();
            apply_certain_decider(&mut root, |s| s.import_child_result(&child));
            root.live_mut().put_child(child.clone());
            assert_eq!(rows(&root.usage_with_running_subagents(), 80), running);
            apply_decider(&mut child, Session::open_assignment).unwrap();
        }
    }
}
