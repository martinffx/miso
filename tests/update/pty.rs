//! A process on a pseudo-terminal of its own, driven as a user at the terminal would. Every wait
//! has a timeout.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use super::harness::WAIT;

/// The process, killed when this drops, and its terminal.
pub(crate) struct Pty {
    child: Child,
    master: File,
    output: Receiver<Vec<u8>>,
    /// What was written and no `wait_for` has returned yet.
    unread: Vec<u8>,
}

impl Pty {
    /// Starts `command` with a new terminal as its stdio and controlling terminal, 120 by 40.
    pub(crate) fn spawn(mut command: Command) -> Self {
        let (master, slave) = open_pty();
        let stdio = || slave.try_clone().expect("clone the terminal");
        command.stdin(stdio()).stdout(stdio()).stderr(stdio());
        // SAFETY: `setsid` and `ioctl` are async-signal-safe, which is all `pre_exec` allows.
        unsafe {
            command.pre_exec(|| {
                // Stdin is the terminal by now.
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().expect("spawn on the terminal");
        let mut reading = master.try_clone().expect("clone the terminal");
        let (sent, output) = channel();
        // Always reading, so the process never blocks on a full terminal. The read fails once
        // nothing holds the other end.
        std::thread::spawn(move || {
            let mut bytes = [0u8; 4096];
            while let Ok(count @ 1..) = reading.read(&mut bytes) {
                if sent.send(bytes[..count].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            master,
            output,
            unread: Vec::new(),
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn type_in(&mut self, keys: &str) {
        self.master
            .write_all(keys.as_bytes())
            .expect("type at the terminal");
    }

    /// Waits until `text` is written, and returns what was written up to and including it.
    pub(crate) fn wait_for(&mut self, text: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let found = self
                .unread
                .windows(text.len())
                .position(|window| window == text.as_bytes());
            if let Some(at) = found {
                let read: Vec<u8> = self.unread.drain(..at + text.len()).collect();
                return String::from_utf8_lossy(&read).into_owned();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.unread.extend(bytes),
                Err(error) => panic!(
                    "no {text:?} on the terminal ({error}): {:?}",
                    String::from_utf8_lossy(&self.unread)
                ),
            }
        }
    }

    /// Waits until each of `texts` is written, in whatever order, and returns what was.
    pub(crate) fn wait_for_all(&mut self, texts: &[&str]) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let read = String::from_utf8_lossy(&self.unread);
            if texts.iter().all(|text| read.contains(text)) {
                let read = read.into_owned();
                self.unread.clear();
                return read;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.unread.extend(bytes),
                Err(error) => panic!("not all of {texts:?} on the terminal ({error}): {read:?}"),
            }
        }
    }

    pub(crate) fn wait_exit(&mut self) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                started.elapsed() < WAIT,
                "the process on the terminal exits"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The two ends of a new terminal, neither inherited by a process that is not given it.
fn open_pty() -> (File, OwnedFd) {
    let (mut master, mut slave) = (0, 0);
    let mut size = libc::winsize {
        ws_row: 40,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: both descriptors and the size are valid for the call; the rest asks for defaults.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    };
    assert_eq!(opened, 0, "openpty: {}", io::Error::last_os_error());
    // SAFETY: `openpty` returned two open descriptors that nothing else owns.
    let ends = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [ends.0.as_raw_fd(), ends.1.as_raw_fd()] {
        // SAFETY: the descriptor is open.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    ends
}
