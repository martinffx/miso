//! Starting a stdio server and keeping its stderr in `miso.log`.

use super::process_group::GroupGuard;
use crate::agent::mcp_permissions::ServerName;
use crate::project::ClientEnv;
use process_wrap::tokio::{CommandWrap, KillOnDrop, ProcessGroup};
use rmcp::transport::TokioChildProcess;
use std::io;
use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// The variables a server gets from the Client Environment. Others, such as credentials, are
/// not passed on.
const INHERITED_VARIABLES: [&str; 10] = [
    "HOME", "LOGNAME", "PATH", "SHELL", "USER", "LANG", "LC_ALL", "TERM", "TMPDIR", "TZ",
];
/// Longest stderr line logged, in bytes; the rest of a longer line is dropped.
const MAX_STDERR_LINE_BYTES: usize = 4096;

/// Starts the server in `workspace_root` and in its own process group. The child gets only the
/// inherited variables of `env`, then `vars`, and `command` is looked up on the `PATH` of `env`.
/// The guard kills the group when it is dropped, so the caller keeps it as long as the transport.
/// Its stderr is logged under `name` until it ends.
pub(super) fn spawn(
    name: &ServerName,
    command: &str,
    args: &[String],
    vars: &[(String, String)],
    workspace_root: &Path,
    env: &ClientEnv,
) -> io::Result<(TokioChildProcess, GroupGuard)> {
    let mut process = Command::new(command);
    process
        .args(args)
        .current_dir(workspace_root)
        .env_clear()
        .envs(
            INHERITED_VARIABLES
                .iter()
                .filter_map(|key| env.get(key).map(|value| (*key, value))),
        )
        .envs(vars.iter().map(|(key, value)| (key, value)));
    let mut wrapped = CommandWrap::from(process);
    wrapped.wrap(ProcessGroup::leader()).wrap(KillOnDrop);
    let (transport, stderr) = TokioChildProcess::builder(wrapped)
        .stderr(Stdio::piped())
        .spawn()?;
    // The guard comes first, so every way out from here kills the group. If it is refused, the
    // transport is dropped and `rmcp` cleans up the leader too.
    let guard = GroupGuard::new(
        transport
            .id()
            .ok_or_else(|| io::Error::other("no process id"))?,
    )?;
    if let Some(stderr) = stderr {
        tokio::spawn(log_stderr(name.clone(), stderr));
    }
    Ok((transport, guard))
}

/// Logs each stderr line, cut to `MAX_STDERR_LINE_BYTES`, until the stream ends. It always reads,
/// so a chatty server never blocks on a full pipe.
async fn log_stderr(name: ServerName, mut stderr: impl tokio::io::AsyncRead + Unpin) {
    let mut chunk = [0u8; 4096];
    let mut line = Vec::new();
    let mut clipped = false;
    loop {
        let read = match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        for &byte in &chunk[..read] {
            if byte == b'\n' {
                log_line(&name, &line, clipped);
                line.clear();
                clipped = false;
            } else if line.len() < MAX_STDERR_LINE_BYTES {
                line.push(byte);
            } else {
                clipped = true;
            }
        }
    }
    log_line(&name, &line, clipped);
}

fn log_line(name: &ServerName, line: &[u8], clipped: bool) {
    let text = String::from_utf8_lossy(line);
    let text = text.trim_end_matches('\r');
    if text.is_empty() {
        return;
    }
    let more = if clipped { " [line cut]" } else { "" };
    tracing::info!(server = %name, "mcp stderr: {text}{more}");
}
