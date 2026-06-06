use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::{CallId, Decision, StatusLine, StatusMode, StreamBuf, Turn, State};

pub fn update(state: &mut State, msg: Msg) -> Vec<Cmd> {
    match msg {
        Msg::Submit(text) => {
            state.composer.buffer.clear();
            state.status = StatusLine {
                mode: StatusMode::InFlight,
                message: Some("streaming...".to_string()),
            };
            state.turn = Turn::Streaming;
            vec![Cmd::CallLlm { user_text: text }]
        }
        Msg::ComposerKey(_key) => {
            // TODO: composer editing (T10)
            vec![]
        }
        Msg::Paste(text) => {
            state.composer.buffer.push_str(&text);
            vec![]
        }
        Msg::Interrupt => match &state.turn {
            Turn::Idle => vec![],
            Turn::Streaming => {
                state.turn = Turn::Idle;
                state.status = StatusLine {
                    mode: StatusMode::Idle,
                    message: Some("interrupted".to_string()),
                };
                vec![Cmd::KillTool(CallId(0))]
            }
            Turn::AwaitingApproval { .. } => {
                state.turn = Turn::Idle;
                state.status = StatusLine {
                    mode: StatusMode::Idle,
                    message: Some("interrupted".to_string()),
                };
                vec![]
            }
            Turn::RunningTool { call: _, id } => {
                let id = id.clone();
                state.turn = Turn::Idle;
                state.status = StatusLine {
                    mode: StatusMode::Idle,
                    message: Some("interrupted".to_string()),
                };
                vec![Cmd::KillTool(id)]
            }
        },
        Msg::Resize(_w, _h) => {
            // TODO: handle resize
            vec![]
        }
        Msg::TokenDelta(token) => {
            if let Some(ref mut stream) = state.stream {
                stream.raw.push_str(&token);
            } else {
                state.stream = Some(StreamBuf {
                    raw: token,
                    committed_len: 0,
                });
            }
            vec![]
        }
        Msg::ToolCallProposed(call, id) => {
            // TODO: check approval policy (T8)
            state.turn = Turn::AwaitingApproval { call, id };
            vec![]
        }
        Msg::ToolResult(_id, output) => {
            // TODO: check correlation id (T8)
            state.turn = Turn::Streaming;
            vec![
                Cmd::CallLlm {
                    user_text: format!("tool result: {:?}", output),
                },
            ]
        }
        Msg::TurnComplete => {
            let mut cmds = Vec::new();
            if let Some(ref mut stream) = state.stream {
                let remaining = &stream.raw[stream.committed_len..];
                if !remaining.is_empty() {
                    let lines = remaining
                        .lines()
                        .map(|line| ratatui::text::Line::from(line.to_string()))
                        .collect();
                    cmds.push(Cmd::InsertHistory(lines));
                }
            }
            state.stream = None;
            state.turn = Turn::Idle;
            state.status = StatusLine {
                mode: StatusMode::Idle,
                message: None,
            };
            cmds
        }
        Msg::LlmError(err) => {
            let mut cmds = Vec::new();
            if let Some(ref mut stream) = state.stream {
                let remaining = &stream.raw[stream.committed_len..];
                if !remaining.is_empty() {
                    let lines = remaining
                        .lines()
                        .map(|line| ratatui::text::Line::from(line.to_string()))
                        .collect();
                    cmds.push(Cmd::InsertHistory(lines));
                }
            }
            state.stream = None;
            state.turn = Turn::Idle;
            state.status = StatusLine {
                mode: StatusMode::Error,
                message: Some(err),
            };
            cmds
        }
        Msg::ApprovalAnswered(id, decision) => {
            // TODO: check correlation id and decision (T8)
            if let Turn::AwaitingApproval { call, .. } = &state.turn {
                let call = call.clone();
                match decision {
                    Decision::Allow => {
                        state.turn = Turn::RunningTool { call: call.clone(), id };
                        vec![Cmd::RunTool(call, id)]
                    }
                    Decision::Deny => {
                        state.turn = Turn::Idle;
                        vec![]
                    }
                }
            } else {
                vec![]
            }
        }
        Msg::Tick => {
            // TODO: paced commit (T9)
            vec![]
        }
        Msg::Quit => {
            vec![Cmd::Quit]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_idle_returns_call_llm() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Submit("hello".to_string()));
        assert_eq!(state.turn, Turn::Streaming);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::CallLlm { user_text } if user_text == "hello"));
    }

    #[test]
    fn interrupt_idle_is_noop() {
        let mut state = State::default();
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert!(cmds.is_empty());
    }

    #[test]
    fn interrupt_streaming_sets_idle() {
        let mut state = State::default();
        state.turn = Turn::Streaming;
        let cmds = update(&mut state, Msg::Interrupt);
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::KillTool(_)));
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
        let mut state = State::default();
        state.stream = Some(StreamBuf {
            raw: "hello\nworld".to_string(),
            committed_len: 0,
        });
        let cmds = update(&mut state, Msg::TurnComplete);
        assert!(state.stream.is_none());
        assert_eq!(state.turn, Turn::Idle);
        assert_eq!(cmds.len(), 1);
        assert!(matches!(&cmds[0], Cmd::InsertHistory(lines) if lines.len() == 2));
    }
}
