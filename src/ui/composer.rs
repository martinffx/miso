use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tracing::trace;
use unicode_segmentation::UnicodeSegmentation;

/// The composer holds the user's text input buffer, cursor position,
/// and kill ring (clipboard for killed text).
#[derive(Debug, Default)]
pub struct Composer {
    pub buffer: String,
    pub cursor: (usize, usize), // (line, column) in graphemes
    pub kill_ring: Vec<String>,
}

impl Composer {
    /// Update cursor position to end of buffer, using grapheme-aware counting.
    pub fn sync_cursor_to_end(&mut self) {
        let line = self.buffer.chars().filter(|&c| c == '\n').count();
        let column = self
            .buffer
            .rfind('\n')
            .map(|i| self.buffer[i + 1..].graphemes(true).count())
            .unwrap_or(self.buffer.graphemes(true).count());
        self.cursor = (line, column);
    }

    /// Insert text at the current cursor position.
    pub fn insert(&mut self, text: &str) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        self.buffer.insert_str(offset, text);
        let lines_inserted = text.chars().filter(|&c| c == '\n').count();
        if lines_inserted == 0 {
            self.cursor.1 += text.graphemes(true).count();
        } else {
            let last_line = text.split('\n').next_back().unwrap_or("");
            self.cursor.0 += lines_inserted;
            self.cursor.1 = last_line.graphemes(true).count();
        }
    }

    /// Delete the grapheme at the current cursor position.
    pub fn delete_char(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        if offset >= self.buffer.len() {
            return;
        }
        let mut end_offset = offset;
        if let Some(grapheme) = self.buffer[offset..].graphemes(true).next() {
            end_offset += grapheme.len();
        }
        self.buffer.replace_range(offset..end_offset, "");
    }

    /// Delete the grapheme before the current cursor position.
    pub fn backspace(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        if offset == 0 {
            return;
        }
        let mut prev_offset = 0;
        let mut current_offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            current_offset += grapheme.len();
            if current_offset == offset {
                self.buffer.replace_range(prev_offset..offset, "");
                self.cursor = self.byte_offset_to_cursor(prev_offset);
                return;
            }
            prev_offset = current_offset;
        }
    }

    /// Move cursor forward one grapheme.
    pub fn move_char_forward(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        let mut current_offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            current_offset += grapheme.len();
            if current_offset > offset {
                self.cursor = self.byte_offset_to_cursor(current_offset);
                return;
            }
        }
    }

    /// Move cursor backward one grapheme.
    pub fn move_char_backward(&mut self) {
        if self.cursor == (0, 0) {
            return;
        }
        let offset = self.cursor_to_byte_offset(self.cursor);
        let mut prev_offset = 0;
        let mut current_offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            current_offset += grapheme.len();
            if current_offset == offset {
                self.cursor = self.byte_offset_to_cursor(prev_offset);
                return;
            }
            prev_offset = current_offset;
        }
    }

    /// Move cursor to the start of the current line.
    pub fn move_line_start(&mut self) {
        self.cursor.1 = 0;
    }

    /// Move cursor to the end of the current line.
    pub fn move_line_end(&mut self) {
        let line_text = self.get_line_text(self.cursor.0);
        self.cursor.1 = line_text.graphemes(true).count();
    }

    /// Move cursor up one line, preserving column (clamped to line length).
    pub fn move_line_up(&mut self) {
        if self.cursor.0 == 0 {
            return;
        }
        let new_line = self.cursor.0 - 1;
        let line_text = self.get_line_text(new_line);
        let line_len = line_text.graphemes(true).count();
        self.cursor = (new_line, self.cursor.1.min(line_len));
    }

    /// Move cursor down one line, preserving column (clamped to line length).
    pub fn move_line_down(&mut self) {
        let total_lines = self.buffer.chars().filter(|&c| c == '\n').count();
        if self.cursor.0 >= total_lines {
            return;
        }
        let new_line = self.cursor.0 + 1;
        let line_text = self.get_line_text(new_line);
        let line_len = line_text.graphemes(true).count();
        self.cursor = (new_line, self.cursor.1.min(line_len));
    }

    /// Move cursor forward to the start of the next word.
    pub fn move_word_forward(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        let remaining = &self.buffer[offset..];
        let mut byte_idx = offset;

        // Skip non-word chars
        let mut found_word = false;
        for grapheme in remaining.graphemes(true) {
            if grapheme.chars().any(is_word_char) {
                found_word = true;
                break;
            }
            byte_idx += grapheme.len();
        }

        // Skip word chars
        if found_word {
            for grapheme in self.buffer[byte_idx..].graphemes(true) {
                if !grapheme.chars().any(is_word_char) {
                    break;
                }
                byte_idx += grapheme.len();
            }
        }

        self.cursor = self.byte_offset_to_cursor(byte_idx);
    }

    /// Move cursor backward to the start of the previous word.
    pub fn move_word_backward(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        if offset == 0 {
            return;
        }

        let prefix = &self.buffer[..offset];
        let graphemes: Vec<&str> = prefix.graphemes(true).collect();
        let mut byte_idx = offset;
        let mut idx = graphemes.len();

        // Skip non-word chars backward, then the first word char we hit
        while idx > 0 {
            idx -= 1;
            byte_idx -= graphemes[idx].len();
            if graphemes[idx].chars().any(is_word_char) {
                break;
            }
        }

        // Skip word chars backward
        while idx > 0 {
            idx -= 1;
            if !graphemes[idx].chars().any(is_word_char) {
                break;
            }
            byte_idx -= graphemes[idx].len();
        }

        self.cursor = self.byte_offset_to_cursor(byte_idx);
    }

    /// Kill from cursor to end of line.
    pub fn kill_line(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        let line_text = self.get_line_text(self.cursor.0);
        let line_offset = self.get_line_byte_offset(self.cursor.0);
        let line_end_offset = line_offset + line_text.len();

        if offset < line_end_offset {
            let killed = self.buffer[offset..line_end_offset].to_string();
            self.kill_ring.push(killed);
            self.buffer.replace_range(offset..line_end_offset, "");
        } else if offset < self.buffer.len() {
            // At end of line: kill the newline
            let mut end_offset = offset;
            if let Some(grapheme) = self.buffer[offset..].graphemes(true).next() {
                end_offset += grapheme.len();
            }
            let killed = self.buffer[offset..end_offset].to_string();
            self.kill_ring.push(killed);
            self.buffer.replace_range(offset..end_offset, "");
        }
    }

    /// Kill from start of line to cursor.
    pub fn kill_line_backward(&mut self) {
        let offset = self.cursor_to_byte_offset(self.cursor);
        let line_offset = self.get_line_byte_offset(self.cursor.0);

        if offset > line_offset {
            let killed = self.buffer[line_offset..offset].to_string();
            self.kill_ring.push(killed);
            self.buffer.replace_range(line_offset..offset, "");
            self.cursor = self.byte_offset_to_cursor(line_offset);
        }
    }

    /// Kill from cursor to end of word.
    pub fn kill_word_forward(&mut self) {
        let start_offset = self.cursor_to_byte_offset(self.cursor);
        let remaining = &self.buffer[start_offset..];
        let mut byte_idx = start_offset;

        // Skip non-word chars
        let mut found_word = false;
        for grapheme in remaining.graphemes(true) {
            if grapheme.chars().any(is_word_char) {
                found_word = true;
                break;
            }
            byte_idx += grapheme.len();
        }

        // Skip word chars
        if found_word {
            for grapheme in self.buffer[byte_idx..].graphemes(true) {
                if !grapheme.chars().any(is_word_char) {
                    break;
                }
                byte_idx += grapheme.len();
            }
        }

        if byte_idx > start_offset {
            let killed = self.buffer[start_offset..byte_idx].to_string();
            self.kill_ring.push(killed);
            self.buffer.replace_range(start_offset..byte_idx, "");
        }
    }

    /// Kill from start of word to cursor.
    pub fn kill_word_backward(&mut self) {
        let end_offset = self.cursor_to_byte_offset(self.cursor);
        if end_offset == 0 {
            return;
        }

        let prefix = &self.buffer[..end_offset];
        let graphemes: Vec<&str> = prefix.graphemes(true).collect();
        let mut byte_idx = end_offset;
        let mut idx = graphemes.len();

        // Skip non-word chars backward, then the first word char we hit
        while idx > 0 {
            idx -= 1;
            byte_idx -= graphemes[idx].len();
            if graphemes[idx].chars().any(is_word_char) {
                break;
            }
        }

        // Skip word chars backward
        while idx > 0 {
            idx -= 1;
            if !graphemes[idx].chars().any(is_word_char) {
                break;
            }
            byte_idx -= graphemes[idx].len();
        }

        if byte_idx < end_offset {
            let killed = self.buffer[byte_idx..end_offset].to_string();
            self.kill_ring.push(killed);
            self.buffer.replace_range(byte_idx..end_offset, "");
            self.cursor = self.byte_offset_to_cursor(byte_idx);
        }
    }

    /// Yank (paste) the last killed text at cursor.
    pub fn yank(&mut self) {
        if let Some(text) = self.kill_ring.last().cloned() {
            self.insert(&text);
        }
    }

    /// Handle a key event, updating the buffer and cursor.
    pub fn handle_key(&mut self, key: KeyEvent) {
        trace!(
            buffer_len = self.buffer.len(),
            cursor = ?self.cursor,
            lines = self.buffer.chars().filter(|&c| c == '\n').count() + 1,
            "composer key before"
        );

        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_alt = key.modifiers.contains(KeyModifiers::ALT);

        match key.code {
            // Navigation: character (arrows always, ctrl+b/f)
            KeyCode::Left => self.move_char_backward(),
            KeyCode::Right => self.move_char_forward(),
            KeyCode::Char('b') | KeyCode::Char('B') if is_ctrl => self.move_char_backward(),
            KeyCode::Char('f') | KeyCode::Char('F') if is_ctrl => self.move_char_forward(),

            // Navigation: line (arrows always, ctrl+p/n/a/e)
            KeyCode::Up => self.move_line_up(),
            KeyCode::Down => self.move_line_down(),
            KeyCode::Home => self.move_line_start(),
            KeyCode::End => self.move_line_end(),
            KeyCode::Char('p') | KeyCode::Char('P') if is_ctrl => self.move_line_up(),
            KeyCode::Char('n') | KeyCode::Char('N') if is_ctrl => self.move_line_down(),
            KeyCode::Char('a') | KeyCode::Char('A') if is_ctrl => self.move_line_start(),
            KeyCode::Char('e') | KeyCode::Char('E') if is_ctrl => self.move_line_end(),

            // Navigation: word
            KeyCode::Char('b') | KeyCode::Char('B') if is_alt => self.move_word_backward(),
            KeyCode::Char('f') | KeyCode::Char('F') if is_alt => self.move_word_forward(),

            // Deletion
            KeyCode::Backspace if is_alt => self.kill_word_backward(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete_char(),
            KeyCode::Char('d') | KeyCode::Char('D') if is_ctrl => self.delete_char(),
            KeyCode::Char('k') | KeyCode::Char('K') if is_ctrl => self.kill_line(),
            KeyCode::Char('u') | KeyCode::Char('U') if is_ctrl => self.kill_line_backward(),
            KeyCode::Char('w') | KeyCode::Char('W') if is_ctrl => self.kill_word_backward(),
            KeyCode::Char('d') | KeyCode::Char('D') if is_alt => self.kill_word_forward(),

            // Yank
            KeyCode::Char('y') | KeyCode::Char('Y') if is_ctrl => self.yank(),

            // Select all (placeholder)
            KeyCode::Char('a') | KeyCode::Char('A') if is_ctrl => {}

            // Regular character insertion
            KeyCode::Char(c)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                self.insert(&c.to_string());
            }

            _ => {}
        }

        trace!(
            buffer_len = self.buffer.len(),
            cursor = ?self.cursor,
            lines = self.buffer.chars().filter(|&c| c == '\n').count() + 1,
            "composer key after"
        );
    }

    // --- Private helpers ---

    fn cursor_to_byte_offset(&self, cursor: (usize, usize)) -> usize {
        let mut line = 0;
        let mut col = 0;
        let mut offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            if line == cursor.0 && col == cursor.1 {
                return offset;
            }
            if grapheme == "\n" {
                if line == cursor.0 {
                    return offset;
                }
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
            offset += grapheme.len();
        }
        offset
    }

    fn byte_offset_to_cursor(&self, byte_offset: usize) -> (usize, usize) {
        let mut line = 0;
        let mut col = 0;
        let mut offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            if offset >= byte_offset {
                break;
            }
            if grapheme == "\n" {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
            offset += grapheme.len();
        }
        (line, col)
    }

    fn get_line_text(&self, line_idx: usize) -> &str {
        let lines: Vec<&str> = self.buffer.split('\n').collect();
        lines.get(line_idx).copied().unwrap_or("")
    }

    fn get_line_byte_offset(&self, line_idx: usize) -> usize {
        let mut line = 0;
        let mut offset = 0;
        for grapheme in self.buffer.graphemes(true) {
            if line == line_idx {
                return offset;
            }
            if grapheme == "\n" {
                line += 1;
            }
            offset += grapheme.len();
        }
        offset
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composer_with(buffer: &str, cursor: (usize, usize)) -> Composer {
        Composer {
            buffer: buffer.to_string(),
            cursor,
            ..Default::default()
        }
    }

    #[test]
    fn insert_at_end() {
        let mut c = Composer::default();
        c.insert("hello");
        assert_eq!(c.buffer, "hello");
        assert_eq!(c.cursor, (0, 5));
    }

    #[test]
    fn insert_multiline() {
        let mut c = Composer::default();
        c.insert("hello\nworld");
        assert_eq!(c.buffer, "hello\nworld");
        assert_eq!(c.cursor, (1, 5));
    }

    #[test]
    fn insert_at_cursor() {
        let mut c = composer_with("hello", (0, 2));
        c.insert("X");
        assert_eq!(c.buffer, "heXllo");
        assert_eq!(c.cursor, (0, 3));
    }

    #[test]
    fn backspace_removes_char() {
        let mut c = composer_with("ab", (0, 0));
        c.sync_cursor_to_end();
        c.backspace();
        assert_eq!(c.buffer, "a");
        assert_eq!(c.cursor, (0, 1));
    }

    #[test]
    fn backspace_on_empty_is_noop() {
        let mut c = Composer::default();
        c.backspace();
        assert_eq!(c.buffer, "");
        assert_eq!(c.cursor, (0, 0));
    }

    #[test]
    fn delete_removes_char() {
        let mut c = composer_with("hello", (0, 2));
        c.delete_char();
        assert_eq!(c.buffer, "helo");
        assert_eq!(c.cursor, (0, 2));
    }

    #[test]
    fn move_char_forward_and_backward() {
        let mut c = composer_with("ab", (0, 0));
        c.move_char_forward();
        assert_eq!(c.cursor, (0, 1));
        c.move_char_backward();
        assert_eq!(c.cursor, (0, 0));
    }

    #[test]
    fn move_line_start_end() {
        let mut c = composer_with("hello", (0, 0));
        c.sync_cursor_to_end();
        c.move_line_start();
        assert_eq!(c.cursor, (0, 0));
        c.move_line_end();
        assert_eq!(c.cursor, (0, 5));
    }

    #[test]
    fn move_line_up_down() {
        let mut c = composer_with("hello\nworld", (0, 5));
        c.move_line_down();
        assert_eq!(c.cursor, (1, 5));
        c.move_line_up();
        assert_eq!(c.cursor, (0, 5));
    }

    #[test]
    fn move_word_forward() {
        let mut c = composer_with("hello world", (0, 0));
        c.move_word_forward();
        assert_eq!(c.cursor, (0, 5));
    }

    #[test]
    fn move_word_backward() {
        let mut c = composer_with("hello world", (0, 0));
        c.sync_cursor_to_end();
        c.move_word_backward();
        assert_eq!(c.cursor, (0, 6));
    }

    #[test]
    fn kill_line_forward() {
        let mut c = composer_with("hello world", (0, 6));
        c.kill_line();
        assert_eq!(c.buffer, "hello ");
        assert_eq!(c.cursor, (0, 6));
        assert_eq!(c.kill_ring.last().unwrap(), "world");
    }

    #[test]
    fn kill_line_backward() {
        let mut c = composer_with("hello world", (0, 0));
        c.sync_cursor_to_end();
        c.kill_line_backward();
        assert_eq!(c.buffer, "");
        assert_eq!(c.cursor, (0, 0));
        assert_eq!(c.kill_ring.last().unwrap(), "hello world");
    }

    #[test]
    fn kill_word_forward_test() {
        let mut c = composer_with("hello world", (0, 0));
        c.kill_word_forward();
        assert_eq!(c.buffer, " world");
        assert_eq!(c.cursor, (0, 0));
        assert_eq!(c.kill_ring.last().unwrap(), "hello");
    }

    #[test]
    fn kill_word_backward_test() {
        let mut c = composer_with("hello world", (0, 0));
        c.sync_cursor_to_end();
        c.kill_word_backward();
        assert_eq!(c.buffer, "hello ");
        assert_eq!(c.cursor, (0, 6));
        assert_eq!(c.kill_ring.last().unwrap(), "world");
    }

    #[test]
    fn yank_restores_killed_text() {
        let mut c = composer_with("hello world", (0, 0));
        c.sync_cursor_to_end();
        c.kill_line_backward();
        assert_eq!(c.buffer, "");
        c.yank();
        assert_eq!(c.buffer, "hello world");
    }

    #[test]
    fn grapheme_aware_cursor() {
        let mut c = composer_with("héllo", (0, 0));
        c.sync_cursor_to_end();
        assert_eq!(c.cursor, (0, 5)); // 5 graphemes, not 6 bytes
    }

    #[test]
    fn backspace_across_newline() {
        let mut c = composer_with("hello\nworld", (1, 0));
        c.backspace();
        assert_eq!(c.buffer, "helloworld");
        assert_eq!(c.cursor, (0, 5));
    }

    #[test]
    fn newline_insertion() {
        let mut c = composer_with("hello", (0, 0));
        c.sync_cursor_to_end();
        c.insert("\n");
        assert_eq!(c.buffer, "hello\n");
        assert_eq!(c.cursor, (1, 0));
    }
}
