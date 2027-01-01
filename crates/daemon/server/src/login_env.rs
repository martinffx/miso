//! The environment of the user's login shell, for a Session that is woken with no Client.
//!
//! The shell has no terminal and starts from a few of the Daemon's variables. It changes into the
//! Launch Directory itself, so that directory hooks run, and writes its environment to a pipe of
//! its own, apart from whatever its startup files print.

use miso_core::project::ClientEnv;
use miso_core::spawn_lock::spawn_lock;
use miso_tools::GroupGuard;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::{Instant, timeout_at};

/// For both attempts together.
const LIMIT: Duration = Duration::from_secs(5);
/// The shell's descriptor for the variables. The script names it by path, since `sh` takes only one
/// digit after `>&`. macOS's bash closes 3 to 19 when it starts as an interactive login shell, and
/// startup files use the low ones themselves (`exec 9>lock`).
const PIPE_FD: i32 = 23;
/// Far more than an environment can be when it is passed to a program.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// What the shell gets of the Daemon's environment. The rest came from whichever Client started
/// the Daemon.
const INHERITED: [&str; 7] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TMPDIR",
    "XDG_RUNTIME_DIR",
];
const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Why no environment was read. It never holds output or values.
#[derive(Debug, thiserror::Error)]
#[error("login shell {} {failure}", shell.display())]
pub(crate) struct LoginEnvError {
    shell: PathBuf,
    failure: Failure,
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("could not be started: {0}")]
    NotStarted(io::Error),
    #[error("failed with {0}")]
    Exited(ExitStatus),
    #[error("timed out")]
    TimedOut,
    #[error("ended without printing the whole environment")]
    Incomplete,
    #[error("printed an environment that is too large")]
    TooLarge,
    #[error("could not be read: {0}")]
    Unreadable(io::Error),
}

/// Runs the shell of `own` as a login shell in `launch_directory` and returns the environment it
/// ends up with. `own` is the Daemon's environment.
pub(crate) async fn login_env(
    own: &ClientEnv,
    launch_directory: &Path,
) -> Result<ClientEnv, LoginEnvError> {
    login_env_within(LIMIT, own, launch_directory).await
}

async fn login_env_within(
    limit: Duration,
    own: &ClientEnv,
    launch_directory: &Path,
) -> Result<ClientEnv, LoginEnvError> {
    let shell = own.shell();
    let script = script(launch_directory);
    let start = Instant::now();
    // Some setups load only in an interactive shell, so that is tried first. It gets three fifths
    // of the time: one that hangs leaves the rest to the plain login shell, which also gets
    // whatever the first did not use.
    let interactive = attempt(
        own,
        &shell,
        &["-l", "-i", "-c"],
        &script,
        start + limit * 3 / 5,
    );
    if let Ok(env) = interactive.await {
        return Ok(env);
    }
    attempt(own, &shell, &["-l", "-c"], &script, start + limit)
        .await
        .map_err(|failure| LoginEnvError { shell, failure })
}

/// The script for sh, bash, zsh and fish. The extra NUL at the end marks the environment as
/// complete: a background process of a startup file can hold the pipe open for good. `test -p` stops
/// the script when a startup file has opened a file there, so the variables never reach a disk.
/// `>>` works where a startup file has set `noclobber`; bash then refuses `>` to this path on macOS.
/// What `cd` returns is ignored: a user's own `cd` can change directory and still report failure.
fn script(launch_directory: &Path) -> OsString {
    let mut script = b"cd '".to_vec();
    for &byte in launch_directory.as_os_str().as_bytes() {
        // Fish reads `\'` and `\\` inside single quotes too, so both are written outside them.
        if matches!(byte, b'\'' | b'\\') {
            script.extend([b'\'', b'\\', byte, b'\'']);
        } else {
            script.push(byte);
        }
    }
    script.extend_from_slice(
        format!(
            "'; command test -p /dev/fd/{PIPE_FD} && /usr/bin/env -0 >>/dev/fd/{PIPE_FD} \
             && command printf '\\000' >>/dev/fd/{PIPE_FD}"
        )
        .as_bytes(),
    );
    OsString::from_vec(script)
}

/// One run of the shell. Its whole process group is gone when this returns or is dropped.
async fn attempt(
    own: &ClientEnv,
    shell: &Path,
    flags: &[&str],
    script: &OsString,
    deadline: Instant,
) -> Result<ClientEnv, Failure> {
    let mut command = Command::new(shell);
    command.args(flags).arg(script).env_clear();
    command.envs(
        INHERITED
            .into_iter()
            .filter_map(|name| Some((name, own.get(name)?))),
    );
    command.env("PATH", PATH).env("TERM", "dumb");
    let home = own.get("HOME").filter(|home| !home.is_empty());
    command.current_dir(home.map_or(Path::new("/"), Path::new));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: `setsid` and `dup2` take integers, touch no memory and are async-signal-safe, which
    // is all `pre_exec` allows between fork and exec.
    unsafe {
        command.pre_exec(|| {
            // A session of its own has no terminal, not even `/dev/tty`. The pipe, which is on
            // standard output by now, moves aside, and output goes where errors go: nowhere.
            if libc::setsid() == -1 || libc::dup2(1, PIPE_FD) == -1 || libc::dup2(2, 1) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (mut child, group) = spawn(command).map_err(Failure::NotStarted)?;
    // Declared after the child, so that a drop kills the group before the shell can be reaped.
    let mut group = Some(group);
    let outcome = timeout_at(deadline, collect(&mut child, &mut group))
        .await
        .unwrap_or(Err(Failure::TimedOut));
    drop(group);
    // The group has been killed, so this only reaps the shell.
    let _ = child.wait().await;
    outcome
}

fn spawn(mut command: Command) -> io::Result<(Child, GroupGuard)> {
    // The `dup2` in the child would overwrite whatever std had on that descriptor, such as the
    // pipe on which it hears that the shell could not be started. Holding every free descriptor up
    // to it keeps std's pipes above it.
    let mut held = Vec::new();
    loop {
        let file = File::open("/dev/null")?;
        let descriptor = file.as_raw_fd();
        held.push(file);
        if descriptor >= PIPE_FD {
            break;
        }
    }
    let child = {
        let _alone = spawn_lock();
        command.spawn()?
    };
    let leader = child
        .id()
        .ok_or_else(|| io::Error::other("no process id"))?;
    let group = GroupGuard::new(leader)?;
    Ok((child, group))
}

/// Reads the variables while the shell runs, since they can be more than the pipe holds.
async fn collect(child: &mut Child, group: &mut Option<GroupGuard>) -> Result<ClientEnv, Failure> {
    let pipe = child.stdout.take().ok_or(Failure::Incomplete)?;
    let read = read_records(pipe);
    tokio::pin!(read);
    let records = tokio::select! {
        records = &mut read => records,
        _ = child.wait() => {
            // Whatever the shell left behind goes, which also closes its end of the pipe.
            *group = None;
            read.await
        }
    };
    match records {
        Ok(records) => Ok(parse(&records)),
        Err(Failure::Incomplete) => {
            let status = child.wait().await.map_err(Failure::Unreadable)?;
            Err(if status.success() {
                Failure::Incomplete
            } else {
                Failure::Exited(status)
            })
        }
        Err(failure) => Err(failure),
    }
}

/// Everything before the empty record.
async fn read_records(mut pipe: ChildStdout) -> Result<Vec<u8>, Failure> {
    let mut data = Vec::new();
    loop {
        let seen = data.len().saturating_sub(1);
        data.reserve(8 * 1024);
        let read = pipe
            .read_buf(&mut data)
            .await
            .map_err(Failure::Unreadable)?;
        if data.len() > MAX_BYTES {
            return Err(Failure::TooLarge);
        }
        if let Some(end) = data[seen..].windows(2).position(|pair| pair == [0, 0]) {
            data.truncate(seen + end);
            return Ok(data);
        }
        if read == 0 {
            return Err(Failure::Incomplete);
        }
    }
}

fn parse(records: &[u8]) -> ClientEnv {
    ClientEnv::from_vars(records.split(|&byte| byte == 0).filter_map(|record| {
        let equals = record.iter().position(|&byte| byte == b'=')?;
        let text = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
        Some((text(&record[..equals]), text(&record[equals + 1..])))
    }))
}

#[cfg(test)]
mod tests;
