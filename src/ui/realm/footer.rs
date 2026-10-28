//! Pure footer domain types and line builders: the Status Bar, the Mode Line
//! and the Exit Confirmation window. Nothing here does IO or reads the clock.

use std::time::{Duration, Instant};

use ratatui::text::{Line, Span};

use crate::ui::realm::text::SafeText;
use crate::ui::theme::UiTheme;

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
    pub(super) fn branch(name: &str, diff: Option<(u32, u32)>) -> Self {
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
/// second Ctrl-C quits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExitConfirmation {
    #[default]
    Disarmed,
    Armed {
        until: Instant,
    },
}

impl ExitConfirmation {
    pub fn arm(&mut self, now: Instant) {
        *self = Self::Armed {
            until: now + EXIT_CONFIRMATION_WINDOW,
        };
    }

    /// Close the window. Returns true if it was open.
    pub fn disarm(&mut self) -> bool {
        std::mem::replace(self, Self::Disarmed) != Self::Disarmed
    }

    pub fn is_armed(&self, now: Instant) -> bool {
        matches!(self, Self::Armed { until } if now < *until)
    }

    /// Disarm if the window has passed. Returns true only on the
    /// armed-to-disarmed transition.
    pub fn expire(&mut self, now: Instant) -> bool {
        match self {
            Self::Armed { until } if now >= *until => {
                *self = Self::Disarmed;
                true
            }
            _ => false,
        }
    }
}

pub fn status_bar_line(model: &str, git: Option<&GitSnapshot>, theme: &UiTheme) -> Line<'static> {
    let mut spans = vec![Span::styled(safe(model), theme.secondary)];
    if let Some(GitSnapshot::Branch { name, diff }) = git {
        spans.push(Span::styled(
            format!("  ⎇ {}", safe(name)),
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

#[cfg(test)]
pub fn mode_line(
    mode_id: &str,
    exit: &ExitConfirmation,
    now: Instant,
    theme: &UiTheme,
) -> Line<'static> {
    mode_line_armed(mode_id, exit.is_armed(now), theme)
}

/// The Mode Line when the caller already knows whether the exit window is open.
pub fn mode_line_armed(mode_id: &str, armed: bool, theme: &UiTheme) -> Line<'static> {
    let text = if armed {
        "Press Ctrl-C again to exit".to_string()
    } else {
        format!("{} mode (shift+tab to cycle)", safe(mode_id))
    };
    Line::from(Span::styled(text, theme.secondary))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut exit = ExitConfirmation::default();
        exit.arm(now);
        assert!(exit.is_armed(now));
        assert!(exit.is_armed(now + EXIT_CONFIRMATION_WINDOW - Duration::from_millis(1)));
    }

    #[test]
    fn not_armed_after_window() {
        let now = Instant::now();
        let mut exit = ExitConfirmation::default();
        exit.arm(now);
        assert!(!exit.is_armed(now + EXIT_CONFIRMATION_WINDOW));
    }

    #[test]
    fn disarmed_is_never_armed() {
        assert!(!ExitConfirmation::Disarmed.is_armed(Instant::now()));
    }

    #[test]
    fn expire_is_true_only_on_the_armed_to_disarmed_transition() {
        let now = Instant::now();
        let mut exit = ExitConfirmation::default();
        assert!(!exit.expire(now));

        exit.arm(now);
        assert!(!exit.expire(now + Duration::from_millis(100)));
        assert!(exit.is_armed(now + Duration::from_millis(100)));

        assert!(exit.expire(now + EXIT_CONFIRMATION_WINDOW));
        assert_eq!(exit, ExitConfirmation::Disarmed);
        assert!(!exit.expire(now + EXIT_CONFIRMATION_WINDOW));
    }

    #[test]
    fn disarm_clears_the_window() {
        let now = Instant::now();
        let mut exit = ExitConfirmation::default();
        exit.arm(now);
        let _ = exit.disarm();
        assert!(!exit.is_armed(now));
    }

    #[test]
    fn status_bar_shows_model_only_without_a_snapshot() {
        let line = status_bar_line("gpt-5", None, &UiTheme::default());
        assert_eq!(text(&line), "gpt-5");
    }

    #[test]
    fn status_bar_shows_branch_and_diff() {
        let git = GitSnapshot::branch("main", Some((3, 1)));
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "gpt-5  ⎇ main  (+3,-1)");
    }

    #[test]
    fn status_bar_clean_tree_shows_zero_diff() {
        let git = GitSnapshot::branch("main", Some((0, 0)));
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "gpt-5  ⎇ main  (+0,-0)");
    }

    #[test]
    fn status_bar_hides_git_segments_without_a_branch() {
        let git = GitSnapshot::NoBranch;
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "gpt-5");
    }

    #[test]
    fn status_bar_unborn_branch_shows_branch_only() {
        let git = GitSnapshot::branch("main", None);
        let line = status_bar_line("gpt-5", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "gpt-5  ⎇ main");
    }

    #[test]
    fn status_bar_sanitizes_untrusted_text() {
        let git = GitSnapshot::branch("ma\u{1b}[31min", None);
        let line = status_bar_line("gp\u{1b}[0mt", Some(&git), &UiTheme::default());
        assert_eq!(text(&line), "gpt  ⎇ main");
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
        assert_eq!(style_of("gpt-5"), theme.secondary);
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
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "plan mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_shows_exit_prompt_while_armed() {
        let now = Instant::now();
        let mut exit = ExitConfirmation::default();
        exit.arm(now);
        let line = mode_line("code", &exit, now, &UiTheme::default());
        assert_eq!(text(&line), "Press Ctrl-C again to exit");
    }

    #[test]
    fn mode_line_returns_to_the_mode_once_the_window_passes() {
        let now = Instant::now();
        let mut exit = ExitConfirmation::default();
        exit.arm(now);
        let line = mode_line(
            "code",
            &exit,
            now + EXIT_CONFIRMATION_WINDOW,
            &UiTheme::default(),
        );
        assert_eq!(text(&line), "code mode (shift+tab to cycle)");
    }

    #[test]
    fn mode_line_uses_the_secondary_style() {
        let theme = UiTheme::default();
        let line = mode_line("code", &ExitConfirmation::Disarmed, Instant::now(), &theme);
        assert!(line.spans.iter().all(|s| s.style == theme.secondary));
    }
}
