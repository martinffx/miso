use crate::agent::types::{EntryContent, EntryStatus, Role, Session};
use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::{State, StatusLine, StatusMode};
use ratatui::text::Line;
use std::time::{Duration, Instant};
use tracing::trace;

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

fn set_status_from_session(state: &mut State, session: &Session) {
    if session.is_in_flight() {
        set_inflight_status(state);
    } else {
        set_idle_status(state);
    }
}

fn assistant_lines(text: &str) -> Vec<Line<'static>> {
    text.split('\n')
        .map(|line| Line::from(line.to_string()))
        .collect()
}

fn commit_session_to_history(state: &mut State, session: &Session) -> Vec<Cmd> {
    if state.committed_count > session.log.len() {
        state.committed_count = 0;
    }

    let mut lines = Vec::new();
    while let Some(entry) = session.log.get(state.committed_count) {
        if entry.status == EntryStatus::Streaming {
            break;
        }

        if entry.role == Role::Assistant {
            let EntryContent::Text(text) = &entry.content;
            if !text.is_empty() {
                lines.extend(assistant_lines(text));
            }
        }

        state.committed_count += 1;
    }

    if lines.is_empty() {
        Vec::new()
    } else {
        vec![Cmd::InsertHistory(lines)]
    }
}

/// Handle stream-related messages: Tick and Interrupt.
fn stream_update(state: &mut State, msg: &Msg) -> Vec<Cmd> {
    match msg {
        Msg::Tick => {
            state.tick_count = state.tick_count.wrapping_add(1);
            vec![]
        }
        Msg::Interrupt => vec![],
        _ => vec![],
    }
}

/// Handle the Interrupt message, which behaviour depends on the current turn state.
fn handle_interrupt(state: &mut State, _msg: Msg) -> Vec<Cmd> {
    if state.is_in_flight() {
        set_interrupted_status(state);
        return vec![Cmd::SendAgentCommand(
            crate::agent::protocol::Command::Cancel,
        )];
    }

    if !state.composer.buffer.is_empty() {
        state.composer.buffer.clear();
        state.last_interrupt = None;
        vec![]
    } else {
        let now = Instant::now();
        let should_quit = state
            .last_interrupt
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

/// Handle an agent event from the agent task.
fn handle_agent_event(state: &mut State, event: crate::agent::protocol::AgentEvent) -> Vec<Cmd> {
    match event {
        crate::agent::protocol::AgentEvent::SessionSnapshot(session) => {
            let cmds = commit_session_to_history(state, &session);
            set_status_from_session(state, &session);
            state.session = Some(session);
            cmds
        }
        crate::agent::protocol::AgentEvent::Error(err) => {
            set_error_status(state, err.to_string());
            vec![]
        }
    }
}

pub fn update(state: &mut State, msg: Msg) -> Vec<Cmd> {
    trace!(msg = ?msg, "update");
    match msg {
        Msg::Submit => {
            state.last_interrupt = None;
            let user_text = state.composer.buffer.clone();
            state.composer.buffer.clear();
            set_inflight_status(state);
            vec![Cmd::SendAgentCommand(
                crate::agent::protocol::Command::Enqueue(crate::agent::types::UserMessage::new(
                    user_text,
                )),
            )]
        }
        Msg::ComposerKey(key) => {
            state.last_interrupt = None;
            state.composer.handle_key(key);
            vec![]
        }
        Msg::Paste(text) => {
            state.last_interrupt = None;
            state.composer.insert(&text);
            vec![]
        }
        Msg::ComposerNewline => {
            state.last_interrupt = None;
            state.composer.insert("\n");
            vec![]
        }
        Msg::Interrupt => handle_interrupt(state, msg),
        Msg::Resize(_w, _h) => {
            // TODO(#43): handle resize
            vec![]
        }
        Msg::AgentEvent(event) => handle_agent_event(state, event),
        Msg::Tick => stream_update(state, &msg),
        Msg::Quit => {
            vec![Cmd::Quit]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn submit_idle_returns_call_llm() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        let cmds = update(&mut state, Msg::Submit);
        assert_eq!(state.status.mode, StatusMode::InFlight);
        assert_eq!(state.composer.buffer, "");
        assert_eq!(cmds.len(), 1);
        assert!(
            matches!(&cmds[0], Cmd::SendAgentCommand(crate::agent::protocol::Command::Enqueue(crate::agent::types::UserMessage { content })) if content == "hello")
        );
    }

    #[test]
    fn interrupt_idle_clears_composer() {
        let mut state = State::default();
        state.composer.buffer = "hello".to_string();
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.composer.buffer, "");
        assert!(cmds.is_empty());
        assert!(state.last_interrupt.is_none());
    }

    #[test]
    fn interrupt_idle_empty_sets_timestamp() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Interrupt);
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
        let mut state = State::default();
        state.status.mode = StatusMode::InFlight;
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.status.mode, StatusMode::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            &cmds[0],
            Cmd::SendAgentCommand(crate::agent::protocol::Command::Cancel)
        ));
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
    fn finalized_snapshot_commits_assistant_once() {
        let mut state = State::default();
        let mut session = Session::default();
        session
            .log
            .push(crate::agent::types::Entry::new_user("hello"));
        let mut assistant = crate::agent::types::Entry::new_assistant_streaming();
        assistant.append_text("hi\nthere");
        assistant.status = EntryStatus::Finalized;
        session.log.push(assistant);

        let cmds = update(
            &mut state,
            Msg::AgentEvent(crate::agent::protocol::AgentEvent::SessionSnapshot(
                session.clone(),
            )),
        );

        assert_eq!(state.committed_count, 2);
        assert_eq!(state.status.mode, StatusMode::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));

        let cmds = update(
            &mut state,
            Msg::AgentEvent(crate::agent::protocol::AgentEvent::SessionSnapshot(session)),
        );
        assert!(cmds.is_empty());
    }

    #[test]
    fn streaming_snapshot_sets_inflight_without_committing() {
        let mut state = State::default();
        let mut session = Session::default();
        session
            .log
            .push(crate::agent::types::Entry::new_user("hello"));
        let mut assistant = crate::agent::types::Entry::new_assistant_streaming();
        assistant.append_text("partial");
        session.log.push(assistant);

        let cmds = update(
            &mut state,
            Msg::AgentEvent(crate::agent::protocol::AgentEvent::SessionSnapshot(session)),
        );

        assert!(cmds.is_empty());
        assert_eq!(state.committed_count, 1);
        assert_eq!(state.status.mode, StatusMode::InFlight);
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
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
        state.composer.sync_cursor_to_end();
        update(&mut state, Msg::ComposerNewline);
        assert_eq!(state.composer.buffer, "hello\n");
        assert_eq!(state.composer.cursor, (1, 0));
    }

    #[test]
    fn interrupt_inflight_sends_cancel_and_sets_status() {
        let mut state = State::default();
        state.status.mode = StatusMode::InFlight;
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.status.mode, StatusMode::Idle);
        assert_eq!(state.status.message, Some("interrupted".to_string()));
        assert_eq!(cmds.len(), 1);
        assert!(cmds.iter().any(|c| matches!(
            c,
            Cmd::SendAgentCommand(crate::agent::protocol::Command::Cancel)
        )));
    }

    #[test]
    fn quit_returns_quit_cmd() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Quit);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::Quit));
    }
}
