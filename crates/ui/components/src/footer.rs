//! Pure footer domain types and line builders: the Status Bar, the Mode Line
//! and the Exit Confirmation window. Nothing here does IO or reads the clock.

use std::sync::Arc;
#[cfg(test)]
use std::time::{Duration, Instant};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::agent_header::identity_color;
use crate::text::{SafeText, width as cells};
use crate::theme::UiTheme;
use miso_core::provider::types::{MicroUsd, TokenCounts};
use miso_core::types::SessionUsage;

pub use miso_core::git_snapshot::GitSnapshot;
pub use miso_core::view_state::CopyOutcome;
#[cfg(test)]
use miso_core::view_state::{EXIT_CONFIRMATION_WINDOW, ExitConfirmation};

/// The Status Bar for a row `width` cells wide: the model's own name (the Model ID's last `/`
/// segment) and git on the left, the usage right-aligned. When both don't fit, the least useful
/// parts go first (cache hit ratio, input/output totals, diff stat, cached tokens, cost, branch),
/// then the model is shortened with `…`; the Context Fill stays.
pub fn status_bar_line(
    model: &str,
    git: Option<&GitSnapshot>,
    usage: &SessionUsage,
    theme: &UiTheme,
    width: u16,
) -> Line<'static> {
    let mut parts = StatusParts::new(model, git, usage, theme);
    let width = usize::from(width);
    parts.fit(width, usage.tokens);
    parts.into_line(width, theme)
}

/// Spaces kept between the left and right sides, and after the right side.
const GAP: usize = 2;
const MARGIN: usize = 1;
pub(super) const SEPARATOR: &str = " · ";

/// The Status Bar's parts; each optional one can be dropped to fit a narrow row.
struct StatusParts {
    model: String,
    branch: Option<Span<'static>>,
    diff: Option<Vec<Span<'static>>>,
    context: Option<Span<'static>>,
    totals: Option<Span<'static>>,
    cached: Option<Span<'static>>,
    cost: Option<Span<'static>>,
}

impl StatusParts {
    fn new(model: &str, git: Option<&GitSnapshot>, usage: &SessionUsage, theme: &UiTheme) -> Self {
        let (branch, diff) = match git {
            Some(GitSnapshot::Branch { name, diff }) => (
                Some(Span::styled(
                    format!("   ⎇ {}", safe(name)),
                    theme.git_accent,
                )),
                diff.map(|diff| {
                    vec![
                        Span::styled("  (", theme.secondary),
                        Span::styled(format!("+{}", diff.insertions), theme.diff_add),
                        Span::styled(",", theme.secondary),
                        Span::styled(format!("-{}", diff.deletions), theme.diff_delete),
                        Span::styled(")", theme.secondary),
                    ]
                }),
            ),
            _ => (None, None),
        };
        let has_usage = !usage.is_empty();
        Self {
            model: safe(model.rsplit('/').next().unwrap_or(model)),
            branch,
            diff,
            context: has_usage.then(|| context_span(usage, theme)).flatten(),
            totals: has_usage.then(|| Span::styled(format_totals(usage.tokens), theme.primary)),
            cached: has_usage.then(|| Span::styled(format_cached(usage.tokens), theme.secondary)),
            cost: has_usage
                .then(|| format_cost(usage.cost, usage.cost_incomplete))
                .flatten()
                .map(|cost| Span::styled(cost, Style::from(theme.accent))),
        }
    }

    fn right(&self) -> impl Iterator<Item = &Span<'static>> {
        [&self.context, &self.totals, &self.cached, &self.cost]
            .into_iter()
            .flatten()
    }

    fn left_width(&self) -> usize {
        INDENT.len()
            + cells(&self.model)
            + self.branch.as_ref().map_or(0, span_cells)
            + self.diff.iter().flatten().map(span_cells).sum::<usize>()
    }

    fn right_width(&self) -> usize {
        let parts: Vec<_> = self.right().collect();
        if parts.is_empty() {
            return 0;
        }
        GAP + parts.iter().map(|span| span.width()).sum::<usize>()
            + SEPARATOR.chars().count() * (parts.len() - 1)
            + MARGIN
    }

    fn fits(&self, width: usize) -> bool {
        self.left_width() + self.right_width() <= width
    }

    /// Drops parts in order until the row fits, then cuts the model name.
    fn fit(&mut self, width: usize, tokens: TokenCounts) {
        // The hit ratio gets only the space left over when every part fits.
        let spare = width.saturating_sub(self.left_width() + self.right_width());
        if spare > 0
            && tokens.input > 0
            && let Some(cached) = &mut self.cached
        {
            let input = u128::from(tokens.input);
            let tenths = (u128::from(tokens.cached) * 1_000 + input / 2) / input;
            let suffix = format!(" ({}.{}%)", tenths / 10, tenths % 10);
            if suffix.len() <= spare {
                cached.content.to_mut().push_str(&suffix);
            }
            return;
        }
        let steps: [fn(&mut Self); 5] = [
            |parts| parts.totals = None,
            |parts| parts.diff = None,
            |parts| parts.cached = None,
            |parts| parts.cost = None,
            |parts| parts.branch = None,
        ];
        for step in steps {
            if !self.fits(width) {
                step(self);
            }
        }
        if !self.fits(width) {
            let room = width.saturating_sub(INDENT.len() + self.right_width());
            self.model = shorten(&self.model, room);
        }
    }

    fn into_line(self, width: usize, theme: &UiTheme) -> Line<'static> {
        let pad = width.saturating_sub(self.left_width() + self.right_width());
        let mut spans = vec![
            Span::raw(INDENT),
            Span::styled(self.model.clone(), theme.accent_bold),
        ];
        spans.extend(self.branch.clone());
        spans.extend(self.diff.clone().into_iter().flatten());
        let right: Vec<_> = self.right().cloned().collect();
        if !right.is_empty() {
            spans.push(Span::raw(" ".repeat(GAP + pad)));
            for (index, span) in right.into_iter().enumerate() {
                if index > 0 {
                    spans.push(Span::styled(SEPARATOR, theme.muted));
                }
                spans.push(span);
            }
            spans.push(Span::raw(" ".repeat(MARGIN)));
        }
        Line::from(spans)
    }
}

const INDENT: &str = "  ";

/// The Context Fill as `72.4k (18%)`, coloured by how full the window is, or `72k` in the
/// secondary style when the model's limit is unknown. `None` before any call.
fn context_span(usage: &SessionUsage, theme: &UiTheme) -> Option<Span<'static>> {
    let used = format_tokens(usage.last_call?.used);
    Some(match usage.context_percent() {
        Some(percent) => {
            let style = match percent {
                0..50 => theme.badge_ok,
                50..80 => theme.badge_warn,
                _ => theme.badge_bad,
            };
            Span::styled(format!("{used} ({percent}%)"), style)
        }
        None => Span::styled(used, theme.secondary),
    })
}

fn span_cells(span: &Span<'_>) -> usize {
    cells(&span.content)
}

/// `text` cut to `room` cells, ending in `…` when cut; empty when there is no room.
pub(super) fn shorten(text: &str, room: usize) -> String {
    if cells(text) <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = crate::text::cells(ch);
        if used + w + 1 > room {
            break;
        }
        out.push(ch);
        used += w;
    }
    if room > 0 {
        out.push('…');
    }
    out
}

/// The input and output totals, as `↑12.3k ↓4.1k`.
pub(super) fn format_totals(tokens: TokenCounts) -> String {
    format!(
        "↑{} ↓{}",
        format_tokens(tokens.input),
        format_tokens(tokens.output)
    )
}

/// The cached input tokens, as `⟳8.0k`.
pub(super) fn format_cached(tokens: TokenCounts) -> String {
    format!("⟳{}", format_tokens(tokens.cached))
}

/// A token count as `999`, `1.2k` or `3.4M`, truncated to one decimal.
pub fn format_tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}.{}k", count / 1_000, count % 1_000 / 100),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

/// A cost as `$0.42`, `<$0.01` for a non-zero cost under a cent, and a `+` suffix when some
/// call's cost is unknown. `None` when no cost is known at all.
pub(super) fn format_cost(cost: MicroUsd, incomplete: bool) -> Option<String> {
    const MICRO_PER_CENT: u64 = 10_000;
    let micro = cost.0;
    if micro == 0 && incomplete {
        return None;
    }
    let suffix = if incomplete { "+" } else { "" };
    if micro > 0 && micro < MICRO_PER_CENT {
        return Some(format!("<$0.01{suffix}"));
    }
    let cents = micro.saturating_add(MICRO_PER_CENT / 2) / MICRO_PER_CENT;
    Some(format!("${}.{:02}{suffix}", cents / 100, cents % 100))
}

fn safe(text: &str) -> String {
    SafeText::from_raw(text).into_string()
}

/// The keys the Mode Line names, as the Keymap spells them; `None` is an unbound action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeLineKeys {
    /// The key that cancels, which also confirms the exit.
    pub exit: Option<Arc<str>>,
    /// The key that cycles the mode.
    pub cycle: Option<Arc<str>>,
}

/// The Mode Line for a moment after a copy.
pub fn copy_outcome_line(outcome: &CopyOutcome, theme: &UiTheme) -> Line<'static> {
    let (text, style) = match outcome {
        CopyOutcome::Copied => ("  Copied to clipboard".to_string(), theme.accent_bold),
        CopyOutcome::SentToTerminal => (
            "  Sent to the terminal's clipboard".to_string(),
            theme.accent_bold,
        ),
        // A reason from the system or tmux may run over several lines; the row has one.
        CopyOutcome::Failed(why) => (
            format!(
                "  Copy failed: {}",
                safe(&why.lines().collect::<Vec<_>>().join(" "))
            ),
            theme.error_accent,
        ),
    };
    Line::from(Span::styled(text, style))
}

/// The Mode Line when the caller already knows whether the exit window is open. Without an exit
/// key nothing can have armed the window, so the mode shows; without a cycle key the hint goes.
pub fn mode_line_armed(
    mode_id: &str,
    armed: bool,
    keys: &ModeLineKeys,
    yolo: bool,
    auto_approval: bool,
    theme: &UiTheme,
) -> Line<'static> {
    if let (true, Some(exit)) = (armed, &keys.exit) {
        return Line::from(Span::styled(
            format!("  Press {exit} again to exit"),
            theme.error_accent,
        ));
    }
    let (icon, color) = match mode_id {
        "code" => ("</>", theme.mode_code),
        "plan" => ("≡", theme.mode_plan),
        _ => ("◆", identity_color(mode_id, None, theme)),
    };
    let mut spans = vec![Span::styled(
        format!("  {icon} {} mode", safe(mode_id)),
        Style::default().fg(color).bold(),
    )];
    if let Some(cycle) = &keys.cycle {
        spans.push(Span::styled(
            format!(" ({cycle} to cycle)"),
            theme.secondary,
        ));
    }
    if yolo {
        spans.push(Span::styled(" · ", theme.secondary));
        spans.push(Span::styled("yolo", theme.badge_warn));
    }
    if auto_approval {
        spans.push(Span::styled(" · ", theme.secondary));
        spans.push(Span::styled("auto", theme.badge_info));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Mode Line for an exit confirmation read against `draft` at `now`.
    fn mode_line(
        mode_id: &str,
        exit: &ExitConfirmation,
        now: Instant,
        draft: &Arc<str>,
        theme: &UiTheme,
    ) -> Line<'static> {
        mode_line_armed(
            mode_id,
            exit.is_armed_on(now, draft),
            &keys(),
            false,
            false,
            theme,
        )
    }

    /// The default keys.
    fn keys() -> ModeLineKeys {
        ModeLineKeys {
            exit: Some("ctrl+c".into()),
            cycle: Some("shift+tab".into()),
        }
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn armed_inside_window() {
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        let mut exit = ExitConfirmation::default();
        exit.arm(now, draft.clone());
        assert!(exit.is_armed_on(now, &draft));
        assert!(exit.is_armed_on(
            now + EXIT_CONFIRMATION_WINDOW - Duration::from_millis(1),
            &draft
        ));
    }

    #[test]
    fn not_armed_after_window() {
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        let mut exit = ExitConfirmation::default();
        exit.arm(now, draft.clone());
        assert!(!exit.is_armed_on(now + EXIT_CONFIRMATION_WINDOW, &draft));
    }

    #[test]
    fn disarmed_is_never_armed() {
        assert!(!ExitConfirmation::Disarmed.is_armed_on(Instant::now(), &Arc::from("")));
    }

    #[test]
    fn status_bar_shows_model_only_without_a_snapshot() {
        let line = status_bar_line(
            "gpt-5",
            None,
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt-5");
    }

    #[test]
    fn status_bar_shows_branch_and_diff() {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt-5   ⎇ main  (+3,-1)");
    }

    #[test]
    fn status_bar_clean_tree_shows_zero_diff() {
        let git = GitSnapshot::branch("main", Some((0, 0)));
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt-5   ⎇ main  (+0,-0)");
    }

    #[test]
    fn status_bar_hides_git_segments_without_a_branch() {
        let git = GitSnapshot::NoBranch;
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt-5");
    }

    #[test]
    fn status_bar_unborn_branch_shows_branch_only() {
        let git = GitSnapshot::branch("main", None);
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt-5   ⎇ main");
    }

    #[test]
    fn status_bar_sanitizes_untrusted_text() {
        let git = GitSnapshot::branch("ma\u{1b}[31min", None);
        let line = status_bar_line(
            "gp\u{1b}[0mt",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
            80,
        );
        assert_eq!(text(&line), "  gpt   ⎇ main");
    }

    #[test]
    fn status_bar_styles_land_on_the_expected_spans() {
        let theme = UiTheme::default();
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line("gpt-5", Some(&git), &SessionUsage::default(), &theme, 80);
        let style_of = |needle: &str| {
            line.spans
                .iter()
                .find(|s| s.content.contains(needle))
                .unwrap_or_else(|| panic!("no span containing {needle}"))
                .style
        };
        assert_eq!(style_of("gpt-5"), theme.accent_bold);
        assert_eq!(style_of("main"), theme.git_accent);
        assert_eq!(style_of("+3"), theme.diff_add);
        assert_eq!(style_of("-1"), theme.diff_delete);
    }

    /// Usage with the given totals, built from the default so no provider type is named.
    fn usage(input: u64, cached: u64, output: u64, micro_usd: u64) -> SessionUsage {
        let mut usage = SessionUsage::default();
        usage.tokens.input = input;
        usage.tokens.cached = cached;
        usage.tokens.output = output;
        usage.cost.0 = micro_usd;
        usage
    }

    fn with_window(mut usage: SessionUsage, used: u64, window: Option<u64>) -> SessionUsage {
        usage.last_call = Some(miso_core::types::ContextFill { used, window });
        usage
    }

    /// The Status Bar on `main` with a diff, `width` cells wide.
    fn bar(usage: &SessionUsage, width: u16) -> String {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        text(&status_bar_line(
            "gpt-5",
            Some(&git),
            usage,
            &UiTheme::default(),
            width,
        ))
    }

    /// Usage worth 12.3k in, 4.1k out, 8.0k cached, $0.42, 72.4k of a 400k window.
    fn full() -> SessionUsage {
        with_window(usage(12_300, 8_000, 4_100, 420_000), 72_400, Some(400_000))
    }

    #[test]
    fn status_bar_is_unchanged_for_empty_usage() {
        assert_eq!(
            bar(&SessionUsage::default(), 80),
            "  gpt-5   ⎇ main  (+3,-1)"
        );
    }

    #[test]
    fn status_bar_right_aligns_context_totals_cached_and_cost() {
        let row = bar(&full(), 80);
        assert_eq!(
            row,
            format!(
                "  gpt-5   ⎇ main  (+3,-1){}72.4k (18%) · ↑12.3k ↓4.1k · ⟳8.0k (65.0%) · $0.42 ",
                " ".repeat(4)
            )
        );
        assert_eq!(
            row.chars().count(),
            80,
            "the usage ends one cell from the edge"
        );
    }

    #[test]
    fn status_bar_shows_used_tokens_without_a_window() {
        let usage = with_window(usage(12_300, 8_000, 4_100, 420_000), 72_400, None);
        assert!(bar(&usage, 80).ends_with("  72.4k · ↑12.3k ↓4.1k · ⟳8.0k (65.0%) · $0.42 "));
    }

    #[test]
    fn the_cache_hit_ratio_uses_unabridged_input_and_rounds_to_one_decimal() {
        for (input, cached, expected) in [
            (101_500_000, 99_200_000, "⟳99.2M (97.7%)"),
            (1_999, 1_000, "⟳1.0k (50.0%)"),
            (3, 2, "⟳2 (66.7%)"),
            (100, 0, "⟳0 (0.0%)"),
            (u64::MAX, u64::MAX, "⟳18446744073709.5M (100.0%)"),
            (0, 0, "⟳0"),
        ] {
            let row = bar(&usage(input, cached, 20, 0), 120);
            assert!(row.ends_with(&format!(" · {expected} · $0.00 ")), "{row}");
        }
    }

    #[test]
    fn status_bar_omits_the_context_before_a_call_and_the_cost_when_nothing_is_known() {
        let mut usage = usage(100, 0, 20, 0);
        usage.cost_incomplete = true;
        let row = text(&status_bar_line(
            "gpt-5",
            None,
            &usage,
            &UiTheme::default(),
            30,
        ));
        assert_eq!(row, "  gpt-5  ↑100 ↓20 · ⟳0 (0.0%) ");
    }

    #[test]
    fn a_narrow_row_drops_parts_in_order_and_keeps_the_context() {
        let row = |model, width| {
            let git = GitSnapshot::branch("main", Some((3, 1)));
            text(&status_bar_line(
                model,
                Some(&git),
                &full(),
                &UiTheme::default(),
                width,
            ))
        };
        let ergo = "openrouter/amazon/ergo-1.0";
        let cases = [
            (
                ergo,
                80,
                "  ergo-1.0   ⎇ main  (+3,-1)         72.4k (18%) · ↑12.3k ↓4.1k · ⟳8.0k · $0.42 ",
            ),
            (
                ergo,
                70,
                "  ergo-1.0   ⎇ main  (+3,-1)              72.4k (18%) · ⟳8.0k · $0.42 ",
            ),
            (
                ergo,
                55,
                "  ergo-1.0   ⎇ main        72.4k (18%) · ⟳8.0k · $0.42 ",
            ),
            (ergo, 45, "  ergo-1.0   ⎇ main      72.4k (18%) · $0.42 "),
            (ergo, 35, "  ergo-1.0   ⎇ main    72.4k (18%) "),
            (ergo, 30, "  ergo-1.0        72.4k (18%) "),
            (ergo, 20, "  erg…  72.4k (18%) "),
            (ergo, 5, "    72.4k (18%) "),
            // A Model ID with no provider path shows whole.
            (
                "gpt-5",
                60,
                "  gpt-5   ⎇ main  (+3,-1)       72.4k (18%) · ⟳8.0k · $0.42 ",
            ),
        ];
        for (model, width, expected) in cases {
            assert_eq!(row(model, width), expected, "{model} at {width} cells");
        }
    }

    #[test]
    fn a_model_name_with_sound_marks_leaves_the_right_side_in_the_row() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::Widget;

        let marks = "\u{ff76}\u{ff9e}".repeat(20);
        let area = Rect::new(0, 0, 40, 1);
        let mut buffer = Buffer::empty(area);
        let line = status_bar_line(&marks, None, &full(), &UiTheme::default(), 40);
        ratatui::widgets::Paragraph::new(line).render(area, &mut buffer);
        let drawn: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(drawn.ends_with("72.4k (18%) "), "{drawn:?}");
    }

    #[test]
    fn the_context_is_coloured_by_how_full_the_window_is() {
        let theme = UiTheme::default();
        let style_at = |used| {
            let usage = with_window(usage(1, 0, 1, 0), used, Some(100));
            let line = status_bar_line("gpt-5", None, &usage, &theme, 80);
            line.spans
                .iter()
                .find(|s| s.content.contains('%'))
                .unwrap()
                .style
        };
        assert_eq!(style_at(49), theme.badge_ok);
        assert_eq!(style_at(50), theme.badge_warn);
        assert_eq!(style_at(79), theme.badge_warn);
        assert_eq!(style_at(80), theme.badge_bad);
    }

    #[test]
    fn usage_styles_land_on_the_expected_spans() {
        let theme = UiTheme::default();
        let line = status_bar_line("gpt-5", None, &full(), &theme, 80);
        let style_of = |needle: &str| {
            line.spans
                .iter()
                .find(|s| s.content.contains(needle))
                .unwrap_or_else(|| panic!("no span containing {needle}"))
                .style
        };
        assert_eq!(style_of("↑"), theme.primary);
        assert_eq!(style_of("⟳"), theme.secondary);
        assert_eq!(style_of("$"), ratatui::style::Style::from(theme.accent));
        assert_eq!(style_of("·"), theme.muted);
    }

    #[test]
    fn format_tokens_reads_999_1_2k_and_3_4m() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1_000), "1.0k");
        assert_eq!(format_tokens(1_234), "1.2k");
        assert_eq!(format_tokens(999_999), "999.9k");
        assert_eq!(format_tokens(3_400_000), "3.4M");
    }

    #[test]
    fn format_cost_shows_cents_a_floor_and_a_plus_when_incomplete() {
        let cost = |micro, incomplete| format_cost(MicroUsd(micro), incomplete);
        assert_eq!(cost(420_000, false).as_deref(), Some("$0.42"));
        assert_eq!(cost(0, false).as_deref(), Some("$0.00"));
        assert_eq!(cost(9_999, false).as_deref(), Some("<$0.01"));
        assert_eq!(cost(420_000, true).as_deref(), Some("$0.42+"));
        assert_eq!(cost(12_340_000, false).as_deref(), Some("$12.34"));
        assert_eq!(cost(0, true), None);
    }

    #[test]
    fn mode_line_shows_the_mode_id_and_hint() {
        let line = mode_line(
            "plan",
            &ExitConfirmation::Disarmed,
            Instant::now(),
            &Arc::from(""),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  ≡ plan mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_shows_exit_prompt_while_armed() {
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        let mut exit = ExitConfirmation::default();
        exit.arm(now, draft.clone());
        let theme = UiTheme::default();
        let line = mode_line("code", &exit, now, &draft, &theme);
        assert_eq!(text(&line), "  Press ctrl+c again to exit");
        assert!(line.spans.iter().all(|s| s.style == theme.error_accent));
    }

    #[test]
    fn mode_line_names_the_configured_keys() {
        let keys = ModeLineKeys {
            exit: Some("ctrl+q".into()),
            cycle: Some("ctrl+y".into()),
        };
        let theme = UiTheme::default();
        assert_eq!(
            text(&mode_line_armed("code", false, &keys, false, false, &theme)),
            "  </> code mode (ctrl+y to cycle)"
        );
        assert_eq!(
            text(&mode_line_armed("code", true, &keys, false, false, &theme)),
            "  Press ctrl+q again to exit"
        );
    }

    #[test]
    fn mode_line_omits_the_hints_of_unbound_actions() {
        let theme = UiTheme::default();
        let no_cycle = ModeLineKeys {
            cycle: None,
            ..keys()
        };
        assert_eq!(
            text(&mode_line_armed(
                "code", false, &no_cycle, false, false, &theme
            )),
            "  </> code mode"
        );
        let no_exit = ModeLineKeys {
            exit: None,
            ..keys()
        };
        assert_eq!(
            text(&mode_line_armed(
                "code", true, &no_exit, false, false, &theme
            )),
            "  </> code mode (shift+tab to cycle)"
        );
    }

    #[test]
    fn mode_line_returns_to_the_mode_once_the_window_passes() {
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        let mut exit = ExitConfirmation::default();
        exit.arm(now, draft.clone());
        let line = mode_line(
            "code",
            &exit,
            now + EXIT_CONFIRMATION_WINDOW,
            &draft,
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  </> code mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_gives_each_mode_its_icon_and_colour_and_mutes_the_hint() {
        for name in ["default", "catppuccin", "dracula", "gruvbox", "solarized"] {
            let theme = crate::theme::resolve(name);
            for (mode, label, color) in [
                ("code", "  </> code mode", theme.mode_code),
                ("plan", "  ≡ plan mode", theme.mode_plan),
                (
                    "review",
                    "  ◆ review mode",
                    identity_color("review", None, &theme),
                ),
            ] {
                let line = mode_line_armed(mode, false, &keys(), false, false, &theme);
                assert_eq!(line.spans[0].content, label);
                assert_eq!(
                    line.spans[0].style,
                    Style::default().fg(color).bold(),
                    "{name}: {mode}"
                );
                assert_eq!(line.spans[1].content, " (shift+tab to cycle)");
                assert_eq!(line.spans[1].style, theme.secondary);
            }
        }
    }

    #[test]
    fn mode_line_sanitizes_a_custom_mode_id() {
        let line = mode_line_armed(
            "bad\u{1b}[31mmode",
            false,
            &keys(),
            false,
            false,
            &UiTheme::default(),
        );
        assert_eq!(line.spans[0].content, "  ◆ badmode mode");
    }

    #[test]
    fn mode_line_shows_yolo_and_auto_badges_only_when_enabled_and_disarmed() {
        let theme = UiTheme::default();
        let off = mode_line_armed("code", false, &keys(), false, false, &theme);
        assert_eq!(text(&off), "  </> code mode (shift+tab to cycle)");

        let yolo_only = mode_line_armed("code", false, &keys(), true, false, &theme);
        assert_eq!(
            text(&yolo_only),
            "  </> code mode (shift+tab to cycle) · yolo"
        );
        assert!(
            yolo_only
                .spans
                .iter()
                .any(|s| s.content == "yolo" && s.style == theme.badge_warn)
        );

        let auto_only = mode_line_armed("code", false, &keys(), false, true, &theme);
        assert_eq!(
            text(&auto_only),
            "  </> code mode (shift+tab to cycle) · auto"
        );
        assert!(
            auto_only
                .spans
                .iter()
                .any(|s| s.content == "auto" && s.style == theme.badge_info)
        );

        let both = mode_line_armed("code", false, &keys(), true, true, &theme);
        assert_eq!(
            text(&both),
            "  </> code mode (shift+tab to cycle) · yolo · auto"
        );

        let armed = mode_line_armed("code", true, &keys(), true, true, &theme);
        assert_eq!(text(&armed), "  Press ctrl+c again to exit");
    }
}
