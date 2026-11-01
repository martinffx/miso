//! The Mode Line: the active mode, or the Exit Confirmation prompt while it is armed.
//!
//! [`ModeLineProps`] carries the mode and whether the exit confirmation is armed and builds the
//! line; the Mode Line Component selects the props and caches the line.

use crate::identity::Same;
use crate::ui::realm::types::mode_line_armed;
use crate::ui::theme::UiTheme;
use ratatui::text::Line;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModeLineProps {
    pub mode: String,
    /// The Exit Confirmation window is open at the time of the frame.
    pub exit_armed: bool,
    pub theme: UiTheme,
}

impl Same for ModeLineProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

impl ModeLineProps {
    pub(crate) fn line(&self) -> Line<'static> {
        mode_line_armed(&self.mode, self.exit_armed, &self.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(mode: &str, exit_armed: bool) -> ModeLineProps {
        ModeLineProps {
            mode: mode.into(),
            exit_armed,
            theme: UiTheme::default(),
        }
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props("code", false);
        assert!(base.same(&props("code", false)));
        assert!(!base.same(&props("plan", false)));
        assert!(!base.same(&props("code", true)));
        let mut themed = base.clone();
        themed.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
