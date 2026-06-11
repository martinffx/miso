use crate::agent::protocol::AgentEvent;
use tokio::sync::mpsc::{self, error::TryRecvError};

const MAX_AGENT_EVENTS_PER_DRAIN: usize = 64;

pub type AgentEventReceiver = mpsc::Receiver<AgentEvent>;

pub struct AgentEventSource {
    receiver: AgentEventReceiver,
}

impl AgentEventSource {
    pub fn new(receiver: AgentEventReceiver) -> Self {
        Self { receiver }
    }

    pub fn drain_ready(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        let mut latest_snapshot = None;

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
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }

        if let Some(session) = latest_snapshot {
            events.push(AgentEvent::SessionSnapshot(session));
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{AgentError, AgentEvent};
    use crate::agent::types::Session;

    #[test]
    fn drains_ready_agent_events_without_old_msg() {
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(AgentEvent::SessionSnapshot(Session::default()))
            .unwrap();
        tx.try_send(AgentEvent::Error(AgentError::Other("boom".to_string())))
            .unwrap();
        let mut source = AgentEventSource::new(rx);

        let events = source.drain_ready();

        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], AgentEvent::SessionSnapshot(_)));
        assert!(matches!(events[1], AgentEvent::Error(_)));
    }

    #[test]
    fn coalesces_ready_session_snapshots_to_latest() {
        let (tx, rx) = mpsc::channel(4);
        let mut first = Session::default();
        first
            .queue
            .push(crate::agent::types::UserMessage::new("first"));
        let mut second = Session::default();
        second
            .queue
            .push(crate::agent::types::UserMessage::new("second"));
        tx.try_send(AgentEvent::SessionSnapshot(first)).unwrap();
        tx.try_send(AgentEvent::SessionSnapshot(second)).unwrap();
        let mut source = AgentEventSource::new(rx);

        let events = source.drain_ready();

        assert_eq!(events.len(), 1);
        let AgentEvent::SessionSnapshot(session) = &events[0] else {
            panic!("expected latest session snapshot");
        };
        assert_eq!(session.queue[0].content, "second");
    }
}
