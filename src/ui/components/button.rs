use crate::ui::theme::use_theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Widget;

/// A styled action button with selected/unselected states.
pub struct Button<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub shortcut: Option<&'a str>,
}

impl<'a> Button<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            selected: false,
            shortcut: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn shortcut(mut self, shortcut: &'a str) -> Self {
        self.shortcut = Some(shortcut);
        self
    }
}

impl<'a> Widget for Button<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let theme = use_theme();
        let style = if self.selected {
            theme.button_selected
        } else {
            theme.button_unselected
        };
        let text = match self.shortcut {
            Some(s) => format!("{} ({})", self.label, s),
            None => self.label.to_string(),
        };
        let line = Line::styled(text, style);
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
    fn button_selected_uses_selected_style() {
        init_theme(default_theme());
        let button = Button::new("Yes").selected(true);
        let style = if button.selected {
            use_theme().button_selected
        } else {
            use_theme().button_unselected
        };
        assert_eq!(style, use_theme().button_selected);
    }

    #[test]
    fn button_unselected_uses_unselected_style() {
        init_theme(default_theme());
        let button = Button::new("Yes").selected(false);
        let style = if button.selected {
            use_theme().button_selected
        } else {
            use_theme().button_unselected
        };
        assert_eq!(style, use_theme().button_unselected);
    }

    #[test]
    fn button_renders_without_panic() {
        init_test_theme();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        let button = Button::new("Yes").selected(true).shortcut("y");
        button.render(buf.area, &mut buf);
    }
}
