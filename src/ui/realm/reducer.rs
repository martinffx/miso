use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::{EntryStatus, Session, UserMessage};
use std::time::{Duration, Instant};

use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::{RenderProjection, TurnSummary, UiMsg};

/// Pure UI state that can be updated without side effects.
///
/// `UiState` holds all the state that the reducer mutates in response to
/// messages. The orchestrator (Model) owns the `UiState` and applies the
/// returned effects to the terminal and tuirealm application.
#[derive(Debug, Default)]
pub struct UiState {
    pub projection: RenderProjection,
    pub turn: TurnSummary,
    pub status_tick: usize,
    pub cursor_tick: usize,
    pub cursor_visible: bool,
    pub composer_line_count: usize,
    pub last_interrupt: Option<Instant>,
    pub quit: bool,
    pub redraw: bool,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            cursor_visible: true,
            composer_line_count: 1,
            ..Default::default()
        }
    }
}

/// Side effects produced by the reducer that the orchestrator must apply.
///
/// Keeping effects explicit makes the boundary between pure state logic and
/// effectful IO clear, and allows the reducer to be unit-tested without
/// constructing a full tuirealm application.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Send a command to the agent task.
    SendCommand(Command),
    /// Update the stream component with the given text.
    UpdateStream(String),
    /// Update the status component with the given text.
    UpdateStatus(String),
    /// Clear the composer input.
    ClearComposer,
    /// Insert finalized history lines into the terminal.
    InsertHistory(Vec<ratatui::text::Line<'static>>),
    /// Set the composer line count (used for height calculation).
    SetComposerLineCount(usize),
}

/// Compute the status text for the current turn and tick.
pub fn status_text(turn: &TurnSummary, status_tick: usize) -> String {
    const SPINNER: [&str; 4] = ["-", "\\", "|", "/"];

    match turn {
        TurnSummary::Idle => String::new(),
        TurnSummary::Streaming => {
            format!("{} streaming", SPINNER[status_tick % SPINNER.len()])
        }
        TurnSummary::Interrupted => "interrupted".to_string(),
        TurnSummary::Error(err) => format!("error: {}", sanitize_terminal_text(err)),
    }
}

/// Determine the turn summary from a session snapshot.
fn turn_from_session(session: &Session) -> TurnSummary {
    if session.is_in_flight() {
        TurnSummary::Streaming
    } else if session
        .log
        .last()
        .is_some_and(|entry| entry.status == EntryStatus::Interrupted)
    {
        TurnSummary::Interrupted
    } else {
        TurnSummary::Idle
    }
}

/// Pure reducer: given the current state and a message, update state and
/// return any effects that the orchestrator must apply.
///
/// This function is fully deterministic and has no side effects, making it
/// easy to unit test.
pub fn reduce(state: &mut UiState, msg: &UiMsg) -> Vec<Effect> {
    let mut effects = Vec::new();

    match msg {
        UiMsg::SubmitComposer(text) => {
            if text.trim().is_empty() {
                state.redraw = true;
                return effects;
            }
            state.last_interrupt = None;
            effects.push(Effect::SendCommand(Command::Enqueue(UserMessage::new(
                text.clone(),
            ))));
            if !text.trim().is_empty() {
                effects.push(Effect::ClearComposer);
            } else {
                state.composer_line_count = 1;
            }
            state.turn = TurnSummary::Streaming;
            effects.push(Effect::UpdateStatus(status_text(
                &state.turn,
                state.status_tick,
            )));
            state.redraw = true;
        }
        UiMsg::Tick => {
            state.cursor_tick = state.cursor_tick.wrapping_add(1);
            if state.cursor_tick.is_multiple_of(2) {
                state.cursor_visible = !state.cursor_visible;
            }
            if matches!(state.turn, TurnSummary::Streaming) {
                state.status_tick = state.status_tick.wrapping_add(1);
            }
            effects.push(Effect::UpdateStatus(status_text(
                &state.turn,
                state.status_tick,
            )));
            state.redraw = true;
        }
        UiMsg::ComposerChanged(line_count) => {
            state.last_interrupt = None;
            state.composer_line_count = (*line_count).max(1);
            effects.push(Effect::SetComposerLineCount(state.composer_line_count));
            state.redraw = true;
        }
        UiMsg::Redraw => {
            state.redraw = true;
        }
        UiMsg::Interrupt => {
            let was_streaming = matches!(state.turn, TurnSummary::Streaming);
            if was_streaming {
                effects.push(Effect::SendCommand(Command::Cancel));
                state.turn = TurnSummary::Interrupted;
                state.last_interrupt = None;
            } else {
                // Composer content check is handled by the orchestrator because
                // the reducer cannot read the composer text. The orchestrator
                // intercepts this case before reaching the reducer.
                let now = Instant::now();
                let should_quit = state
                    .last_interrupt
                    .map(|last| now.duration_since(last) < Duration::from_millis(500))
                    .unwrap_or(false);
                if should_quit {
                    state.quit = true;
                } else {
                    state.last_interrupt = Some(now);
                }
            }
            effects.push(Effect::UpdateStatus(status_text(
                &state.turn,
                state.status_tick,
            )));
            state.redraw = true;
        }
        UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
            state.turn = turn_from_session(session);
            // Session snapshot effects are handled by the orchestrator because
            // they require terminal access for history insertion.
            state.redraw = true;
        }
        UiMsg::Agent(AgentEvent::Error(err)) => {
            state.turn = TurnSummary::Error(err.to_string());
            effects.push(Effect::UpdateStatus(status_text(
                &state.turn,
                state.status_tick,
            )));
            state.redraw = true;
        }
        UiMsg::Quit => {
            state.quit = true;
        }
    }

    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use crate::agent::types::{Entry, EntryContent, EntryStatus, Session};

    #[test]
    fn submit_empty_composer_sets_redraw_only() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::SubmitComposer("   ".to_string()));

        assert!(state.redraw);
        assert!(effects.is_empty());
        assert!(matches!(state.turn, TurnSummary::Idle));
    }

    #[test]
    fn submit_non_empty_composer_sends_command_and_updates_turn() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::SubmitComposer("hello".to_string()));

        assert!(effects.contains(&Effect::SendCommand(Command::Enqueue(
            UserMessage::new("hello")
        ))));
        assert!(effects.contains(&Effect::ClearComposer));
        assert!(effects.contains(&Effect::UpdateStatus("- streaming".to_string())));
        assert!(matches!(state.turn, TurnSummary::Streaming));
        assert!(state.redraw);
    }

    #[test]
    fn tick_toggles_cursor_and_advances_spinner() {
        let mut state = UiState::new();
        state.turn = TurnSummary::Streaming;
        let effects = reduce(&mut state, &UiMsg::Tick);

        assert!(state.redraw);
        // status_tick is incremented before status_text is called, so after
        // the first tick the spinner index is 1 ("\\").
        assert!(effects.contains(&Effect::UpdateStatus("\\ streaming".to_string())));
        // After first tick: cursor_visible still true (toggles every 2nd tick)
        assert!(state.cursor_visible);

        let _ = reduce(&mut state, &UiMsg::Tick);
        assert!(!state.cursor_visible);
    }

    #[test]
    fn interrupt_while_streaming_sends_cancel() {
        let mut state = UiState::new();
        state.turn = TurnSummary::Streaming;
        let effects = reduce(&mut state, &UiMsg::Interrupt);

        assert!(effects.contains(&Effect::SendCommand(Command::Cancel)));
        assert!(matches!(state.turn, TurnSummary::Interrupted));
    }

    #[test]
    fn interrupt_idle_empty_sets_double_tap_window() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::Interrupt);

        assert!(!state.quit);
        assert!(state.last_interrupt.is_some());
        assert!(effects.contains(&Effect::UpdateStatus("".to_string())));
    }

    #[test]
    fn interrupt_idle_empty_twice_quits() {
        let mut state = UiState::new();
        let _ = reduce(&mut state, &UiMsg::Interrupt);
        let effects = reduce(&mut state, &UiMsg::Interrupt);

        assert!(state.quit);
        assert!(effects.contains(&Effect::UpdateStatus("".to_string())));
    }

    #[test]
    fn interrupt_idle_sets_double_tap_window() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::Interrupt);

        assert!(!state.quit);
        assert!(state.last_interrupt.is_some());
        // Composer clearing is handled by the orchestrator, not the reducer
        assert!(!effects.contains(&Effect::ClearComposer));
    }

    #[test]
    fn agent_error_sets_status() {
        let mut state = UiState::new();
        let effects = reduce(
            &mut state,
            &UiMsg::Agent(AgentEvent::Error(AgentError::Other("boom".to_string()))),
        );

        assert!(matches!(state.turn, TurnSummary::Error(err) if err == "boom"));
        assert!(effects.contains(&Effect::UpdateStatus("error: boom".to_string())));
        assert!(state.redraw);
    }

    #[test]
    fn agent_session_snapshot_updates_turn_from_session() {
        let mut state = UiState::new();
        let mut session = Session::default();
        session.log.push(Entry::new_user("hello"));
        session
            .log
            .push(Entry::new_assistant_streaming());
        let effects = reduce(
            &mut state,
            &UiMsg::Agent(AgentEvent::SessionSnapshot(session)),
        );

        assert!(matches!(state.turn, TurnSummary::Streaming));
        assert!(state.redraw);
        // Snapshot effects are handled by orchestrator, not reducer
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::InsertHistory(_) | Effect::UpdateStream(_)))
        );
    }

    #[test]
    fn quit_sets_quit_flag() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::Quit);

        assert!(state.quit);
        assert!(effects.is_empty());
    }

    #[test]
    fn composer_changed_updates_line_count() {
        let mut state = UiState::new();
        let effects = reduce(&mut state, &UiMsg::ComposerChanged(5));

        assert_eq!(state.composer_line_count, 5);
        assert!(effects.contains(&Effect::SetComposerLineCount(5)));
        assert!(state.redraw);
    }

    #[test]
    fn redraw_sets_redraw_flag() {
        let mut state = UiState::new();
        state.redraw = false;
        let effects = reduce(&mut state, &UiMsg::Redraw);

        assert!(state.redraw);
        assert!(effects.is_empty());
    }

    #[test]
    fn status_text_idle_is_empty() {
        assert_eq!(status_text(&TurnSummary::Idle, 0), "");
    }

    #[test]
    fn status_text_streaming_rotates_spinner() {
        assert_eq!(status_text(&TurnSummary::Streaming, 0), "- streaming");
        assert_eq!(status_text(&TurnSummary::Streaming, 1), "\\ streaming");
        assert_eq!(status_text(&TurnSummary::Streaming, 2), "| streaming");
        assert_eq!(status_text(&TurnSummary::Streaming, 3), "/ streaming");
        assert_eq!(status_text(&TurnSummary::Streaming, 4), "- streaming");
    }

    #[test]
    fn status_text_error_sanitizes() {
        assert_eq!(
            status_text(&TurnSummary::Error("bad\u{1b}[31m".to_string()), 0),
            "error: bad"
        );
    }

    #[test]
    fn turn_from_session_idle_when_not_in_flight() {
        let session = Session::default();
        assert!(matches!(turn_from_session(&session), TurnSummary::Idle));
    }

    #[test]
    fn turn_from_session_streaming_when_in_flight() {
        let mut session = Session::default();
        session.log.push(Entry::new_assistant_streaming());
        assert!(matches!(turn_from_session(&session), TurnSummary::Streaming));
    }

    #[test]
    fn turn_from_session_interrupted_when_last_entry_interrupted() {
        let mut session = Session::default();
        let mut entry = Entry::new_assistant_streaming();
        entry.status = EntryStatus::Interrupted;
        entry.content = EntryContent::Text("partial".to_string());
        session.log.push(entry);
        assert!(matches!(turn_from_session(&session), TurnSummary::Interrupted));
    }
}
