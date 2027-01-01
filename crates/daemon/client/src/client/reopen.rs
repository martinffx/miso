//! Opening a Session again after the connection to the Daemon dropped, as when it restarts:
//! `Client::open_session` until it works, it is refused, or the time is up.
//!
//! It runs on a thread of its own and reports through a callback, so the caller goes on waiting
//! for whatever else can end its wait: `miso -p` feeds the result to the channel its Ctrl-C
//! arrives on, and an async owner can feed it to one it awaits.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use super::hello::Target;
use super::{Client, ConnectError, Seated};
use crate::protocol::OpenParams;

/// How long to go on trying, and how long to wait between two attempts.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub within: Duration,
    pub pause: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            within: Duration::from_secs(60),
            pause: Duration::from_millis(250),
        }
    }
}

/// A wait in progress. Dropping it cancels the wait: no attempt follows the one under way, and its
/// outcome is not reported.
pub struct Reopening {
    /// Dropping it is the signal.
    _cancel: Sender<()>,
}

/// Connects to `target`, starting a Daemon if none listens, and opens and attaches to the Session
/// `open` names, trying again for as long as only a lost or unreachable Daemon is in the way. One
/// that says the user stopped it ends the wait. `done` gets the outcome once, no later than
/// `patience.within` from now.
pub fn reopen(
    target: Arc<Target>,
    open: OpenParams,
    patience: Patience,
    done: impl FnOnce(Result<Seated, ConnectError>) + Send + 'static,
) -> io::Result<Reopening> {
    let (cancel, cancelled) = mpsc::channel();
    thread::Builder::new()
        .name("miso-reopen".into())
        .spawn(move || {
            let outcome = retry(&target, &open, patience, &cancelled);
            if cancelled.try_recv() == Err(TryRecvError::Empty) {
                done(outcome);
            }
        })?;
    Ok(Reopening { _cancel: cancel })
}

fn retry(
    target: &Arc<Target>,
    open: &OpenParams,
    patience: Patience,
    cancelled: &Receiver<()>,
) -> Result<Seated, ConnectError> {
    let deadline = Instant::now() + patience.within;
    let gave_up = || {
        ConnectError::Lost(format!(
            "the daemon did not come back within {:?}",
            patience.within
        ))
    };
    let mut last = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        // review-decision: each attempt gets a thread, left behind when the time is up — its own
        // waits (start, hello, open, attach: 10 s each) could outlast patience.within by about
        // 40 s, and what it still opens is dropped, which closes it. Reconsider if
        // Client::open_session takes a deadline.
        let (attempted, outcome) = mpsc::channel();
        let (target, open) = (target.clone(), open.clone());
        thread::Builder::new()
            .name("miso-reopen-attempt".into())
            .spawn(move || {
                let _ = attempted.send(Client::open_session(&target, &open));
            })
            .map_err(ConnectError::Stream)?;
        match outcome.recv_timeout(left) {
            Ok(Err(
                error @ (ConnectError::Lost(_)
                | ConnectError::Io { .. }
                | ConnectError::NotStarted { .. }),
            )) => last = Some(error),
            Ok(ended) => return ended,
            Err(_) => return Err(last.unwrap_or_else(gave_up)),
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if cancelled.recv_timeout(patience.pause.min(left)) != Err(RecvTimeoutError::Timeout)
            || Instant::now() >= deadline
        {
            return Err(last.unwrap_or_else(gave_up));
        }
    }
}

#[cfg(test)]
mod tests;
