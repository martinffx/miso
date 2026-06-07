use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::{
    Composer, Decision, State, StatusLine, StatusMode, StreamBuf, ToolCall, ToolOutput, Turn,
    TurnSource,
};
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::text::Line;
use std::time::{Duration, Instant};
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
fn sync_cursor_to_end(composer: &mut Composer) {
    let line = composer.buffer.chars().filter(|&c| c == '\n').count();
    let column = composer
        .buffer
        .rfind('\n')
        .map(|i| composer.buffer[i + 1..].graphemes(true).count())
        .unwrap_or(composer.buffer.graphemes(true).count());
    composer.cursor = (line, column);
}

/// Handle composer key events and paste, including text editing shortcuts.
fn composer_update(composer: &mut Composer, msg: &Msg) -> Vec<Cmd> {
    match msg {
        Msg::ComposerKey(key) => {
            match key.code {
                // Control shortcuts must be checked before the generic Char(c) arm.
                KeyCode::Char('a') | KeyCode::Char('A')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    // Ctrl+A: select all (placeholder — selection not yet implemented)
                }
                KeyCode::Char('k') | KeyCode::Char('K')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    // Ctrl+K: kill line (clear from cursor to end — for now, clear entire buffer)
                    composer.buffer.clear();
                }
                KeyCode::Char('e') | KeyCode::Char('E')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    // Ctrl+E: move cursor to end of line
                    sync_cursor_to_end(composer);
                }
                KeyCode::Char('u') | KeyCode::Char('U')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    // Ctrl+U: clear entire buffer
                    composer.buffer.clear();
                }
                KeyCode::Char(c)
                    // Only insert characters when no modifiers (or only Shift) are held.
                    // Ctrl/Alt combinations are handled as shortcuts above.
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    composer.buffer.push(c);
                }
                KeyCode::Backspace => {
                    composer.buffer.pop();
                }
                KeyCode::Enter => {
                    composer.buffer.push('\n');
                }
                _ => {}
            }
            sync_cursor_to_end(composer);
        }
        Msg::Paste(text) => {
            composer.buffer.push_str(text);
            sync_cursor_to_end(composer);
        }
        _ => {}
    }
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
    fn composer_key_enter_adds_newline() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());
        update(&mut state, Msg::ComposerKey(key));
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
        let key = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "");
        assert_eq!(state.composer.cursor, (0, 0));
    }

    #[test]
    fn composer_control_u_clears_buffer() {
        let mut state = State::default();
        state.composer.buffer = "hello world".to_string();
        let key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        update(&mut state, Msg::ComposerKey(key));
        assert_eq!(state.composer.buffer, "");
        assert_eq!(state.composer.cursor, (0, 0));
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
