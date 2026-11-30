//! Pure footer domain types and line builders: the Status Bar, the Mode Line
//! and the Exit Confirmation window. Nothing here does IO or reads the clock.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::text::{Line, Span};

use crate::ui::theme::UiTheme;
use crate::ui::views::text::SafeText;

pub const EXIT_CONFIRMATION_WINDOW: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStat {
    pub insertions: u32,
    pub deletions: u32,
}

/// Parse the output of `git diff --shortstat`. Empty output is no change.
pub fn parse_shortstat(output: &str) -> DiffStat {
    let mut stat = DiffStat::default();
    for part in output.split(',') {
        let mut words = part.split_whitespace();
        let (Some(count), Some(label)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(count) = count.parse::<u32>() else {
            continue;
        };
        if label.starts_with("insertion") {
            stat.insertions = count;
        } else if label.starts_with("deletion") {
            stat.deletions = count;
        }
    }
    stat
}

/// Branch and diff read by one probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitSnapshot {
    /// Detached HEAD or no repository: both git segments are hidden.
    NoBranch,
    /// On a branch. `diff: None` is an unborn branch, which has no `HEAD` to diff.
    Branch {
        name: String,
        diff: Option<DiffStat>,
    },
}

#[cfg(test)]
impl GitSnapshot {
    /// A `Branch` snapshot from plain numbers, for tests.
    pub(crate) fn branch(name: &str, diff: Option<(u32, u32)>) -> Self {
        Self::Branch {
            name: name.to_string(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }
}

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

pub fn status_bar_line(model: &str, git: Option<&GitSnapshot>, theme: &UiTheme) -> Line<'static> {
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
    Line::from(spans)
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
    fn shortstat_with_insertions_and_deletions() {
        let stat = parse_shortstat(" 3 files changed, 12 insertions(+), 4 deletions(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (12, 4));
    }

    #[test]
    fn shortstat_with_insertions_only() {
        let stat = parse_shortstat(" 1 file changed, 5 insertions(+)\n");
        assert_eq!((stat.insertions, stat.deletions), (5, 0));
    }

    #[test]
    fn shortstat_with_deletions_only() {
        let stat = parse_shortstat(" 2 files changed, 7 deletions(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (0, 7));
    }

    #[test]
    fn shortstat_empty_output_is_default() {
        assert_eq!(parse_shortstat(""), DiffStat::default());
        assert_eq!(parse_shortstat("\n"), DiffStat::default());
    }

    #[test]
    fn shortstat_singular_forms() {
        let stat = parse_shortstat(" 1 file changed, 1 insertion(+), 1 deletion(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (1, 1));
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
        let line = status_bar_line("gpt-5", None, &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5");
    }

    #[test]
    fn status_bar_shows_branch_and_diff() {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main  (+3,-1)");
    }

    #[test]
    fn status_bar_clean_tree_shows_zero_diff() {
        let git = GitSnapshot::branch("main", Some((0, 0)));
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main  (+0,-0)");
    }

    #[test]
    fn status_bar_hides_git_segments_without_a_branch() {
        let git = GitSnapshot::NoBranch;
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5");
    }

    #[test]
    fn status_bar_unborn_branch_shows_branch_only() {
        let git = GitSnapshot::branch("main", None);
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt-5   ⎇ main");
    }

    #[test]
    fn status_bar_sanitizes_untrusted_text() {
        let git = GitSnapshot::branch("ma\u{1b}[31min", None);
        let line = status_bar_line("gp\u{1b}[0mt", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "  Model: gpt   ⎇ main");
    }

    #[test]
    fn status_bar_styles_land_on_the_expected_spans() {
        let theme = UiTheme::default();
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line("gpt-5", Some(&git), &theme);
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
