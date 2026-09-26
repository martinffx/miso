use crate::agent::protocol::AgentEvent;
use tokio::sync::mpsc::{self, error::TryRecvError};

const MAX_AGENT_EVENTS_PER_DRAIN: usize = 64;

pub type AgentEventReceiver = mpsc::Receiver<AgentEvent>;

#[derive(Debug, Default)]
pub struct AgentEventDrain {
    pub events: Vec<AgentEvent>,
    pub disconnected: bool,
}

pub struct AgentEventSource {
    receiver: AgentEventReceiver,
}

impl AgentEventSource {
    pub fn new(receiver: AgentEventReceiver) -> Self {
        Self { receiver }
    }

    pub fn drain_ready(&mut self) -> AgentEventDrain {
        let mut events = Vec::new();
        let mut latest_snapshot = None;
        let mut disconnected = false;

        for _ in 0..MAX_AGENT_EVENTS_PER_DRAIN {
            match self.receiver.try_recv() {
                Ok(AgentEvent::SessionSnapshot(session)) => {
                    latest_snapshot = Some(session);
                }
                Ok(event) => {
                    if let Some(session) = latest_snapshot.take() {
                        events.push(AgentEvent::SessionSnapshot(session));
                    }
                    events.push(event);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        if let Some(session) = latest_snapshot {
            events.push(AgentEvent::SessionSnapshot(session));
        }

        AgentEventDrain {
            events,
            disconnected,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{AgentError, AgentEvent};
    use crate::agent::types::{Session, UserMessage};

    #[test]
    fn drains_ready_agent_events_without_old_msg() {
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(AgentEvent::SessionSnapshot(Session::default()))
            .unwrap();
        tx.try_send(AgentEvent::Error(AgentError::Other("boom".to_string())))
            .unwrap();
        let mut source = AgentEventSource::new(rx);

        let drain = source.drain_ready();

        assert_eq!(drain.events.len(), 2);
        assert!(!drain.disconnected);
        assert!(matches!(drain.events[0], AgentEvent::SessionSnapshot(_)));
        assert!(matches!(drain.events[1], AgentEvent::Error(_)));
    }

    #[test]
    fn coalesces_ready_session_snapshots_to_latest() {
        let (tx, rx) = mpsc::channel(4);
        let mut first = Session::default();
        first.create_pending_user_turn(UserMessage::new("first"));
        let mut second = Session::default();
        second.create_pending_user_turn(UserMessage::new("second"));
        tx.try_send(AgentEvent::SessionSnapshot(first)).unwrap();
        tx.try_send(AgentEvent::SessionSnapshot(second)).unwrap();
        let mut source = AgentEventSource::new(rx);

        let drain = source.drain_ready();

        assert_eq!(drain.events.len(), 1);
        let AgentEvent::SessionSnapshot(session) = &drain.events[0] else {
            panic!("expected latest session snapshot");
        };
        let Some(crate::agent::types::Turn::User(user)) = session.turns.first() else {
            panic!("expected user turn");
        };
        assert_eq!(user.text(), "second");
    }

    #[test]
    fn reports_disconnected_agent_event_channel() {
        let (_tx, rx) = mpsc::channel(4);
        drop(_tx);
        let mut source = AgentEventSource::new(rx);

        let drain = source.drain_ready();

        assert!(drain.events.is_empty());
        assert!(drain.disconnected);
    }
    #[test]
    fn questionnaire_completion_and_next_presentation_keep_snapshot_order() {
        use crate::agent::protocol::{QuestionEvent, QuestionId};
        let (tx, rx) = mpsc::channel(8);
        let session = Session::default();
        let id = QuestionId {
            session_id: session.id(),
            tool_item_id: uuid::Uuid::new_v4(),
        };
        let next = QuestionId {
            tool_item_id: uuid::Uuid::new_v4(),
            ..id
        };
        let request = serde_json::from_value(serde_json::json!({"questions":[{"id":"a", "question":"Which?", "options":[{"label":"One"}]}]})).unwrap();
        let expected = vec![
            AgentEvent::SessionSnapshot(session.clone()),
            AgentEvent::Question(QuestionEvent::Completed { id }),
            AgentEvent::Question(QuestionEvent::Presented { id: next, request }),
            AgentEvent::SessionSnapshot(session),
        ];
        for event in &expected {
            tx.try_send(event.clone()).unwrap();
        }
        let mut source = AgentEventSource::new(rx);
        assert_eq!(source.drain_ready().events, expected);
    }
}
