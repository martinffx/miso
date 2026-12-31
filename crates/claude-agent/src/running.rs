//! The pid of every running `claude`, so that an exit which drops nothing can still end them. A pid
//! leaves when its `claude` is signalled or reaped, after which the id may be reused.

use std::collections::BTreeSet;
use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// `None` once `stop_all_claude_processes` has run.
static RUNNING: Mutex<Option<BTreeSet<u32>>> = Mutex::new(Some(BTreeSet::new()));

fn running() -> MutexGuard<'static, Option<BTreeSet<u32>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fails once all were stopped: the caller must not keep the `claude` it started.
pub(crate) fn add(pid: u32) -> io::Result<()> {
    match running().as_mut() {
        Some(running) => {
            running.insert(pid);
            Ok(())
        }
        None => Err(io::Error::other("this process is exiting")),
    }
}

/// Whether `pid` was still there, so nothing had signalled it.
pub(crate) fn remove(pid: u32) -> bool {
    running()
        .as_mut()
        .is_some_and(|running| running.remove(&pid))
}

/// Sends every running `claude` a SIGTERM and refuses new ones, for good: the process must exit
/// next. For an exit that drops nothing. Waits for none and kills no group.
pub fn stop_all_claude_processes() {
    let mut running = running();
    for pid in running.take().into_iter().flatten() {
        // SAFETY: `kill` takes two integers and touches no memory.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
}
