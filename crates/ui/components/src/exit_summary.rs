//! What quitting leaves in the shell: the banner's header, the command that
//! reopens the Session and its usage by model, as lines the application prints.

use uuid::Uuid;

use crate::footer::{SEPARATOR, format_cached, format_cost, format_totals};
use crate::text::width as cells;
use miso_core::provider::types::{MicroUsd, TokenCounts};
use miso_core::types::{Excerpt, SessionUsage};
use ratatui::text::Line;

/// A root Session `miso --resume` can reopen, with its usage, Subagents included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumableSession {
    pub id: Uuid,
    pub usage: SessionUsage,
}

impl ResumableSession {
    /// None for a root with no turns, as it then has no Session Log.
    pub fn of(root: &Excerpt, usage: SessionUsage) -> Option<Self> {
        (!root.is_root_without_turns()).then(|| Self {
            id: root.id(),
            usage,
        })
    }
}

/// The banner's `header`, then the command that reopens `session` and its usage.
pub fn lines(header: Vec<Line<'static>>, session: &ResumableSession) -> Vec<Line<'static>> {
    let mut lines = header;
    lines.push(Line::default());
    lines.push(Line::from(format!(
        "Resume    miso --resume {}",
        session.id
    )));
    let rows = usage_rows(&session.usage);
    if !rows.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from("Usage"));
        let width = rows
            .iter()
            .map(|(label, _)| cells(label))
            .max()
            .unwrap_or_default();
        lines.extend(rows.into_iter().map(|(label, amounts)| {
            let pad = width - cells(&label) + 2;
            Line::from(format!("  {label}{}{amounts}", " ".repeat(pad)))
        }));
    }
    lines
}

/// A label and what it used: one row per model in order of first use, then what no model's row
/// covers, then the Session's total when it sums two or more rows.
fn usage_rows(usage: &SessionUsage) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = usage
        .by_model
        .iter()
        .map(|row| {
            let amounts = amounts(row.tokens, row.cost, row.cost_incomplete);
            (row.model.to_string(), amounts)
        })
        .collect();
    if let Some(rest) = usage.unattributed() {
        let amounts = amounts(rest.tokens, rest.cost, rest.cost_incomplete);
        rows.push(("unattributed".to_owned(), amounts));
    }
    if rows.len() > 1 {
        let amounts = amounts(usage.tokens, usage.cost, usage.cost_incomplete);
        rows.push(("total".to_owned(), amounts));
    }
    rows
}

/// Tokens and cost as the Status Bar reads them.
fn amounts(tokens: TokenCounts, cost: MicroUsd, cost_incomplete: bool) -> String {
    let parts: Vec<String> = [
        Some(format_totals(tokens)),
        Some(format_cached(tokens)),
        format_cost(cost, cost_incomplete),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join(SEPARATOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::banner::{self, SandboxNotice};
    use crate::theme::UiTheme;
    use miso_core::types::Session;
    use miso_core::types::{CallCost, CallUsage, ContextFill};

    const ID: &str = "123e4567-e89b-12d3-a456-426614174000";

    /// Records one call on `model`, or on none.
    fn used(
        usage: &mut SessionUsage,
        model: Option<&str>,
        (input, cached, output): (u64, u64, u64),
        cost: CallCost,
    ) {
        let call = CallUsage {
            tokens: TokenCounts {
                input,
                cached,
                output,
            },
            cost,
            context: ContextFill {
                used: 0,
                window: None,
            },
        };
        usage.record(call, model.map(|model| model.parse().unwrap()).as_ref());
    }

    fn billed(micro_usd: u64) -> CallCost {
        CallCost::Billed(MicroUsd(micro_usd))
    }

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect()
    }

    /// The summary under its header, as text.
    fn summary(usage: SessionUsage) -> Vec<String> {
        let session = ResumableSession {
            id: ID.parse().unwrap(),
            usage,
        };
        text(&lines(Vec::new(), &session))
    }

    /// The rows under `Usage`.
    fn rows(usage: SessionUsage) -> Vec<String> {
        summary(usage).split_off(4)
    }

    const RESUME: [&str; 2] = [
        "",
        "Resume    miso --resume 123e4567-e89b-12d3-a456-426614174000",
    ];

    #[test]
    fn the_header_comes_first_in_its_colours_then_the_resume_command_and_the_usage() {
        let header = banner::header(
            "openai",
            "gpt-5",
            "/code/miso",
            "default",
            &SandboxNotice::On("seatbelt"),
            &UiTheme::default(),
            80,
        );
        let mut usage = SessionUsage::default();
        used(
            &mut usage,
            Some("openai/gpt-5"),
            (27_500, 45_500, 200),
            billed(420_000),
        );
        let session = ResumableSession {
            id: ID.parse().unwrap(),
            usage,
        };

        let summary = lines(header.clone(), &session);

        assert_eq!(summary[..header.len()], header);
        assert_eq!(
            text(&summary[header.len()..]),
            [
                RESUME[0],
                RESUME[1],
                "",
                "Usage",
                "  openai/gpt-5  ↑27.5k ↓200 · ⟳45.5k · $0.42",
            ]
        );
    }

    #[test]
    fn a_session_that_used_nothing_has_no_usage_block() {
        assert_eq!(summary(SessionUsage::default()), RESUME);
    }

    #[test]
    fn an_incomplete_flag_alone_shows_no_usage_block() {
        let usage = SessionUsage {
            cost_incomplete: true,
            ..SessionUsage::default()
        };

        assert_eq!(summary(usage), RESUME);
    }

    #[test]
    fn several_models_have_a_row_each_in_order_of_first_use_and_a_total() {
        let mut usage = SessionUsage::default();
        used(
            &mut usage,
            Some("opencode-go/deepseek-v4.1-flash"),
            (53_100, 34_500, 797),
            billed(9_000),
        );
        used(
            &mut usage,
            Some("openai/gpt-5"),
            (12_000, 8_000, 1_200),
            billed(30_000),
        );

        assert_eq!(
            rows(usage),
            [
                "  opencode-go/deepseek-v4.1-flash  ↑53.1k ↓797 · ⟳34.5k · <$0.01",
                "  openai/gpt-5                     ↑12.0k ↓1.2k · ⟳8.0k · $0.03",
                "  total                            ↑65.1k ↓1.9k · ⟳42.5k · $0.04",
            ]
        );
    }

    #[test]
    fn usage_on_no_known_model_is_unattributed() {
        let mut usage = SessionUsage::default();
        used(&mut usage, None, (1_000, 0, 10), billed(10_000));
        assert_eq!(
            rows(usage.clone()),
            ["  unattributed  ↑1.0k ↓10 · ⟳0 · $0.01"]
        );

        used(&mut usage, Some("openai/a"), (2_000, 0, 20), billed(20_000));

        assert_eq!(
            rows(usage),
            [
                "  openai/a      ↑2.0k ↓20 · ⟳0 · $0.02",
                "  unattributed  ↑1.0k ↓10 · ⟳0 · $0.01",
                "  total         ↑3.0k ↓30 · ⟳0 · $0.03",
            ]
        );
    }

    #[test]
    fn an_unknown_cost_is_left_out_and_a_partial_one_marked() {
        let mut usage = SessionUsage::default();
        used(
            &mut usage,
            Some("openai/a"),
            (100, 0, 20),
            CallCost::Unknown,
        );
        used(&mut usage, Some("openai/b"), (100, 0, 20), billed(420_000));

        assert_eq!(
            rows(usage),
            [
                "  openai/a  ↑100 ↓20 · ⟳0",
                "  openai/b  ↑100 ↓20 · ⟳0 · $0.42",
                "  total     ↑200 ↓40 · ⟳0 · $0.42+",
            ]
        );
    }

    #[test]
    fn a_session_with_no_turns_cannot_be_resumed() {
        assert_eq!(
            ResumableSession::of(&(&Session::default()).into(), SessionUsage::default()),
            None
        );
    }
}
