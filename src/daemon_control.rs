//! `miso start`, `stop`, `restart` and `status`: the Daemon from the shell.
//!
//! None of them judges the Daemon's version, so they work on one this build cannot talk to.

use miso_client::{HelloResult, Started, StopOutcome};
use semver::Version;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What to do with the Daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Start,
    Stop,
    Restart,
    Status,
}

/// How long `stop` looks for a Daemon that a Client started again: one that does not know the
/// notice of a Deliberate Stop connects again at once.
const RETURN_WATCH: Duration = Duration::from_secs(1);
const RETURN_POLL: Duration = Duration::from_millis(50);

/// Runs `control` and returns the exit code. `exe` is the recorded path of this binary, which a
/// Daemon is started from.
pub fn run(control: Control, version: Version, exe: PathBuf) -> io::Result<i32> {
    match control {
        Control::Start => start(version, exe),
        Control::Stop => stop(version),
        Control::Restart => restart(version, exe),
        Control::Status => status(version),
    }
}

fn start(version: Version, exe: PathBuf) -> io::Result<i32> {
    let (started, daemon) =
        miso_client::start_daemon(version.clone(), exe).map_err(io::Error::other)?;
    say(match started {
        Started::Launched => "Started the miso daemon.",
        Started::AlreadyRunning => "The miso daemon is already running.",
    });
    say_other_build(&daemon, &version);
    Ok(0)
}

fn stop(version: Version) -> io::Result<i32> {
    let unfinished = match miso_client::stop_daemon(version.clone()).map_err(io::Error::other)? {
        // It holds the Instance Lock and does not listen.
        StopOutcome::NotRunning if miso_daemon::is_running()? => {
            return Err(io::Error::other(
                "the miso daemon is starting or stopping; try again in a moment",
            ));
        }
        StopOutcome::NotRunning => {
            say("No miso daemon is running.");
            return Ok(0);
        }
        StopOutcome::Stopped { unfinished } => unfinished,
    };
    say(&stopped_message(unfinished));
    let watched = Instant::now();
    while watched.elapsed() < RETURN_WATCH {
        if let Ok(Some(_)) = miso_client::hello_if_running(version.clone()) {
            return Err(io::Error::other(
                "an open miso started the daemon again; quit it, then run `miso stop`",
            ));
        }
        std::thread::sleep(RETURN_POLL);
    }
    Ok(0)
}

fn restart(version: Version, exe: PathBuf) -> io::Result<i32> {
    let was_running = miso_daemon::shutdown_if_running(version.clone())?;
    // An open miso may have started the new one already; either will do.
    let (_, daemon) = miso_client::start_daemon(version.clone(), exe).map_err(io::Error::other)?;
    say(if was_running {
        "Restarted the miso daemon."
    } else {
        "Started the miso daemon."
    });
    say_other_build(&daemon, &version);
    Ok(0)
}

fn status(version: Version) -> io::Result<i32> {
    let daemon = miso_client::hello_if_running(version.clone()).map_err(io::Error::other)?;
    let code = match &daemon {
        Some(daemon) => {
            say("running");
            say(&format!("version    {}", daemon.version));
            if daemon.version != version {
                say(&format!("this miso  {version}"));
            }
            0
        }
        None if miso_daemon::is_running()? => {
            say("starting or stopping");
            1
        }
        None => {
            say("stopped");
            1
        }
    };
    let socket = miso_core::fs_private::runtime_dir().join(miso_client::SOCKET_FILE);
    say(&format!("socket     {}", socket.display()));
    say(&format!(
        "log        {}",
        miso_core::config::log_path().display()
    ));
    Ok(code)
}

fn stopped_message(unfinished: Option<usize>) -> String {
    const STOPPED: &str = "Stopped the miso daemon.";
    const LATER: &str = "It continues when the daemon next starts.";
    match unfinished {
        Some(0) => STOPPED.to_owned(),
        Some(1) => format!("{STOPPED} 1 Session had unfinished work. {LATER}"),
        Some(n) => format!("{STOPPED} {n} Sessions had unfinished work. {LATER}"),
        // A Daemon older than the count.
        None => format!("{STOPPED} Any unfinished work continues when the daemon next starts."),
    }
}

/// Says so when the running Daemon is not this build.
fn say_other_build(daemon: &HelloResult, version: &Version) {
    if daemon.version != *version {
        say(&format!(
            "It runs {}, and this miso is {version}. Run `miso restart` to replace it.",
            daemon.version
        ));
    }
}

/// `println!` panics when stdout is closed.
fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::stopped_message;

    #[test]
    fn a_stop_says_how_many_sessions_had_unfinished_work() {
        assert_eq!(stopped_message(Some(0)), "Stopped the miso daemon.");
        assert!(stopped_message(Some(1)).contains("1 Session had"));
        assert!(stopped_message(Some(3)).contains("3 Sessions had"));
        assert!(stopped_message(None).contains("Any unfinished work"));
    }
}
