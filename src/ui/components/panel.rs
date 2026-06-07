use crate::ui::theme::use_theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, Widget};

/// A bordered panel with an optional title and theme-aware styling.
pub struct Panel<'a> {
    pub title: Option<&'a str>,
    pub content: ratatui::widgets::Paragraph<'a>,
}

impl<'a> Widget for Panel<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let theme = use_theme();
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_style(theme.panel_border);
        if let Some(title) = self.title {
            block = block.title(title).title_style(theme.primary_bold);
        }
        if let Some(bg) = theme.panel_bg {
            block = block.style(Style::default().bg(bg));
        }
        self.content.block(block).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::init_test_theme;
    use ratatui::layout::Rect;
    use ratatui::text::Text;
    use ratatui::widgets::Paragraph;

    #[test]
    fn panel_renders_without_panic() {
        init_test_theme();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 5));
        let panel = Panel {
            title: Some("Test"),
            content: Paragraph::new(Text::from("Hello")),
        };
        panel.render(buf.area, &mut buf);
    }

    #[test]
    fn panel_without_title_renders() {
        init_test_theme();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 5));
        let panel = Panel {
            title: None,
            content: Paragraph::new(Text::from("Hello")),
        };
        panel.render(buf.area, &mut buf);
    }
}
