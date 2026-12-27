//! The follow control: the row under the Transcript in Fullscreen Mode, blank while the view
//! follows the output.

use crate::ui::components::theme::UiTheme;
use ratatui::text::Line;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowControl {
    Following,
    /// The view is held and nothing has arrived since.
    BackToBottom,
    /// Output arrived since the view was held.
    NewActivity,
}

impl FollowControl {
    pub(crate) fn line(self, theme: &UiTheme) -> Line<'static> {
        let words = match self {
            Self::Following => return Line::default(),
            Self::BackToBottom => "↓ Back to bottom",
            Self::NewActivity => "New activity",
        };
        Line::styled(words, theme.accent_bold).centered()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::theme::default_theme;

    #[test]
    fn says_nothing_while_following_and_takes_its_look_from_the_theme() {
        let theme = default_theme();
        let words = |control: FollowControl| control.line(&theme).to_string();

        assert_eq!(words(FollowControl::Following), "");
        assert_eq!(words(FollowControl::BackToBottom), "↓ Back to bottom");
        assert_eq!(words(FollowControl::NewActivity), "New activity");
        assert_eq!(
            FollowControl::NewActivity.line(&theme).style,
            theme.accent_bold
        );
    }
}
