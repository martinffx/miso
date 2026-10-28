//! A tuirealm port that turns a `tokio::sync::watch` channel into user events.

use tokio::sync::watch;
use tuirealm::event::Event;
use tuirealm::listener::{PollAsync, PortResult};

/// Awaits `watch::Receiver::changed()` and emits the fixed user event `on_change` once per
/// change. When the sender drops it emits `on_close` once, then ends (`Ok(None)`), so the
/// listener stops polling it.
///
/// The event carries no payload: the receiver is read elsewhere, so the UI sees the latest value
/// however many sends were coalesced into one wake. Register it with a 16 ms interval and a
/// `max_poll` of 1 to cap wakes at about 60 per second.
pub struct WatchPort<T, E> {
    rx: Option<watch::Receiver<T>>,
    on_change: E,
    on_close: E,
}

impl<T, E> WatchPort<T, E> {
    pub fn new(rx: watch::Receiver<T>, on_change: E, on_close: E) -> Self {
        Self {
            rx: Some(rx),
            on_change,
            on_close,
        }
    }
}

#[tuirealm::async_trait]
impl<T, E> PollAsync<E> for WatchPort<T, E>
where
    T: Send + Sync + 'static,
    E: Eq + Clone + Send + Sync + 'static,
{
    async fn poll(&mut self) -> PortResult<Option<Event<E>>> {
        let Some(rx) = self.rx.as_mut() else {
            return Ok(None);
        };
        match rx.changed().await {
            Ok(()) => Ok(Some(Event::User(self.on_change.clone()))),
            Err(_) => {
                self.rx = None;
                Ok(Some(Event::User(self.on_close.clone())))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Ev {
        Changed,
        Closed,
    }

    fn port(rx: watch::Receiver<u32>) -> WatchPort<u32, Ev> {
        WatchPort::new(rx, Ev::Changed, Ev::Closed)
    }

    async fn pending(port: &mut WatchPort<u32, Ev>) -> bool {
        tokio::time::timeout(Duration::from_millis(30), port.poll())
            .await
            .is_err()
    }

    #[tokio::test]
    async fn emits_once_per_send() {
        let (tx, rx) = watch::channel(0);
        let mut port = port(rx);

        tx.send(1).unwrap();
        assert_eq!(port.poll().await, Ok(Some(Event::User(Ev::Changed))));
        assert!(pending(&mut port).await);

        tx.send(2).unwrap();
        assert_eq!(port.poll().await, Ok(Some(Event::User(Ev::Changed))));
    }

    #[tokio::test]
    async fn emits_nothing_when_send_if_modified_reports_no_change() {
        let (tx, rx) = watch::channel(0);
        let mut port = port(rx);

        tx.send_if_modified(|_| false);

        assert!(pending(&mut port).await);
    }

    #[tokio::test]
    async fn emits_the_close_event_once_then_none() {
        let (tx, rx) = watch::channel(0);
        let mut port = port(rx);

        drop(tx);

        assert_eq!(port.poll().await, Ok(Some(Event::User(Ev::Closed))));
        assert_eq!(port.poll().await, Ok(None));
        assert_eq!(port.poll().await, Ok(None));
    }
}
