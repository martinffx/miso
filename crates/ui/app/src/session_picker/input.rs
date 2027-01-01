//! Waiting for the keys the picker reads, in short steps that a signal or a vanished terminal
//! end. `crossterm::event::read` blocks until a key comes and never returns when the terminal
//! hangs up, so the picker waits on the terminal itself and reads only what is there.

use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// What one wait for input found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wake {
    /// There are bytes to read.
    Input,
    /// Nothing arrived in time: the caller waits again.
    Quiet,
    /// The quit flag is set, by a signal: the picker leaves without choosing.
    Quit,
    /// The terminal is gone: it hung up or its other end was closed. Reading it would return no
    /// bytes for ever, so waiting again would spin.
    Gone,
}

/// Waits up to `timeout` for input on `tty`, or for `quit` to be set. A signal ends the wait:
/// `poll` returns early (EINTR) and the flag it set is read at once.
pub(super) fn wait_for_input(
    tty: &impl AsRawFd,
    timeout: Duration,
    quit: &AtomicBool,
) -> io::Result<Wake> {
    if quit.load(Ordering::SeqCst) {
        return Ok(Wake::Quit);
    }
    let wake = poll(tty, timeout)?;
    Ok(if quit.load(Ordering::SeqCst) {
        Wake::Quit
    } else {
        wake
    })
}

fn poll(tty: &impl AsRawFd, timeout: Duration) -> io::Result<Wake> {
    let mut reading = libc::pollfd {
        fd: tty.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `reading` is one valid `pollfd`, the only memory `poll` touches.
    let ready = unsafe { libc::poll(&mut reading, 1, millis) };
    if ready < 0 {
        let error = io::Error::last_os_error();
        // A signal that cut the wait short is not a failure: the caller reads its quit flag.
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(Wake::Quiet)
        } else {
            Err(error)
        };
    }
    if ready == 0 {
        return Ok(Wake::Quiet);
    }
    // A closed pipe or a hung-up terminal reports `POLLHUP`, with `POLLIN` beside it: reading
    // then gives no bytes, so the wait ends instead of spinning on it.
    if reading.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Ok(Wake::Gone);
    }
    Ok(if reading.revents & libc::POLLIN != 0 {
        Wake::Input
    } else {
        Wake::Quiet
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::time::Instant;

    /// A pipe, which stands in for the terminal: a descriptor the wait watches the same way.
    fn pipe() -> (std::fs::File, std::fs::File) {
        use std::os::fd::FromRawFd;

        let mut ends = [0; 2];
        // SAFETY: both are valid for a descriptor.
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0, "create a pipe");
        // SAFETY: both are open and owned by nothing else, and a `File` closes one on drop.
        unsafe {
            (
                std::fs::File::from_raw_fd(ends[0]),
                std::fs::File::from_raw_fd(ends[1]),
            )
        }
    }

    /// A quit flag of this test's own: tests run side by side, so no flag is shared.
    fn waiting() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn bytes_to_read_wake_the_wait() {
        let (reading, mut writing) = pipe();
        let quit = waiting();
        writing.write_all(b"a").unwrap();

        assert_eq!(
            wait_for_input(&reading, Duration::from_millis(50), &quit).unwrap(),
            Wake::Input
        );
    }

    #[test]
    fn a_quiet_descriptor_ends_the_wait_when_the_time_is_up() {
        let (reading, _writing) = pipe();
        let quit = waiting();

        assert_eq!(
            wait_for_input(&reading, Duration::from_millis(20), &quit).unwrap(),
            Wake::Quiet
        );
    }

    #[test]
    fn a_closed_other_end_is_gone_rather_than_quiet() {
        let (reading, writing) = pipe();
        let quit = waiting();
        drop(writing);

        assert_eq!(
            wait_for_input(&reading, Duration::from_millis(50), &quit).unwrap(),
            Wake::Gone
        );
    }

    #[test]
    fn a_quit_flag_ends_the_wait_at_once() {
        let (reading, _writing) = pipe();
        let quit = waiting();
        quit.store(true, Ordering::SeqCst);

        let started = Instant::now();
        let wake = wait_for_input(&reading, Duration::from_secs(5), &quit).unwrap();

        assert_eq!(wake, Wake::Quit);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    /// The flag is set while the picker already waits: the wait is only as long as its timeout,
    /// so a signal is noticed within one.
    #[test]
    fn a_quit_flag_set_during_the_wait_is_seen_when_it_ends() {
        let (reading, _writing) = pipe();
        let quit = waiting();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(10));
                quit.store(true, Ordering::SeqCst);
            });
            assert_eq!(
                wait_for_input(&reading, Duration::from_millis(30), &quit).unwrap(),
                Wake::Quit
            );
        });
    }
}
