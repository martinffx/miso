//! The one channel a run waits on: what the Daemon sends, and Ctrl-C.

use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use miso_client::{ConnectError, Inbound, Receiving, Seated};

pub(crate) enum Input {
    Daemon(Box<Inbound>),
    Interrupt,
    /// The wait for a dropped Daemon is over.
    Reopened(Box<Result<Seated, ConnectError>>),
}

/// Tells a run that the user pressed Ctrl-C: from any thread, before the run starts or during it.
#[derive(Clone)]
pub struct Interrupter(Sender<Input>);

impl Interrupter {
    /// The first one stops the run's work and waits for that, the second ends the run at once. A
    /// run that has ended ignores it.
    pub fn interrupt(&self) {
        let _ = self.0.send(Input::Interrupt);
    }
}

/// What one run waits on.
pub struct Inbox {
    pub(crate) feed: Sender<Input>,
    pub(crate) inputs: Receiver<Input>,
}

impl Inbox {
    pub fn new() -> (Interrupter, Self) {
        let (feed, inputs) = mpsc::channel();
        (Interrupter(feed.clone()), Self { feed, inputs })
    }

    /// Takes a pending Ctrl-C. Call before starting the run or after it ends, since this also
    /// drops any Daemon messages in the inbox.
    pub fn interrupted(&self) -> bool {
        self.inputs
            .try_iter()
            .any(|input| matches!(input, Input::Interrupt))
    }

    /// Feeds what the Daemon sends to this inbox, from a thread that ends with the connection.
    pub(crate) fn read(&self, mut receiving: Receiving) -> io::Result<()> {
        let feed = self.feed.clone();
        thread::Builder::new()
            .name("miso-print-reader".into())
            .spawn(move || {
                while let Some(inbound) = receiving.recv() {
                    if feed.send(Input::Daemon(Box::new(inbound))).is_err() {
                        break;
                    }
                }
            })
            .map(drop)
    }
}
