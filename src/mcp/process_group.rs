//! The process group of a stdio server, and the end of every server when the Daemon exits.
//!
//! `rmcp` kills a server's group in a task it spawns when the connection is dropped, and the
//! Daemon's exit runs no destructors and drops the runtime at once, so that task may never run.
//! A `GroupGuard` therefore kills the group itself, in `Drop`, with no await. It is created the
//! moment the server is spawned, so a failed handshake, a startup timeout (the connect future is
//! dropped) and a closed connection all reach it. While it lives its group is in a process-wide
//! set, which `stop_all_servers` empties on the Daemon's way out.
//!
//! Kill order: an id leaves the set in the same critical section that signals it, so a group is
//! signalled at most once, by its guard or by the sweep, never both. A group with any live member
//! (a helper outliving its leader) keeps its id from being reused by the kernel. Only a group
//! that was already empty and reaped could be hit by mistake, and its id would have to wrap
//! around the pid space in the moment between the reaping and the guard's drop. The guard belongs
//! to the transport. A transport that is dropped unclosed kills the group before its leader can
//! be reaped. After a close, the leader is reaped and the guard drops in the same step, so that
//! moment is a few instructions long.

use libc::pid_t;
use std::collections::BTreeSet;
use std::io;
use std::sync::{Mutex, MutexGuard};

/// The groups of the servers that are alive, or `Swept` once the Daemon is exiting.
enum Groups {
    Live(BTreeSet<pid_t>),
    Swept,
}

static GROUPS: Mutex<Groups> = Mutex::new(Groups::Live(BTreeSet::new()));

fn groups() -> MutexGuard<'static, Groups> {
    // The set is only ever changed with the lock held and left whole, so a poisoned lock is safe.
    GROUPS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sends SIGKILL to the whole group. The group may be gone already, which is fine.
fn kill_group(group: pid_t) {
    debug_assert!(group > 1);
    // SAFETY: `killpg` takes two integers and touches no memory. `group` is above 1, so it is
    // never the caller's own group (0) or init's (1).
    unsafe {
        libc::killpg(group, libc::SIGKILL);
    }
}

/// Owns the process group led by one server. Dropping it kills the group.
#[derive(Debug)]
pub(super) struct GroupGuard {
    group: pid_t,
}

impl GroupGuard {
    /// Takes the group led by the child `leader`, which must have been spawned as its leader.
    /// It fails, with the group killed, when the Daemon is already exiting, and with nothing
    /// signalled when `leader` is not an id that can name a group.
    pub(super) fn new(leader: u32) -> io::Result<Self> {
        let group = pid_t::try_from(leader)
            .ok()
            .filter(|group| *group > 1)
            .ok_or_else(|| io::Error::other("the server has no usable process id"))?;
        match &mut *groups() {
            Groups::Live(live) => {
                live.insert(group);
                Ok(Self { group })
            }
            Groups::Swept => {
                kill_group(group);
                Err(io::Error::other("the Daemon is exiting"))
            }
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Groups::Live(live) = &mut *groups()
            && live.remove(&self.group)
        {
            kill_group(self.group);
        }
    }
}

/// Signals the group of every live server and refuses new ones. It does not wait, so the
/// Daemon's exit is not delayed by servers. The Daemon calls it on every way out it handles;
/// `kill -9` and SIGQUIT can leave servers running. So can an exit in the moment a server is being
/// spawned, if that server ignores the end of its input.
pub fn stop_all_servers() {
    let swept = std::mem::replace(&mut *groups(), Groups::Swept);
    if let Groups::Live(live) = swept {
        live.into_iter().for_each(kill_group);
    }
}
