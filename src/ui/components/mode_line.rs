//! The Mode Line: the active mode, or the Exit Confirmation prompt while it is armed.
//!
//! [`ModeLineProps`] carries the mode, Exit Confirmation state, `yolo`, `auto_approval`, and
//! `theme`, and builds the line; the Mode Line Component selects the props and caches the line.

use crate::identity::same_by_eq;
use crate::ui::components::footer::{ModeLineKeys, mode_line_armed};
use crate::ui::components::theme::UiTheme;
use ratatui::text::Line;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModeLineProps {
    pub mode: String,
    /// The Exit Confirmation window is open at the time of the frame.
    pub exit_armed: bool,
    /// The keys the line names.
    pub keys: ModeLineKeys,
    /// Yolo Mode is on for the root Session: the line carries a `yolo` badge.
    pub yolo: bool,
    pub auto_approval: bool,
    pub theme: UiTheme,
}

same_by_eq!(ModeLineProps);

impl ModeLineProps {
    pub(crate) fn line(&self) -> Line<'static> {
        mode_line_armed(
            &self.mode,
            self.exit_armed,
            &self.keys,
            self.yolo,
            self.auto_approval,
            &self.theme,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Same;

    fn props(mode: &str, exit_armed: bool, auto_approval: bool) -> ModeLineProps {
        ModeLineProps {
            mode: mode.into(),
            exit_armed,
            keys: ModeLineKeys {
                exit: None,
                cycle: None,
            },
            yolo: false,
            auto_approval,
            theme: UiTheme::default(),
        }
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props("code", false, false);
        assert!(base.same(&props("code", false, false)));
        assert!(!base.same(&props("plan", false, false)));
        assert!(!base.same(&props("code", true, false)));
        assert!(!base.same(&props("code", false, true)));
        let mut yolo = base.clone();
        yolo.yolo = true;
        assert!(!base.same(&yolo));
        let mut rebound = base.clone();
        rebound.keys.cycle = Some("ctrl+y".into());
        assert!(!base.same(&rebound));
        let mut themed = base.clone();
        themed.theme = crate::ui::components::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
