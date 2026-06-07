use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::{
    Composer, Decision, State, StatusLine, StatusMode, StreamBuf, ToolCall, ToolOutput, Turn,
    TurnSource,
};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::text::Line;
use std::time::{Duration, Instant};
use tracing::trace;
use unicode_segmentation::UnicodeSegmentation;

fn should_auto_approve(_call: &ToolCall) -> bool {
    // Default: all tools require manual approval.
    // The agent layer can override this policy in a future spec.
    false
}

/// Commit all completed lines from the stream buffer to scrollback.
/// Returns the lines to insert, or None if nothing to commit.
/// Updates `committed_len` to exclude the committed portion.
fn commit_stream_to_history(stream: &mut StreamBuf) -> Option<Vec<Line<'static>>> {
    let uncommitted = &stream.raw[stream.committed_len..];
    let pos = uncommitted.rfind('\n')?;
    // Everything before the last newline is now stable; split preserves empty lines.
    let lines_text = &uncommitted[..pos];
    let lines: Vec<Line<'static>> = lines_text
        .split('\n')
        .map(|line| Line::from(line.to_string()))
        .collect();
    stream.committed_len += pos + 1;
    if lines.is_empty() { None } else { Some(lines) }
}

/// Drain any remaining uncommitted text from the stream as a final history entry.
fn drain_stream_to_history(stream: &mut StreamBuf) -> Option<Vec<Line<'static>>> {
    let remaining = &stream.raw[stream.committed_len..];
    if remaining.is_empty() {
        return None;
    }
    let lines: Vec<Line<'static>> = remaining
        .split('\n')
        .map(|line| Line::from(line.to_string()))
        .collect();
    stream.committed_len = stream.raw.len();
    Some(lines)
}

/// Update cursor position to end of buffer, using grapheme-aware counting.
#[allow(dead_code)]
fn sync_cursor_to_end(composer: &mut Composer) {
    let line = composer.buffer.chars().filter(|&c| c == '\n').count();
    let column = composer
        .buffer
        .rfind('\n')
        .map(|i| composer.buffer[i + 1..].graphemes(true).count())
        .unwrap_or(composer.buffer.graphemes(true).count());
    composer.cursor = (line, column);
}

/// Convert cursor (line, column) to byte offset in buffer.
fn cursor_to_byte_offset(buffer: &str, cursor: (usize, usize)) -> usize {
    let mut line = 0;
    let mut col = 0;
    let mut offset = 0;
    for grapheme in buffer.graphemes(true) {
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

/// Convert byte offset to cursor (line, column).
fn byte_offset_to_cursor(buffer: &str, byte_offset: usize) -> (usize, usize) {
    let mut line = 0;
    let mut col = 0;
    let mut offset = 0;
    for grapheme in buffer.graphemes(true) {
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

/// Get the text of a specific line (without the trailing newline).
fn get_line_text(buffer: &str, line_idx: usize) -> &str {
    let lines: Vec<&str> = buffer.split('\n').collect();
    lines.get(line_idx).copied().unwrap_or("")
}

/// Get the byte offset of the start of a specific line.
fn get_line_byte_offset(buffer: &str, line_idx: usize) -> usize {
    let mut line = 0;
    let mut offset = 0;
    for grapheme in buffer.graphemes(true) {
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

/// Insert text at the current cursor position.
fn insert_at_cursor(composer: &mut Composer, text: &str) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    composer.buffer.insert_str(offset, text);
    let lines_inserted = text.chars().filter(|&c| c == '\n').count();
    if lines_inserted == 0 {
        composer.cursor.1 += text.graphemes(true).count();
    } else {
        let last_line = text.split('\n').last().unwrap_or("");
        composer.cursor.0 += lines_inserted;
        composer.cursor.1 = last_line.graphemes(true).count();
    }
}

/// Delete the grapheme at the current cursor position.
fn delete_char_at_cursor(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    if offset >= composer.buffer.len() {
        return;
    }
    let mut end_offset = offset;
    for grapheme in composer.buffer[offset..].graphemes(true) {
        end_offset += grapheme.len();
        break;
    }
    composer.buffer.replace_range(offset..end_offset, "");
}

/// Delete the grapheme before the current cursor position.
fn backspace_at_cursor(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    if offset == 0 {
        return;
    }
    let mut prev_offset = 0;
    let mut current_offset = 0;
    for grapheme in composer.buffer.graphemes(true) {
        current_offset += grapheme.len();
        if current_offset == offset {
            composer.buffer.replace_range(prev_offset..offset, "");
            composer.cursor = byte_offset_to_cursor(&composer.buffer, prev_offset);
            return;
        }
        prev_offset = current_offset;
    }
}

/// Move cursor forward one grapheme.
fn move_cursor_char_forward(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let mut current_offset = 0;
    for grapheme in composer.buffer.graphemes(true) {
        current_offset += grapheme.len();
        if current_offset > offset {
            composer.cursor = byte_offset_to_cursor(&composer.buffer, current_offset);
            return;
        }
    }
}

/// Move cursor backward one grapheme.
fn move_cursor_char_backward(composer: &mut Composer) {
    if composer.cursor == (0, 0) {
        return;
    }
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let mut prev_offset = 0;
    let mut current_offset = 0;
    for grapheme in composer.buffer.graphemes(true) {
        current_offset += grapheme.len();
        if current_offset == offset {
            composer.cursor = byte_offset_to_cursor(&composer.buffer, prev_offset);
            return;
        }
        prev_offset = current_offset;
    }
}

/// Move cursor to the start of the current line.
fn move_cursor_line_start(composer: &mut Composer) {
    composer.cursor.1 = 0;
}

/// Move cursor to the end of the current line.
fn move_cursor_line_end(composer: &mut Composer) {
    let line_text = get_line_text(&composer.buffer, composer.cursor.0);
    composer.cursor.1 = line_text.graphemes(true).count();
}

/// Move cursor up one line, preserving column (clamped to line length).
fn move_cursor_line_up(composer: &mut Composer) {
    if composer.cursor.0 == 0 {
        return;
    }
    let new_line = composer.cursor.0 - 1;
    let line_text = get_line_text(&composer.buffer, new_line);
    let line_len = line_text.graphemes(true).count();
    composer.cursor = (new_line, composer.cursor.1.min(line_len));
}

/// Move cursor down one line, preserving column (clamped to line length).
fn move_cursor_line_down(composer: &mut Composer) {
    let total_lines = composer.buffer.chars().filter(|&c| c == '\n').count();
    if composer.cursor.0 >= total_lines {
        return;
    }
    let new_line = composer.cursor.0 + 1;
    let line_text = get_line_text(&composer.buffer, new_line);
    let line_len = line_text.graphemes(true).count();
    composer.cursor = (new_line, composer.cursor.1.min(line_len));
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// Move cursor forward to the start of the next word.
fn move_cursor_word_forward(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let remaining = &composer.buffer[offset..];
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
        for grapheme in composer.buffer[byte_idx..].graphemes(true) {
            if !grapheme.chars().any(is_word_char) {
                break;
            }
            byte_idx += grapheme.len();
        }
    }

    composer.cursor = byte_offset_to_cursor(&composer.buffer, byte_idx);
}

/// Move cursor backward to the start of the previous word.
fn move_cursor_word_backward(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    if offset == 0 {
        return;
    }

    let prefix = &composer.buffer[..offset];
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

    composer.cursor = byte_offset_to_cursor(&composer.buffer, byte_idx);
}

/// Kill from cursor to end of line.
fn kill_line(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let line_text = get_line_text(&composer.buffer, composer.cursor.0);
    let line_offset = get_line_byte_offset(&composer.buffer, composer.cursor.0);
    let line_end_offset = line_offset + line_text.len();

    if offset < line_end_offset {
        let killed = composer.buffer[offset..line_end_offset].to_string();
        composer.kill_ring.push(killed);
        composer.buffer.replace_range(offset..line_end_offset, "");
    } else if offset < composer.buffer.len() {
        // At end of line: kill the newline
        let mut end_offset = offset;
        for grapheme in composer.buffer[offset..].graphemes(true) {
            end_offset += grapheme.len();
            break;
        }
        let killed = composer.buffer[offset..end_offset].to_string();
        composer.kill_ring.push(killed);
        composer.buffer.replace_range(offset..end_offset, "");
    }
}

/// Kill from start of line to cursor.
fn kill_line_backward(composer: &mut Composer) {
    let offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let line_offset = get_line_byte_offset(&composer.buffer, composer.cursor.0);

    if offset > line_offset {
        let killed = composer.buffer[line_offset..offset].to_string();
        composer.kill_ring.push(killed);
        composer.buffer.replace_range(line_offset..offset, "");
        composer.cursor = byte_offset_to_cursor(&composer.buffer, line_offset);
    }
}

/// Kill from cursor to end of word.
fn kill_word_forward(composer: &mut Composer) {
    let start_offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    let remaining = &composer.buffer[start_offset..];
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
        for grapheme in composer.buffer[byte_idx..].graphemes(true) {
            if !grapheme.chars().any(is_word_char) {
                break;
            }
            byte_idx += grapheme.len();
        }
    }

    if byte_idx > start_offset {
        let killed = composer.buffer[start_offset..byte_idx].to_string();
        composer.kill_ring.push(killed);
        composer.buffer.replace_range(start_offset..byte_idx, "");
    }
}

/// Kill from start of word to cursor.
fn kill_word_backward(composer: &mut Composer) {
    let end_offset = cursor_to_byte_offset(&composer.buffer, composer.cursor);
    if end_offset == 0 {
        return;
    }

    let prefix = &composer.buffer[..end_offset];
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
        let killed = composer.buffer[byte_idx..end_offset].to_string();
        composer.kill_ring.push(killed);
        composer.buffer.replace_range(byte_idx..end_offset, "");
        composer.cursor = byte_offset_to_cursor(&composer.buffer, byte_idx);
    }
}

/// Yank (paste) the last killed text at cursor.
fn yank(composer: &mut Composer) {
    if let Some(text) = composer.kill_ring.last().cloned() {
        insert_at_cursor(composer, &text);
    }
}

/// Handle composer key events and paste, including text editing shortcuts.
fn composer_update(composer: &mut Composer, msg: &Msg) -> Vec<Cmd> {
    trace!(
        buffer_len = composer.buffer.len(),
        cursor = ?composer.cursor,
        lines = composer.buffer.chars().filter(|&c| c == '\n').count() + 1,
        "composer_update before"
    );
    match msg {
        Msg::ComposerKey(key) => {
            trace!(
                key_code = ?key.code,
                modifiers = ?key.modifiers,
                "composer key"
            );
            let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let is_alt = key.modifiers.contains(KeyModifiers::ALT);

            match key.code {
                // Navigation: character (arrows always, ctrl+b/f)
                KeyCode::Left => {
                    move_cursor_char_backward(composer);
                }
                KeyCode::Right => {
                    move_cursor_char_forward(composer);
                }
                KeyCode::Char('b') | KeyCode::Char('B') if is_ctrl => {
                    move_cursor_char_backward(composer);
                }
                KeyCode::Char('f') | KeyCode::Char('F') if is_ctrl => {
                    move_cursor_char_forward(composer);
                }

                // Navigation: line (arrows always, ctrl+p/n/a/e)
                KeyCode::Up => {
                    move_cursor_line_up(composer);
                }
                KeyCode::Down => {
                    move_cursor_line_down(composer);
                }
                KeyCode::Home => {
                    move_cursor_line_start(composer);
                }
                KeyCode::End => {
                    move_cursor_line_end(composer);
                }
                KeyCode::Char('p') | KeyCode::Char('P') if is_ctrl => {
                    move_cursor_line_up(composer);
                }
                KeyCode::Char('n') | KeyCode::Char('N') if is_ctrl => {
                    move_cursor_line_down(composer);
                }
                KeyCode::Char('a') | KeyCode::Char('A') if is_ctrl => {
                    move_cursor_line_start(composer);
                }
                KeyCode::Char('e') | KeyCode::Char('E') if is_ctrl => {
                    move_cursor_line_end(composer);
                }

                // Navigation: word
                KeyCode::Char('b') | KeyCode::Char('B') if is_alt => {
                    move_cursor_word_backward(composer);
                }
                KeyCode::Char('f') | KeyCode::Char('F') if is_alt => {
                    move_cursor_word_forward(composer);
                }

                // Deletion
                KeyCode::Backspace if is_alt => {
                    kill_word_backward(composer);
                }
                KeyCode::Backspace => {
                    backspace_at_cursor(composer);
                }
                KeyCode::Delete => {
                    delete_char_at_cursor(composer);
                }
                KeyCode::Char('d') | KeyCode::Char('D') if is_ctrl => {
                    delete_char_at_cursor(composer);
                }
                KeyCode::Char('k') | KeyCode::Char('K') if is_ctrl => {
                    kill_line(composer);
                }
                KeyCode::Char('u') | KeyCode::Char('U') if is_ctrl => {
                    kill_line_backward(composer);
                }
                KeyCode::Char('w') | KeyCode::Char('W') if is_ctrl => {
                    kill_word_backward(composer);
                }
                KeyCode::Char('d') | KeyCode::Char('D') if is_alt => {
                    kill_word_forward(composer);
                }

                // Yank
                KeyCode::Char('y') | KeyCode::Char('Y') if is_ctrl => {
                    yank(composer);
                }

                // Select all (placeholder)
                KeyCode::Char('a') | KeyCode::Char('A') if is_ctrl => {}

                // Regular character insertion
                KeyCode::Char(c)
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    insert_at_cursor(composer, &c.to_string());
                }

                _ => {}
            }
        }
        Msg::Paste(text) => {
            trace!(text_len = text.len(), "composer paste");
            insert_at_cursor(composer, text);
        }
        _ => {}
    }
    trace!(
        buffer_len = composer.buffer.len(),
        cursor = ?composer.cursor,
        lines = composer.buffer.chars().filter(|&c| c == '\n').count() + 1,
        "composer_update after"
    );
    vec![]
}

/// Handle stream-related messages: TokenDelta, Tick, TurnComplete, LlmError, and Interrupt.
fn stream_update(state: &mut State, msg: &Msg) -> Vec<Cmd> {
    match msg {
        Msg::TokenDelta(token) => {
            if let Some(ref mut stream) = state.stream {
                stream.raw.push_str(token);
            } else {
                state.stream = Some(StreamBuf {
                    raw: token.clone(),
                    committed_len: 0,
                });
            }
            vec![]
        }
        Msg::Tick => {
            state.tick_count = state.tick_count.wrapping_add(1);
            if let Some(ref mut stream) = state.stream
                && let Some(lines) = commit_stream_to_history(stream)
            {
                return vec![Cmd::InsertHistory(lines)];
            }
            vec![]
        }
        Msg::TurnComplete | Msg::LlmError(_) | Msg::Interrupt => {
            let mut cmds = Vec::new();
            if let Some(ref mut stream) = state.stream
                && let Some(lines) = drain_stream_to_history(stream)
            {
                cmds.push(Cmd::InsertHistory(lines));
            }
            state.stream = None;
            cmds
        }
        _ => vec![],
    }
}

/// Handle turn lifecycle messages: ToolCallProposed, ApprovalAnswered, ToolResult.
fn turn_update(state: &mut State, msg: &Msg) -> Vec<Cmd> {
    match msg {
        Msg::ToolCallProposed(call, id) => {
            if should_auto_approve(call) {
                state.turn = Turn::RunningTool {
                    call: call.clone(),
                    id: *id,
                };
                vec![Cmd::RunTool(call.clone(), *id)]
            } else {
                state.turn = Turn::AwaitingApproval {
                    call: call.clone(),
                    id: *id,
                };
                vec![]
            }
        }
        Msg::ApprovalAnswered(id, decision) => {
            let Turn::AwaitingApproval { call, id: turn_id } = &state.turn else {
                return vec![];
            };
            if *turn_id != *id {
                return vec![];
            }
            let call = call.clone();
            match decision {
                Decision::Allow => {
                    state.turn = Turn::RunningTool {
                        call: call.clone(),
                        id: *id,
                    };
                    vec![Cmd::RunTool(call, *id)]
                }
                Decision::Deny => {
                    state.turn = Turn::Idle;
                    vec![]
                }
            }
        }
        Msg::ToolResult(id, output) => {
            let Turn::RunningTool { id: turn_id, .. } = &state.turn else {
                return vec![];
            };
            if *turn_id != *id {
                return vec![];
            }
            state.turn = Turn::Streaming {
                source: TurnSource::Tool,
            };
            // Insert the tool output into scrollback so the user can see it
            let mut cmds = vec![Cmd::CallLlm {
                user_text: String::new(),
            }];
            let output_lines = format_tool_output(output);
            if !output_lines.is_empty() {
                cmds.push(Cmd::InsertHistory(output_lines));
            }
            cmds
        }
        _ => vec![],
    }
}

/// Format tool output as scrollback lines for display.
fn format_tool_output(output: &ToolOutput) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !output.stdout.is_empty() {
        for line in output.stdout.split('\n') {
            lines.push(Line::from(format!("[stdout] {line}")));
        }
    }
    if !output.stderr.is_empty() {
        for line in output.stderr.split('\n') {
            lines.push(Line::from(format!("[stderr] {line}")));
        }
    }
    if output.exit_code != 0 {
        lines.push(Line::from(format!("[exit code: {}]", output.exit_code)));
    }
    lines
}

fn set_interrupted_status(state: &mut State) {
    state.status = StatusLine {
        mode: StatusMode::Idle,
        message: Some("interrupted".to_string()),
    };
}

fn set_idle_status(state: &mut State) {
    state.status = StatusLine {
        mode: StatusMode::Idle,
        message: None,
    };
}

fn set_error_status(state: &mut State, err: String) {
    state.status = StatusLine {
        mode: StatusMode::Error,
        message: Some(err),
    };
}

fn set_inflight_status(state: &mut State) {
    state.status = StatusLine {
        mode: StatusMode::InFlight,
        message: Some("streaming...".to_string()),
    };
}

pub fn update(state: &mut State, msg: Msg) -> Vec<Cmd> {
    trace!(msg = ?msg, "update");
    match msg {
        Msg::Submit => {
            state.last_interrupt = None;
            let user_text = state.composer.buffer.clone();
            state.composer.buffer.clear();
            set_inflight_status(state);
            state.turn = Turn::Streaming {
                source: TurnSource::User,
            };
            vec![Cmd::CallLlm { user_text }]
        }
        Msg::ComposerKey(_) | Msg::Paste(_) => {
            state.last_interrupt = None;
            composer_update(&mut state.composer, &msg);
            vec![]
        }
        Msg::ComposerNewline => {
            state.last_interrupt = None;
            insert_at_cursor(&mut state.composer, "\n");
            vec![]
        }
        Msg::Interrupt => {
            match &state.turn {
                Turn::Idle => {
                    if !state.composer.buffer.is_empty() {
                        state.composer.buffer.clear();
                        state.last_interrupt = None;
                        vec![]
                    } else {
                        let now = Instant::now();
                        let should_quit = state.last_interrupt
                            .map(|t| now.duration_since(t) < Duration::from_millis(500))
                            .unwrap_or(false);
                        if should_quit {
                            vec![Cmd::Quit]
                        } else {
                            state.last_interrupt = Some(now);
                            vec![]
                        }
                    }
                }
                Turn::Streaming { .. } => {
                    let mut cmds = vec![Cmd::KillLlm];
                    cmds.extend(stream_update(state, &Msg::Interrupt));
                    set_interrupted_status(state);
                    state.turn = Turn::Idle;
                    cmds
                }
                Turn::AwaitingApproval { .. } => {
                    let cmds = stream_update(state, &Msg::Interrupt);
                    set_interrupted_status(state);
                    state.turn = Turn::Idle;
                    cmds
                }
                Turn::RunningTool { call: _, id } => {
                    let mut cmds = vec![Cmd::KillTool(*id)];
                    cmds.extend(stream_update(state, &Msg::Interrupt));
                    set_interrupted_status(state);
                    state.turn = Turn::Idle;
                    cmds
                }
            }
        }
        Msg::Resize(_w, _h) => {
            // TODO: handle resize
            vec![]
        }
        Msg::TokenDelta(_) => stream_update(state, &msg),
        Msg::ToolCallProposed(_, _) | Msg::ToolResult(_, _) | Msg::ApprovalAnswered(_, _) => {
            let mut cmds = turn_update(state, &msg);
            cmds.extend(stream_update(state, &msg));
            cmds
        }
        Msg::TurnComplete => {
            let cmds = stream_update(state, &msg);
            set_idle_status(state);
            state.turn = Turn::Idle;
            cmds
        }
        Msg::LlmError(ref err) => {
            let cmds = stream_update(state, &msg);
            set_error_status(state, err.clone());
            state.turn = Turn::Idle;
            cmds
        }
        Msg::Tick => stream_update(state, &msg),
        Msg::Quit => {
            vec![Cmd::Quit]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::state::CallId;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn submit_idle_returns_call_llm() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        let cmds = update(&mut state, Msg::Submit);
        assert_eq!(
            state.turn,
            Turn::Streaming {
                source: TurnSource::User
            }
        );
        assert_eq!(state.composer.buffer, "");
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::CallLlm { user_text } if user_text == "hello"));
    }

    #[test]
    fn interrupt_idle_clears_composer() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(state.composer.buffer, "");
        assert!(cmds.is_empty());
        assert!(state.last_interrupt.is_none());
    }

    #[test]
    fn interrupt_idle_empty_sets_timestamp() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert!(cmds.is_empty());
        assert!(state.last_interrupt.is_some());
    }

    #[test]
    fn interrupt_idle_double_press_returns_quit() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Interrupt);
        assert!(cmds.is_empty());
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::Quit));
    }

    #[test]
    fn interrupt_idle_reset_after_keypress() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Interrupt);
        assert!(cmds.is_empty());
        assert!(state.last_interrupt.is_some());
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert!(state.last_interrupt.is_none());
    }

    #[test]
    fn interrupt_streaming_sets_idle() {
        let mut state = State {
            turn: Turn::Streaming {
                source: TurnSource::User,
            },
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::KillLlm));
    }

    #[test]
    fn interrupt_running_tool_sends_kill_tool() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::RunningTool { call, id };
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::KillTool(i) if *i == id));
    }

    #[test]
    fn token_delta_appends_to_raw() {
        let mut state = State::default();
        update(&mut state, Msg::TokenDelta("hello".to_string()));
        assert_eq!(state.stream.as_ref().unwrap().raw, "hello");
        assert_eq!(state.stream.as_ref().unwrap().committed_len, 0);

        update(&mut state, Msg::TokenDelta(" world".to_string()));
        assert_eq!(state.stream.as_ref().unwrap().raw, "hello world");
    }

    #[test]
    fn turn_complete_drains_remaining() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::TurnComplete);
        assert!(state.stream.is_none());
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));
    }

    #[test]
    fn tick_without_stream_returns_empty() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Tick);
        assert!(cmds.is_empty());
    }

    #[test]
    fn tick_increments_tick_count() {
        let mut state = State::default();
        assert_eq!(state.tick_count, 0);
        update(&mut state, Msg::Tick);
        assert_eq!(state.tick_count, 1);
        update(&mut state, Msg::Tick);
        assert_eq!(state.tick_count, 2);
    }

    #[test]
    fn tick_increments_even_with_stream() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        assert_eq!(state.tick_count, 0);
        update(&mut state, Msg::Tick);
        assert_eq!(state.tick_count, 1);
    }

    #[test]
    fn tick_without_newline_returns_empty() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello world".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Tick);
        assert!(cmds.is_empty());
        assert_eq!(state.stream.as_ref().unwrap().committed_len, 0);
    }

    #[test]
    fn tick_with_newline_returns_insert_history() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Tick);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 1));
        let stream = state.stream.as_ref().unwrap();
        assert_eq!(stream.committed_len, 6);
        assert_eq!(&stream.raw[stream.committed_len..], "world");
    }

    #[test]
    fn tick_with_multiple_newlines_commits_all_lines() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld\nfoo".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Tick);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));
        let stream = state.stream.as_ref().unwrap();
        assert_eq!(stream.committed_len, 12);
        assert_eq!(&stream.raw[stream.committed_len..], "foo");
    }

    #[test]
    fn tick_with_partial_commit_continues_from_committed_len() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld\nfoo".to_string(),
                committed_len: 6,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Tick);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 1));
        let stream = state.stream.as_ref().unwrap();
        assert_eq!(stream.committed_len, 12);
        assert_eq!(&stream.raw[stream.committed_len..], "foo");
    }

    #[test]
    fn tick_preserves_empty_lines() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\n\nworld".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Tick);
        assert_eq!(cmds.len(), 1);
        // "hello\n" splits into ["hello", ""] — 2 lines (empty line preserved)
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));
        let stream = state.stream.as_ref().unwrap();
        assert_eq!(stream.committed_len, 7);
        assert_eq!(&stream.raw[stream.committed_len..], "world");
    }

    #[test]
    fn tool_call_proposed_goes_to_awaiting_approval() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        let cmds = update(&mut state, Msg::ToolCallProposed(call.clone(), id));
        assert!(cmds.is_empty());
        assert_eq!(state.turn, Turn::AwaitingApproval { call, id });
    }

    #[test]
    fn approval_answered_allow_with_matching_id() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::AwaitingApproval {
            call: call.clone(),
            id,
        };
        let cmds = update(&mut state, Msg::ApprovalAnswered(id, Decision::Allow));
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::RunTool(c, i) if c == &call && *i == id));
        assert!(matches!(state.turn, Turn::RunningTool { call: _, id: _ }));
    }

    #[test]
    fn approval_answered_deny_with_matching_id() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::AwaitingApproval {
            call: call.clone(),
            id,
        };
        let cmds = update(&mut state, Msg::ApprovalAnswered(id, Decision::Deny));
        assert!(cmds.is_empty());
        assert_eq!(state.turn, Turn::Idle);
    }

    #[test]
    fn approval_answered_mismatched_id_is_ignored() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::AwaitingApproval {
            call: call.clone(),
            id,
        };
        let cmds = update(
            &mut state,
            Msg::ApprovalAnswered(CallId(999), Decision::Allow),
        );
        assert!(cmds.is_empty());
        assert_eq!(state.turn, Turn::AwaitingApproval { call, id });
    }

    #[test]
    fn tool_result_matching_id_transitions_to_streaming() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::RunningTool {
            call: call.clone(),
            id,
        };
        let output = ToolOutput {
            stdout: "ok".to_string(),
            stderr: String::new(),
            exit_code: 0,
        };
        let cmds = update(&mut state, Msg::ToolResult(id, output));
        assert_eq!(
            state.turn,
            Turn::Streaming {
                source: TurnSource::Tool
            }
        );
        assert_eq!(cmds.len(), 2);
        assert!(cmds.iter().any(|c| matches!(c, Cmd::CallLlm { .. })));
        assert!(cmds.iter().any(|c| matches!(c, Cmd::InsertHistory(..))));
    }

    #[test]
    fn tool_result_mismatched_id_is_dropped() {
        let mut state = State::default();
        let call = ToolCall {
            name: "test".to_string(),
            arguments: "{}".to_string(),
        };
        let id = CallId(1);
        state.turn = Turn::RunningTool {
            call: call.clone(),
            id,
        };
        let output = ToolOutput {
            stdout: "ok".to_string(),
            stderr: String::new(),
            exit_code: 0,
        };
        let cmds = update(&mut state, Msg::ToolResult(CallId(999), output));
        assert!(cmds.is_empty());
        assert_eq!(state.turn, Turn::RunningTool { call, id });
    }

    #[test]
    fn composer_key_appends_char() {
        let mut state = State::default();
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "a");
        assert_eq!(state.composer.cursor, (0, 1));
    }

    #[test]
    fn composer_key_backspace_removes_last_char() {
        let mut state = State::default();
        state.composer.buffer = "ab".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "a");
        assert_eq!(state.composer.cursor, (0, 1));
    }

    #[test]
    fn composer_key_backspace_on_empty_is_noop() {
        let mut state = State::default();
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "");
        assert_eq!(state.composer.cursor, (0, 0));
    }

    #[test]
    fn composer_enter_adds_newline() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        sync_cursor_to_end(&mut state.composer);
        update(&mut state, Msg::ComposerNewline);
        assert_eq!(state.composer.buffer, "hello\n");
        assert_eq!(state.composer.cursor, (1, 0));
    }

    #[test]
    fn composer_key_ignores_control_modified_chars() {
        let mut state = State::default();
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "");
        assert_eq!(state.composer.cursor, (0, 0));
    }

    #[test]
    fn paste_updates_cursor() {
        let mut state = State::default();
        update(&mut state, Msg::Paste("hello\nworld".to_string()));
        assert_eq!(state.composer.buffer, "hello\nworld");
        assert_eq!(state.composer.cursor, (1, 5));
    }

    #[test]
    fn composer_cursor_is_grapheme_aware() {
        let mut state = State::default();
        state.composer.buffer = "héllo".to_string();
        sync_cursor_to_end(&mut state.composer);
        assert_eq!(state.composer.cursor, (0, 5)); // 5 graphemes, not 6 bytes
    }

    #[test]
    fn composer_control_k_clears_buffer() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        state.composer.cursor = (0, 6); // cursor at start of "world"
        let key = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "hello ");
        assert_eq!(state.composer.cursor, (0, 6));
        assert_eq!(state.composer.kill_ring.last().unwrap(), "world");
    }

    #[test]
    fn composer_control_u_kills_to_start() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "");
        assert_eq!(state.composer.cursor, (0, 0));
        assert_eq!(state.composer.kill_ring.last().unwrap(), "hello world");
    }

    #[test]
    fn composer_cursor_left_moves_backward() {
        let mut state = State::default();
        state.composer.buffer = "ab".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Left, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 1));
    }

    #[test]
    fn composer_cursor_right_moves_forward() {
        let mut state = State::default();
        state.composer.buffer = "ab".to_string();
        state.composer.cursor = (0, 0);
        let key = KeyEvent::new(KeyCode::Right, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 1));
    }

    #[test]
    fn composer_ctrl_a_moves_to_line_start() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 0));
    }

    #[test]
    fn composer_ctrl_e_moves_to_line_end() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        state.composer.cursor = (0, 0);
        let key = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 5));
    }

    #[test]
    fn composer_insert_at_cursor_not_end() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        state.composer.cursor = (0, 2); // cursor at "he|llo"
        let key = KeyEvent::new(KeyCode::Char('X'), KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "heXllo");
        assert_eq!(state.composer.cursor, (0, 3));
    }

    #[test]
    fn composer_delete_at_cursor() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        state.composer.cursor = (0, 2); // cursor at "he|llo"
        let key = KeyEvent::new(KeyCode::Delete, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "helo");
        assert_eq!(state.composer.cursor, (0, 2));
    }

    #[test]
    fn composer_multiline_navigation() {
        let mut state = State::default();
        state.composer.buffer = "hello\nworld".to_string();
        state.composer.cursor = (0, 5); // end of "hello"
        let key = KeyEvent::new(KeyCode::Down, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (1, 5)); // column preserved, clamped to "world" len
    }

    #[test]
    fn composer_word_forward() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        state.composer.cursor = (0, 0);
        let key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 5)); // end of "hello"
    }

    #[test]
    fn composer_word_backward() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.cursor, (0, 6)); // start of "world"
    }

    #[test]
    fn composer_kill_word_forward() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        state.composer.cursor = (0, 0);
        let key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, " world");
        assert_eq!(state.composer.cursor, (0, 0));
        assert_eq!(state.composer.kill_ring.last().unwrap(), "hello");
    }

    #[test]
    fn composer_kill_word_backward() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "hello ");
        assert_eq!(state.composer.cursor, (0, 6));
        assert_eq!(state.composer.kill_ring.last().unwrap(), "world");
    }

    #[test]
    fn composer_yank() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        sync_cursor_to_end(&mut state.composer);
        let key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key)); // kill the line
        assert_eq!(state.composer.buffer, "");

        let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key)); // yank it back
        assert_eq!(state.composer.buffer, "hello world");
    }

    #[test]
    fn composer_backspace_across_newline() {
        let mut state = State::default();
        state.composer.buffer = "hello\nworld".to_string();
        state.composer.cursor = (1, 0); // start of "world"
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "helloworld");
        assert_eq!(state.composer.cursor, (0, 5));
    }

    #[test]
    fn composer_multiline_enter() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        sync_cursor_to_end(&mut state.composer);
        update(&mut state, Msg::ComposerNewline);
        assert_eq!(state.composer.buffer, "hello\n");
        assert_eq!(state.composer.cursor, (1, 0));
    }

    #[test]
    fn llm_error_drains_stream_and_sets_status() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld".to_string(),
                committed_len: 0,
            }),
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::LlmError("model error".to_string()));
        assert!(state.stream.is_none());
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(state.status.mode, StatusMode::Error);
        assert_eq!(state.status.message, Some("model error".to_string()));
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));
    }

    #[test]
    fn interrupt_drains_stream_and_sets_status() {
        let mut state = State {
            stream: Some(StreamBuf {
                raw: "hello\nworld".to_string(),
                committed_len: 0,
            }),
            turn: Turn::Streaming {
                source: TurnSource::User,
            },
            ..Default::default()
        };
        let cmds = update(&mut state, Msg::Interrupt);
        assert!(state.stream.is_none());
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(state.status.mode, StatusMode::Idle);
        assert_eq!(state.status.message, Some("interrupted".to_string()));
        assert_eq!(cmds.len(), 2); // KillLlm + InsertHistory
        assert!(cmds.iter().any(|c| matches!(c, Cmd::KillLlm)));
        assert!(cmds.iter().any(|c| matches!(c, Cmd::InsertHistory(..))));
    }

    #[test]
    fn quit_returns_quit_cmd() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Quit);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::Quit));
    }

    #[test]
    fn llm_error_without_stream_returns_empty() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::LlmError("error".to_string()));
        assert!(state.stream.is_none());
        assert!(cmds.is_empty());
        assert_eq!(state.status.mode, StatusMode::Error);
    }
}
