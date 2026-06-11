use crate::agent::protocol::AgentEvent;
use tokio::sync::mpsc::{self, error::TryRecvError};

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

        loop {
            match self.receiver.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return events,
            }
        }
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
}
