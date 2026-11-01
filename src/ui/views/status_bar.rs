//! The Status Bar: the Model ID in force, the git branch and its diff.
//!
//! [`StatusBarProps`] carries the model and git state and builds the line; the Status Bar
//! Component selects the props and caches the line.

use crate::identity::Same;
use crate::ui::realm::types::{GitSnapshot, status_bar_line};
use crate::ui::theme::UiTheme;
use ratatui::text::Line;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusBarProps {
    /// The Model ID shown: a pending selection wins over the Session's model (see
    /// `Model::status_model`).
    pub model: String,
    pub git: Option<GitSnapshot>,
    pub theme: UiTheme,
}

impl Same for StatusBarProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

impl StatusBarProps {
    pub(crate) fn line(&self) -> Line<'static> {
        status_bar_line(&self.model, self.git.as_ref(), &self.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::types::DiffStat;

    fn props(model: &str, git: Option<GitSnapshot>) -> StatusBarProps {
        StatusBarProps {
            model: model.into(),
            git,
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
        let mut themed = base.clone();
        themed.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
