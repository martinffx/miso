//! The process groups of stdio servers, shell commands and the Daemon's login shells, and the end
//! of them all when the Daemon exits.
//!
//! A Daemon stopped by a signal exits with its tasks still running and runs no destructors, so the
//! sweep ends every group. A runtime that ends drops the tasks that hold these processes, but
//! `rmcp` kills a server's group in a task it spawns when the connection is dropped, and a runtime
//! that is ending may never run that task.
//! A `GroupGuard` therefore kills the group itself, in `Drop`, with no await. It is created the
//! moment the process is spawned. For a server, a failed handshake, a startup timeout (the connect
//! future is dropped) and a closed connection all reach it; for a shell command, its end, timeout,
//! cancel and a dropped call. While it lives its group is in a process-wide set, which
//! `stop_all_process_groups` empties on the Daemon's way out.
//!
//! Kill order: an id leaves the set in the same critical section that signals it, so a group is
//! signalled at most once, by its guard or by the sweep, never both. A group with any live member
//! (a helper outliving its leader) keeps its id from being reused by the kernel. Only a group
//! that was already empty and reaped could be hit by mistake, and its id would have to wrap
//! around the pid space in the moment between the reaping and the guard's drop. The guard belongs
//! to a server's transport or to a shell command's process. Either one, when dropped early, kills
//! the group before its leader can be reaped. After a close or a command's exit, the leader is
//! reaped and the guard drops in the same step, so that moment is a few instructions long.

use libc::pid_t;
use std::collections::BTreeSet;
use std::io;
use std::sync::{Mutex, MutexGuard};

/// The groups that are alive, or `Swept` once the Daemon is exiting.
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

/// Owns the process group led by one server, shell command or login shell. Dropping it kills the
/// group.
#[derive(Debug)]
pub struct GroupGuard {
    group: pid_t,
}

impl GroupGuard {
    /// Takes the group led by the child `leader`, which must have been spawned as its leader.
    /// It fails, with the group killed, when the Daemon is already exiting, and with nothing
    /// signalled when `leader` is not an id that can name a group.
    pub fn new(leader: u32) -> io::Result<Self> {
        let group = pid_t::try_from(leader)
            .ok()
            .filter(|group| *group > 1)
            .ok_or_else(|| io::Error::other("no usable process id"))?;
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

    /// Ends the group with `kill`, for an owner that has its own way to signal it and wants to
    /// hear why it failed. After the sweep, which has signalled it, `kill` does not run.
    pub(crate) fn kill_with(self, kill: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.end(|_| kill())
    }

    /// Takes the group out of the set and signals it, in one critical section, if it is still there.
    fn end(&self, kill: impl FnOnce(pid_t) -> io::Result<()>) -> io::Result<()> {
        match &mut *groups() {
            Groups::Live(live) => {
                if live.remove(&self.group) {
                    kill(self.group)
                } else {
                    Ok(())
                }
            }
            Groups::Swept => Ok(()),
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        let _ = self.end(|group| {
            kill_group(group);
            Ok(())
        });
    }
}

/// Signals the group of every live server and shell command and refuses new ones. It does not
/// wait, so the Daemon's exit is not delayed by them. The Daemon calls it on every way out it
/// handles, once no task can record a killed command's end as its result: the Session Logs are
/// closed (`miso_session::stop_saving`) or its runtime has ended. `kill -9` and SIGQUIT can leave
/// processes running. So can an exit in the moment one is being spawned, such as a server that
/// ignores the end of its input.
pub fn stop_all_process_groups() {
    let swept = std::mem::replace(&mut *groups(), Groups::Swept);
    if let Groups::Live(live) = swept {
        live.into_iter().for_each(kill_group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::shell::execute_shell;
    use crate::tools::shell_input::{ShellInput, ShellResult, parse_shell_input};
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    fn input(command: &str) -> ShellInput {
        parse_shell_input(&serde_json::json!({ "command": command }).to_string()).unwrap()
    }

    fn pid_in(path: &Path) -> Option<pid_t> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    fn alive(pid: pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// The sweep is process-wide and final, so it runs in a process of its own, which exits as
    /// the Daemon does, with no destructors run.
    #[tokio::test]
    #[ignore = "started by the test of the sweep, in a process of its own"]
    async fn the_sweep_child() {
        let root = PathBuf::from(std::env::var_os("MISO_TEST_ROOT").expect("run by the parent"));
        let running = input("sleep 300 & echo $! > sleep.pid; echo $$ > shell.pid; wait");
        let shell = Path::new("/bin/sh");
        let started = async {
            while pid_in(&root.join("shell.pid")).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        // A process whose guard has ended it, so the sweep must leave it: it was not signalled.
        let mut ended = std::process::Command::new(shell)
            .args(["-c", "read x; exit 7"])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        GroupGuard::new(ended.id())
            .unwrap()
            .kill_with(|| Ok(()))
            .unwrap();
        // Pinned, so that the command is still alive when the sweep runs.
        let command = execute_shell(&running, &root, shell);
        tokio::pin!(command);
        tokio::select! {
            result = &mut command => panic!("ended early: {result:?}"),
            () = started => {}
        }
        stop_all_process_groups();
        writeln!(ended.stdin.take().unwrap()).unwrap();
        assert_eq!(ended.wait().unwrap().code(), Some(7));
        // A command that starts after the sweep is refused.
        let late = execute_shell(&input("true"), &root, shell).await;
        assert!(matches!(late, ShellResult::Error { .. }), "{late:?}");
        std::process::exit(0);
    }

    #[test]
    fn the_sweep_ends_a_running_shell_command_and_its_child() {
        let root = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "mcp::process_group::tests::the_sweep_child",
            ])
            .env("MISO_TEST_ROOT", root.path())
            .output()
            .unwrap();

        let report = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{report}");
        for file in ["shell.pid", "sleep.pid"] {
            let pid = pid_in(&root.path().join(file)).expect("the command wrote its pid");
            let deadline = Instant::now() + Duration::from_secs(20);
            while alive(pid) {
                assert!(Instant::now() < deadline, "{file} {pid} is still alive");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
