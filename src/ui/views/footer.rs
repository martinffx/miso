//! Pure footer domain types and line builders: the Status Bar, the Mode Line
//! and the Exit Confirmation window. Nothing here does IO or reads the clock.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::text::{Line, Span};

use crate::agent::types::SessionUsage;
use crate::ui::theme::UiTheme;
use crate::ui::views::text::SafeText;

pub const EXIT_CONFIRMATION_WINDOW: Duration = Duration::from_millis(1500);

pub use crate::git_snapshot::GitSnapshot;

/// The window after a first Ctrl-C on an idle, empty Composer in which a
/// second Ctrl-C quits. It is armed on one draft: any other draft cancels it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExitConfirmation {
    #[default]
    Disarmed,
    Armed {
        until: Instant,
        draft: Arc<str>,
    },
}

impl ExitConfirmation {
    pub fn arm(&mut self, now: Instant, draft: Arc<str>) {
        *self = Self::Armed {
            until: now + EXIT_CONFIRMATION_WINDOW,
            draft,
        };
    }

    /// Armed at `now` and `draft` is the very draft it was armed on.
    pub fn is_armed_on(&self, now: Instant, draft: &Arc<str>) -> bool {
        matches!(self, Self::Armed { until, draft: armed_on }
            if now < *until && Arc::ptr_eq(armed_on, draft))
    }
}

pub fn status_bar_line(
    model: &str,
    git: Option<&GitSnapshot>,
    usage: &SessionUsage,
    theme: &UiTheme,
) -> Line<'static> {
    let mut spans = vec![
        Span::styled("  Model: ", theme.secondary),
        Span::styled(safe(model), theme.accent_bold),
    ];
    if let Some(GitSnapshot::Branch { name, diff }) = git {
        spans.push(Span::styled(
            format!("   ⎇ {}", safe(name)),
            theme.git_accent,
        ));
        if let Some(diff) = diff {
            spans.push(Span::styled("  (", theme.secondary));
            spans.push(Span::styled(
                format!("+{}", diff.insertions),
                theme.diff_add,
            ));
            spans.push(Span::styled(",", theme.secondary));
            spans.push(Span::styled(
                format!("-{}", diff.deletions),
                theme.diff_delete,
            ));
            spans.push(Span::styled(")", theme.secondary));
        }
    }
    if !usage.is_empty() {
        spans.push(Span::styled(usage_segment(usage), theme.secondary));
    }
    Line::from(spans)
}

/// `↑<input> ↓<output> ⟳<cached> $<cost>[+] <NN>%`: the cost is left out when nothing is known
/// and the percentage when the model's limit is unknown.
fn usage_segment(usage: &SessionUsage) -> String {
    let tokens = usage.tokens;
    let mut segment = format!(
        "  ↑{} ↓{} ⟳{}",
        format_tokens(tokens.input),
        format_tokens(tokens.output),
        format_tokens(tokens.cached)
    );
    if let Some(cost) = format_cost(usage) {
        segment.push(' ');
        segment.push_str(&cost);
    }
    if let Some(percent) = usage.context_percent() {
        segment.push_str(&format!(" {percent}%"));
    }
    segment
}

/// A token count as `999`, `1.2k` or `3.4M`, truncated to one decimal.
pub fn format_tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}.{}k", count / 1_000, count % 1_000 / 100),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

/// The Session's cost as `$0.42`, `<$0.01` for a non-zero cost under a cent, and a `+` suffix
/// when some call's cost is unknown. `None` when no cost is known at all.
pub fn format_cost(usage: &SessionUsage) -> Option<String> {
    const MICRO_PER_CENT: u64 = 10_000;
    let micro = usage.cost.0;
    if micro == 0 && usage.cost_incomplete {
        return None;
    }
    let suffix = if usage.cost_incomplete { "+" } else { "" };
    if micro > 0 && micro < MICRO_PER_CENT {
        return Some(format!("<$0.01{suffix}"));
    }
    let cents = micro.saturating_add(MICRO_PER_CENT / 2) / MICRO_PER_CENT;
    Some(format!("${}.{:02}{suffix}", cents / 100, cents % 100))
}

fn safe(text: &str) -> String {
    SafeText::from_raw(text).into_string()
}

/// The Mode Line when the caller already knows whether the exit window is open.
pub fn mode_line_armed(mode_id: &str, armed: bool, theme: &UiTheme) -> Line<'static> {
    if armed {
        return Line::from(Span::styled(
            "  Press Ctrl-C again to exit",
            theme.error_accent,
        ));
    }
    Line::from(vec![
        Span::styled(format!("  ⏵⏵ {} mode", safe(mode_id)), theme.accent_bold),
        Span::styled(" (shift+tab to cycle)", theme.secondary),
    ])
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
        mode_line_armed(mode_id, exit.is_armed_on(now, draft), theme)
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
        let line = status_bar_line("gpt-5", None, &SessionUsage::default(), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5");
    }

    #[test]
    fn status_bar_shows_branch_and_diff() {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main  (+3,-1)");
    }

    #[test]
    fn status_bar_clean_tree_shows_zero_diff() {
        let git = GitSnapshot::branch("main", Some((0, 0)));
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main  (+0,-0)");
    }

    #[test]
    fn status_bar_hides_git_segments_without_a_branch() {
        let git = GitSnapshot::NoBranch;
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  Model: gpt-5");
    }

    #[test]
    fn status_bar_unborn_branch_shows_branch_only() {
        let git = GitSnapshot::branch("main", None);
        let line = status_bar_line(
            "gpt-5",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main");
    }

    #[test]
    fn status_bar_sanitizes_untrusted_text() {
        let git = GitSnapshot::branch("ma\u{1b}[31min", None);
        let line = status_bar_line(
            "gp\u{1b}[0mt",
            Some(&git),
            &SessionUsage::default(),
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "  Model: gpt   ⎇ main");
    }

    #[test]
    fn status_bar_styles_land_on_the_expected_spans() {
        let theme = UiTheme::default();
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line("gpt-5", Some(&git), &SessionUsage::default(), &theme);
        let style_of = |needle: &str| {
            line.spans
                .iter()
                .find(|s| s.content.contains(needle))
                .unwrap_or_else(|| panic!("no span containing {needle}"))
                .style
        };
        assert_eq!(style_of("Model: "), theme.secondary);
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
        usage.last_call = Some(crate::agent::types::ContextFill { used, window });
        usage
    }

    fn bar(usage: &SessionUsage) -> String {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        text(&status_bar_line(
            "gpt-5",
            Some(&git),
            usage,
            &UiTheme::default(),
        ))
    }

    #[test]
    fn status_bar_is_unchanged_for_empty_usage() {
        assert_eq!(
            bar(&SessionUsage::default()),
            "  Model: gpt-5   ⎇ main  (+3,-1)"
        );
    }

    #[test]
    fn status_bar_appends_totals_cost_and_context_fill_after_the_diff_stat() {
        let usage = with_window(usage(12_300, 8_000, 4_100, 420_000), 148_000, Some(400_000));
        assert_eq!(
            bar(&usage),
            "  Model: gpt-5   ⎇ main  (+3,-1)  ↑12.3k ↓4.1k ⟳8.0k $0.42 37%"
        );
    }

    #[test]
    fn status_bar_omits_the_percentage_without_a_window() {
        let usage = with_window(usage(12_300, 8_000, 4_100, 420_000), 148_000, None);
        assert_eq!(
            bar(&usage),
            "  Model: gpt-5   ⎇ main  (+3,-1)  ↑12.3k ↓4.1k ⟳8.0k $0.42"
        );
    }

    #[test]
    fn status_bar_omits_the_cost_when_nothing_is_known() {
        let mut usage = usage(100, 0, 20, 0);
        usage.cost_incomplete = true;
        assert_eq!(
            text(&status_bar_line("gpt-5", None, &usage, &UiTheme::default())),
            "  Model: gpt-5  ↑100 ↓20 ⟳0"
        );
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
        let cost = |micro, incomplete| {
            let mut usage = usage(1, 0, 1, micro);
            usage.cost_incomplete = incomplete;
            format_cost(&usage)
        };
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
        assert_eq!(text(&line), "  ⏵⏵ plan mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_shows_exit_prompt_while_armed() {
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        let mut exit = ExitConfirmation::default();
        exit.arm(now, draft.clone());
        let theme = UiTheme::default();
        let line = mode_line("code", &exit, now, &draft, &theme);
        assert_eq!(text(&line), "  Press Ctrl-C again to exit");
        assert!(line.spans.iter().all(|s| s.style == theme.error_accent));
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
        assert_eq!(text(&line), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_styles_mode_in_accent_and_hint_muted() {
        let theme = UiTheme::default();
        let line = mode_line(
            "code",
            &ExitConfirmation::Disarmed,
            Instant::now(),
            &Arc::from(""),
            &theme,
        );
        assert_eq!(line.spans[0].content, "  ⏵⏵ code mode");
        assert_eq!(line.spans[0].style, theme.accent_bold);
        assert_eq!(line.spans[1].content, " (shift+tab to cycle)");
        assert_eq!(line.spans[1].style, theme.secondary);
    }
}
