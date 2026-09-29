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
        let mut snapshots: Vec<((Option<uuid::Uuid>, uuid::Uuid), AgentEvent)> = Vec::new();
        let mut disconnected = false;

        for _ in 0..MAX_AGENT_EVENTS_PER_DRAIN {
            match self.receiver.try_recv() {
                Ok(event) => {
                    let key = match &event {
                        AgentEvent::SessionSnapshot(session) => Some((None, session.id())),
                        AgentEvent::SessionEvent {
                            root_session_id,
                            session_id,
                            event,
                        } if matches!(event.as_ref(), AgentEvent::SessionSnapshot(_)) => {
                            Some((Some(*root_session_id), *session_id))
                        }
                        _ => None,
                    };
                    if let Some(key) = key {
                        // Unwrapped snapshots activate a root; do not reorder Session switches.
                        if key.0.is_none() && snapshots.iter().any(|(id, _)| *id != key) {
                            events.extend(snapshots.drain(..).map(|(_, event)| event));
                        }
                        if let Some((_, latest)) = snapshots.iter_mut().find(|(id, _)| *id == key) {
                            *latest = event;
                        } else {
                            snapshots.push((key, event));
                        }
                    } else {
                        events.extend(snapshots.drain(..).map(|(_, event)| event));
                        events.push(event);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        events.extend(snapshots.into_iter().map(|(_, event)| event));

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
        first
            .create_pending_user_turn(UserMessage::new("first"))
            .unwrap();
        let mut second = first.clone();
        second.turns_mut_for_test().clear();
        second
            .create_pending_user_turn(UserMessage::new("second"))
            .unwrap();
        tx.try_send(AgentEvent::SessionSnapshot(first)).unwrap();
        tx.try_send(AgentEvent::SessionSnapshot(second)).unwrap();
        let mut source = AgentEventSource::new(rx);

        let drain = source.drain_ready();

        assert_eq!(drain.events.len(), 1);
        let AgentEvent::SessionSnapshot(session) = &drain.events[0] else {
            panic!("expected latest session snapshot");
        };
        let Some(crate::agent::types::Turn::User(user)) = session.turns().first() else {
            panic!("expected user turn");
        };
        assert_eq!(user.text(), "second");
    }

    #[test]
    fn interleaved_snapshots_keep_each_session_latest() {
        let (tx, rx) = mpsc::channel(8);
        let root = Session::default();
        let child = Session::default();
        for session in [root.clone(), child.clone(), root.clone(), child.clone()] {
            tx.try_send(AgentEvent::SessionEvent {
                root_session_id: root.id(),
                session_id: session.id(),
                event: Box::new(AgentEvent::SessionSnapshot(session)),
            })
            .unwrap();
        }
        let drain = AgentEventSource::new(rx).drain_ready();
        assert_eq!(drain.events.len(), 2);
    }

    #[test]
    fn root_activation_snapshots_preserve_switch_order() {
        let (tx, rx) = mpsc::channel(4);
        let first = Session::default();
        let second = Session::default();
        for session in [first.clone(), second, first.clone()] {
            tx.try_send(AgentEvent::SessionSnapshot(session)).unwrap();
        }
        let drain = AgentEventSource::new(rx).drain_ready();
        assert!(
            matches!(drain.events.last(), Some(AgentEvent::SessionSnapshot(session)) if session.id() == first.id())
        );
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
        let request: crate::agent::question::QuestionRequest = serde_json::from_value(serde_json::json!({"questions":[{"id":"a", "question":"Which?", "options":[{"label":"One"}]}]})).unwrap();
        let request = request.validated().unwrap();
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
