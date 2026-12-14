//! The Status Bar: the Model ID in force, the git branch and its diff.
//!
//! [`StatusBarProps`] carries the model, git state and Session usage and builds the line; the Status Bar
//! Component selects the props and caches the line.

use crate::agent::types::SessionUsage;
use crate::identity::same_by_eq;
use crate::ui::theme::UiTheme;
use crate::ui::views::footer::{GitSnapshot, status_bar_line};
use ratatui::text::Line;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusBarProps {
    /// The Model ID shown: a pending selection wins over the Session's model.
    pub model: String,
    pub git: Option<GitSnapshot>,
    pub usage: SessionUsage,
    /// Yolo Mode is on for the root Session: the line carries a `yolo` badge.
    pub yolo: bool,
    pub theme: UiTheme,
}

same_by_eq!(StatusBarProps);

impl StatusBarProps {
    /// The line for a row `width` cells wide.
    pub(crate) fn line(&self, width: u16) -> Line<'static> {
        status_bar_line(
            &self.model,
            self.git.as_ref(),
            &self.usage,
            self.yolo,
            &self.theme,
            width,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_snapshot::DiffStat;
    use crate::identity::Same;

    fn props(model: &str, git: Option<GitSnapshot>) -> StatusBarProps {
        StatusBarProps {
            model: model.into(),
            git,
            usage: SessionUsage::default(),
            yolo: false,
            theme: UiTheme::default(),
        }
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props("gpt-5", None);
        assert!(base.same(&props("gpt-5", None)));
        assert!(!base.same(&props("gpt-6", None)));
        assert!(!base.same(&props("gpt-5", Some(GitSnapshot::NoBranch))));
        let diff = |insertions| GitSnapshot::Branch {
            name: "main".into(),
            diff: Some(DiffStat {
                insertions,
                deletions: 0,
            }),
        };
        assert!(!props("gpt-5", Some(diff(1))).same(&props("gpt-5", Some(diff(2)))));
        let mut used = base.clone();
        used.usage.tokens.input = 1;
        assert!(!base.same(&used));
        let mut yolo = base.clone();
        yolo.yolo = true;
        assert!(!base.same(&yolo));
        let mut themed = base.clone();
        themed.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
