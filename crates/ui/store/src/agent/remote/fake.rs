//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::{DaemonConnection, Reconnected, Unwritten};
use miso_client::{
    Attached, ClientCall, ClientMessage, OpenParams, RpcError, ServerError, ServerMessage,
    ServerResult, Snapshot, TurnsReply, Update, without_turns,
};
use miso_client::{Inbound, MAX_LINE_BYTES};
use miso_core::session_log::Seq;
use miso_core::types::Session;
use miso_core::types::event::LiveDelta;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
    /// What the next reconnects answer, and the opens they were asked for.
    reconnecting: VecDeque<Answer>,
    reopened: Vec<OpenParams>,
    /// The root of the latest `attach` answer, whose turns the store asks for.
    root: Option<(Seq, Session)>,
    /// The tool progress that followed that answer. As the Daemon does, the fake sends it again
    /// after each `turns` reply for the root.
    progress: Vec<ServerMessage>,
    /// Each Subagent this fake Daemon holds, by id: a `turns` call for one is answered at
    /// once, so a store that asks for the Subagents an attach listed never waits.
    subagents: std::collections::HashMap<Uuid, (Seq, Session)>,
    /// Whether `turns` calls for Subagents are left unanswered.
    withholding: bool,
    /// Whether every `turns` call is refused, as for a log that cannot be read.
    failing_turns: bool,
    /// The line limit `turns` replies are made for, when not the Protocol's.
    max_line: Option<usize>,
    /// What the next wakes answer, and the opens they were asked for.
    waking: VecDeque<Answer>,
    woken: Vec<OpenParams>,
    /// Every write is refused locally, as one over the line limit is.
    refusing: bool,
    /// How many more writes go out before every one is refused locally.
    refuse_after: Option<usize>,
    /// How many more writes go out before the connection drops.
    drop_after: Option<usize>,
}

impl Wire {
    /// The `attach` answer a connect comes back with: the whole root given stands for what the
    /// Daemon holds.
    fn attach(&mut self, snapshot: Snapshot) -> Attached {
        self.root = Some((snapshot.seq, snapshot.clone().into_session()));
        self.progress.clear();
        snapshot.into()
    }
}

/// A handle the test keeps while the store owns a clone.
#[derive(Clone, Default)]
pub struct FakeConnection(Arc<Mutex<Wire>>);

impl FakeConnection {
    fn wire(&self) -> MutexGuard<'_, Wire> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `inbound` arrive at the next drain. A Snapshot that answers `attach` may be given
    /// with its turns: it arrives without them, and they are what `turns` then answers.
    pub fn arrive(&self, mut inbound: Inbound) {
        let mut wire = self.wire();
        if let Inbound::Message(ServerMessage::Result {
            result: ServerResult::Snapshot(snapshot),
            ..
        }) = &mut inbound
        {
            wire.root = Some((snapshot.seq, (**snapshot).clone().into_session()));
            **snapshot = without_turns((**snapshot).clone());
            wire.progress.clear();
        }
        if let Inbound::Message(
            message @ ServerMessage::SessionUpdate {
                session_id,
                update:
                    Update::Delta {
                        delta: LiveDelta::ToolProgress { .. },
                        ..
                    },
            },
        ) = &inbound
            && wire
                .root
                .as_ref()
                .is_some_and(|(_, root)| root.id() == *session_id)
        {
            wire.progress.push(message.clone());
        }
        // What the root says after its `attach` answer is in the `turns` replies that follow.
        if let Inbound::Message(ServerMessage::SessionUpdate {
            session_id,
            update: Update::Live { change, .. },
        }) = &inbound
            && let Some((_, root)) = &mut wire.root
            && root.id() == *session_id
        {
            *root = root.apply_live(change);
        }
        wire.arriving.push_back(inbound);
    }

    /// Everything the store sent, oldest first.
    pub fn sent(&self) -> Vec<ClientMessage> {
        self.wire().sent.clone()
    }

    /// Makes the next reconnect answer `answer`: the root, which lists its Subagents, on a Daemon
    /// of no particular build.
    pub fn reconnects_with(&self, answer: Result<Snapshot, String>) {
        self.reconnects_with_version(answer, semver::Version::new(0, 0, 0));
    }

    /// Makes the next reconnect answer `answer` on a Daemon built as `version`.
    pub fn reconnects_with_version(
        &self,
        answer: Result<Snapshot, String>,
        version: semver::Version,
    ) {
        self.wire().reconnecting.push_back(reached(answer, version));
    }

    /// Makes the next reconnect be refused as too old.
    pub fn refuses_as_too_old(&self) {
        self.wire().reconnecting.push_back(Answer::Other(too_old()));
    }

    /// The user stops the Daemon as the next reconnect connects to it.
    pub fn stops_at_the_next_reconnect(&self) {
        self.wire()
            .reconnecting
            .push_back(Answer::Other(Reconnected::Stopped));
    }

    /// The opens each reconnect was asked for, oldest first.
    pub fn reopened(&self) -> Vec<OpenParams> {
        self.wire().reopened.clone()
    }

    /// The connection has dropped: every send fails.
    pub fn stop(&self) {
        self.wire().stopped = true;
    }

    /// Has this fake Daemon answer `turns` calls for `child`, as of line `seq`.
    pub fn holding_subagent(&self, seq: Seq, child: Session) {
        self.wire().subagents.insert(child.id(), (seq, child));
    }

    /// Leaves every later `turns` call for a Subagent unanswered, as while its answer is on the
    /// way.
    pub fn withholding_subagents(&self) {
        self.wire().withholding = true;
    }

    /// Refuses every later `turns` call, or answers them again.
    pub fn refuses_turns(&self, refusing: bool) {
        self.wire().failing_turns = refusing;
    }

    /// Has this fake Daemon answer `turns` calls for `root`, as of line `seq`, for a store that
    /// was given its `attach` answer rather than having it arrive.
    pub fn holding_root(&self, seq: Seq, root: Session) {
        self.wire().root = Some((seq, root));
    }

    /// Makes every later `turns` reply as for a line limit of `max_line` bytes, so that a large
    /// turn is too large to be sent.
    pub fn replies_within(&self, max_line: usize) {
        self.wire().max_line = Some(max_line);
    }

    /// Makes the next wake answer `answer`, on a Daemon of no particular build.
    pub fn wakes_with(&self, answer: Result<Snapshot, String>) {
        self.wakes_with_version(answer, semver::Version::new(0, 0, 0));
    }

    /// Makes the next wake answer `answer` on a Daemon built as `version`.
    pub fn wakes_with_version(&self, answer: Result<Snapshot, String>, version: semver::Version) {
        self.wire().waking.push_back(reached(answer, version));
    }

    /// Makes the next wake be refused as too old.
    pub fn refuses_wake_as_too_old(&self) {
        self.wire().waking.push_back(Answer::Other(too_old()));
    }

    /// The user stops the Daemon as the next wake connects to it.
    pub fn stops_at_the_next_wake(&self) {
        self.wire()
            .waking
            .push_back(Answer::Other(Reconnected::Stopped));
    }

    /// The opens each wake was asked for, oldest first.
    pub fn woken(&self) -> Vec<OpenParams> {
        self.wire().woken.clone()
    }

    /// Every write is refused locally, as one over the line limit is: the socket stays up, so
    /// neither a drop nor a reconnect settles what was refused.
    pub fn refuses_writes(&self) {
        self.wire().refusing = true;
    }

    /// The next `writes` go out, and every one after them is refused locally. Lets a test let the
    /// request a wake opens respond and then refuse the one that matters.
    pub fn refuses_writes_after(&self, writes: usize) {
        self.wire().refuse_after = Some(writes);
    }

    /// The next `writes` go out, and then the connection has dropped.
    pub fn drops_writes_after(&self, writes: usize) {
        self.wire().drop_after = Some(writes);
    }

    /// Writes go out again after a refusal.
    pub fn allows_writes(&self) {
        self.wire().refuse_after = None;
        self.wire().refusing = false;
    }
}

impl DaemonConnection for FakeConnection {
    fn send(&self, message: &ClientMessage) -> Result<(), Unwritten> {
        let mut wire = self.wire();
        match wire.drop_after.as_mut() {
            Some(0) => {
                wire.drop_after = None;
                wire.stopped = true;
            }
            Some(remaining) => *remaining -= 1,
            None => {}
        }
        if wire.stopped {
            return Err(Unwritten::Dropped);
        }
        if wire.refusing {
            return Err(Unwritten::Refused(
                "the message is over the line limit".into(),
            ));
        }
        match wire.refuse_after.as_mut() {
            Some(remaining) if *remaining == 0 => {
                return Err(Unwritten::Refused(
                    "the message is over the line limit".into(),
                ));
            }
            Some(remaining) => *remaining -= 1,
            None => {}
        }
        wire.sent.push(message.clone());
        // A `turns` call is answered at once, from what this fake Daemon holds.
        if let ClientCall::Turns(params) = &message.call {
            let root = wire
                .root
                .as_ref()
                .filter(|(_, root)| root.id() == params.session_id);
            let max_line = wire.max_line.unwrap_or(MAX_LINE_BYTES);
            let reply = |seq: Seq, session: &Session| match TurnsReply::of(
                message.id,
                seq,
                session,
                params.range,
                max_line,
            ) {
                Ok(turns) => ServerMessage::ok(message.id, ServerResult::Turns(Box::new(turns))),
                Err(error) => ServerMessage::error(Some(message.id), error),
            };
            let answer = match root {
                _ if wire.failing_turns => Some(ServerMessage::error(
                    Some(message.id),
                    RpcError::Server(ServerError::Io {
                        message: "the log cannot be read".into(),
                    }),
                )),
                Some((seq, root)) => Some(reply(*seq, root)),
                None if wire.withholding => None,
                None => Some(match wire.subagents.get(&params.session_id) {
                    Some((seq, child)) => reply(*seq, child),
                    None => ServerMessage::error(
                        Some(message.id),
                        RpcError::Server(ServerError::NotFound {
                            message: "no such Subagent".into(),
                        }),
                    ),
                }),
            };
            let progress = root.is_some().then(|| wire.progress.clone());
            wire.arriving.extend(answer.map(Inbound::Message));
            wire.arriving
                .extend(progress.into_iter().flatten().map(Inbound::Message));
        }
        Ok(())
    }

    fn drain(&self) -> Vec<Inbound> {
        self.wire().arriving.drain(..).collect()
    }

    fn reconnect(&self, open: &OpenParams) -> Reconnected {
        let mut wire = self.wire();
        wire.reopened.push(open.clone());
        match wire.reconnecting.pop_front() {
            Some(answer) => {
                let answer = match answer {
                    Answer::Attached(snapshot, daemon) => Reconnected::Attached {
                        attached: Box::new(wire.attach(*snapshot)),
                        daemon,
                        modes: ["code", "plan", "review"].map(str::to_owned).into(),
                    },
                    Answer::Other(other) => other,
                };
                wire.stopped = !matches!(answer, Reconnected::Attached { .. });
                answer
            }
            None => Reconnected::Failed(io::ErrorKind::NotConnected.into()),
        }
    }

    fn wake(&self, open: &OpenParams) -> Reconnected {
        let mut wire = self.wire();
        wire.woken.push(open.clone());
        match wire.waking.pop_front() {
            Some(answer) => {
                let answer = match answer {
                    Answer::Attached(snapshot, daemon) => Reconnected::Attached {
                        attached: Box::new(wire.attach(*snapshot)),
                        daemon,
                        modes: ["code", "plan", "review"].map(str::to_owned).into(),
                    },
                    Answer::Other(other) => other,
                };
                wire.stopped = !matches!(answer, Reconnected::Attached { .. });
                answer
            }
            None => Reconnected::Failed(io::Error::other("the daemon would not start")),
        }
    }
}

/// What the next connect answers: an attach is made when it is taken, as the turns then asked for
/// are what that root holds.
enum Answer {
    Attached(Box<Snapshot>, semver::Version),
    Other(Reconnected),
}

/// What connecting answers for `answer`, on a Daemon built as `version`.
fn reached(answer: Result<Snapshot, String>, version: semver::Version) -> Answer {
    match answer {
        Ok(snapshot) => Answer::Attached(Box::new(snapshot), version),
        Err(error) => Answer::Other(Reconnected::Failed(io::Error::other(error))),
    }
}

fn too_old() -> Reconnected {
    Reconnected::TooOld("this miso is too old".into())
}
