use crate::ui::theme::use_theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Widget;

/// An animated spinner indicator.
pub struct Spinner<'a> {
    pub label: &'a str,
    pub frame: usize,
}

impl<'a> Spinner<'a> {
    pub fn new(label: &'a str, frame: usize) -> Self {
        Self { label, frame }
    }

    fn char_for_frame(frame: usize) -> char {
        const FRAMES: [char; 4] = ['⠋', '⠙', '⠹', '⠸'];
        FRAMES[frame % FRAMES.len()]
    }
}

impl<'a> Widget for Spinner<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let theme = use_theme();
        let spinner_char = Self::char_for_frame(self.frame);
        let text = format!("{} {}", spinner_char, self.label);
        let line = Line::styled(text, theme.spinner);
        line.render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::init_test_theme;
    use ratatui::layout::Rect;

    #[test]
    fn spinner_frame_0_renders_correct_char() {
        assert_eq!(Spinner::char_for_frame(0), '⠋');
    }

    #[test]
    fn spinner_frame_1_renders_correct_char() {
        assert_eq!(Spinner::char_for_frame(1), '⠙');
    }

    #[test]
    fn spinner_frame_2_renders_correct_char() {
        assert_eq!(Spinner::char_for_frame(2), '⠹');
    }

    #[test]
    fn spinner_frame_3_renders_correct_char() {
        assert_eq!(Spinner::char_for_frame(3), '⠸');
    }

    #[test]
    fn spinner_frame_wraps_after_3() {
        assert_eq!(Spinner::char_for_frame(4), '⠋');
        assert_eq!(Spinner::char_for_frame(5), '⠙');
    }

    #[test]
    fn spinner_renders_without_panic() {
        init_test_theme();
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        let spinner = Spinner::new("loading...", 0);
        spinner.render(buf.area, &mut buf);
    }
}
