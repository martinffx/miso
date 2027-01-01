//! Starting a stdio server, ending it, and keeping its stderr in `miso.log`.

use super::HeldSlot;
use super::process_group::GroupGuard;
use miso_core::mcp_permissions::ServerName;
use miso_core::project::ClientEnv;
use miso_core::spawn_lock::spawn_lock;
use process_wrap::tokio::{CommandWrap, KillOnDrop, ProcessSession};
use rmcp::service::{RoleClient, RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::{TokioChildProcess, Transport};
use std::future::Future;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// The variables a server gets from the Client Environment. Others, such as credentials, are
/// not passed on.
const INHERITED_VARIABLES: [&str; 10] = [
    "HOME", "LOGNAME", "PATH", "SHELL", "USER", "LANG", "LC_ALL", "TERM", "TMPDIR", "TZ",
];
/// How long closing waits for the server to leave by itself. `rmcp` ends the server's input, waits
/// 3 s, sends SIGTERM to its group and waits again, which leaves 1 s before the kill.
const CLOSE_GRACE: Duration = Duration::from_secs(4);
/// Longest stderr line logged, in bytes; the rest of a longer line is dropped.
const MAX_STDERR_LINE_BYTES: usize = 4096;

/// A server's process and the guard of its process group, as one transport. Closing it gives the
/// server its grace, then kills what is left of its group; dropping it unclosed kills the group.
pub(super) struct ServerProcess {
    // First, so a transport dropped unclosed has its group killed before its leader is reaped.
    group: Option<GroupGuard>,
    process: TokioChildProcess,
    // Last, so the server's next process starts only once this one has ended or was killed.
    _slot: HeldSlot,
}

impl Transport<RoleClient> for ServerProcess {
    type Error = io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.process.send(item)
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        self.process.receive()
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        let closed = tokio::time::timeout(CLOSE_GRACE, self.process.close()).await;
        // Kills what is left of the group: a helper that outlived its server, or a server that
        // ignored its grace.
        self.group = None;
        closed.unwrap_or(Ok(()))
    }
}

/// Starts the server in `workspace_root` and in its own process group. The child gets only the
/// inherited variables of `env`, then `vars`, and `command` is looked up on the `PATH` of `env`.
/// The process holds `slot` while it lives. Its stderr is logged under `name` until it ends.
pub(super) fn spawn(
    name: &ServerName,
    command: &str,
    args: &[String],
    vars: &[(String, String)],
    slot: HeldSlot,
    workspace_root: &Path,
    env: &ClientEnv,
) -> io::Result<ServerProcess> {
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
    // A session of its own has no terminal, so nothing it runs can write to or wait on the user's.
    wrapped.wrap(ProcessSession).wrap(KillOnDrop);
    let builder = TokioChildProcess::builder(wrapped).stderr(Stdio::piped());
    // A server lives for the Session: forked while a Shell Call makes its pipes, it would keep them.
    let alone = spawn_lock();
    let (transport, stderr) = builder.spawn()?;
    drop(alone);
    // The guard comes first, so every way out from here kills the group. If it is refused, the
    // transport is dropped and `rmcp` cleans up the leader too.
    let group = GroupGuard::new(
        transport
            .id()
            .ok_or_else(|| io::Error::other("no process id"))?,
    )?;
    if let Some(stderr) = stderr {
        tokio::spawn(log_stderr(name.clone(), stderr));
    }
    Ok(ServerProcess {
        group: Some(group),
        process: transport,
        _slot: slot,
    })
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
