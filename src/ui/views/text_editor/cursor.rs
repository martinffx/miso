//! Reading and placing the text editor's cursor.
//!
//! The widget's cursor is a (row, column) pair of logical lines; the editor and its callers
//! speak in char offsets into the whole text.

use super::{TextEditor, input_fits};

impl TextEditor {
    /// The cursor's char offset into the text.
    pub(crate) fn cursor(&self) -> usize {
        let (row, col) = self.widget.cursor();
        let before: usize = self.widget.lines()[..row]
            .iter()
            .map(|line| line.chars().count() + 1)
            .sum();
        before + col
    }

    /// Replaces the text for a writer other than the user's keys (the Composer following its
    /// store, a prompt loading a note). The cursor lands at char offset `cursor`. Text over the
    /// input limit is kept but flagged: it can shrink, not grow.
    pub(crate) fn set_text(&mut self, text: &str, cursor: usize) {
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        let mut remaining = cursor.min(text.chars().count());
        let mut place = (0, 0);
        for (row, line) in lines.iter().enumerate() {
            let len = line.chars().count();
            place = (row, remaining.min(len));
            if remaining <= len {
                break;
            }
            remaining -= len + 1;
        }
        self.widget.set_lines(lines, place);
        self.limit_error = !input_fits(text);
    }

    pub(crate) fn is_at_start(&self) -> bool {
        self.cursor() == 0 && !self.text().contains('\n')
    }

    pub(crate) fn is_at_word_start(&self) -> bool {
        let (row, col) = self.widget.cursor();
        col == 0
            || self.widget.lines()[row]
                .chars()
                .nth(col - 1)
                .is_some_and(char::is_whitespace)
    }
}
