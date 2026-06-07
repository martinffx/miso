use crate::ui::theme::use_theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Widget;

/// A colored status badge label.
pub struct Badge<'a> {
    pub label: &'a str,
    pub style: Style,
}

impl<'a> Badge<'a> {
    pub fn idle(label: &'a str) -> Self {
        Self {
            label,
            style: use_theme().badge_idle,
        }
    }

    pub fn streaming(label: &'a str) -> Self {
        Self {
            label,
            style: use_theme().badge_streaming,
        }
    }

    pub fn error(label: &'a str) -> Self {
        Self {
            label,
            style: use_theme().badge_error,
        }
    }
}

impl<'a> Widget for Badge<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let line = Line::styled(self.label, self.style);
        line.render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::init_test_theme;
    use crate::ui::theme::{default_theme, init_theme, use_theme};
    use ratatui::layout::Rect;

    #[test]
    fn badge_idle_uses_correct_style() {
        init_theme(default_theme());
        let badge = Badge::idle("idle");
        assert_eq!(badge.style, use_theme().badge_idle);
    }

    #[test]
    fn badge_streaming_uses_correct_style() {
        init_theme(default_theme());
        let badge = Badge::streaming("streaming");
        assert_eq!(badge.style, use_theme().badge_streaming);
    }

    #[test]
    fn badge_error_uses_correct_style() {
        init_theme(default_theme());
        let badge = Badge::error("error");
        assert_eq!(badge.style, use_theme().badge_error);
    }

    #[test]
    fn badge_renders_without_panic() {
        init_test_theme();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        let badge = Badge::idle("test");
        badge.render(buf.area, &mut buf);
    }
}
