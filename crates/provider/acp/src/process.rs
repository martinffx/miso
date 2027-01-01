//! One stdio transport per external conversation.

use super::updates::Updates;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::SessionNotification;
use agent_client_protocol::{Agent, ByteStreams, Client};
use miso_core::config::AcpProfile;
use miso_core::project::ClientEnv;
use miso_core::spawn_lock::spawn_lock;
use process_wrap::tokio::{CommandWrap, KillOnDrop, ProcessSession};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

pub(crate) struct Process {
    pub(crate) connection: ConnectionTo<Agent>,
    pub(crate) updates: Updates,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Process {
    pub(crate) async fn start(
        profile: &AcpProfile,
        cwd: &Path,
        env: &ClientEnv,
        lease: Option<oneshot::Sender<()>>,
    ) -> Result<Self, String> {
        let mut command = Command::new(profile.command());
        command
            .args(profile.args())
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter())
            .env_remove(miso_core::acp::Relay::KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut wrapped = CommandWrap::from(command);
        wrapped.wrap(ProcessSession).wrap(KillOnDrop);
        let mut child = {
            let _alone = spawn_lock();
            wrapped.spawn().map_err(|e| {
                format!(
                    "{}: could not start ACP agent ({})",
                    profile.command(),
                    e.kind()
                )
            })?
        };
        let stdin = child.stdin().take().ok_or("ACP agent missing stdin")?;
        let stdout = child.stdout().take().ok_or("ACP agent missing stdout")?;
        let transport = ByteStreams::new(stdin.compat_write(), stdout.compat());
        let (ready, connected) = oneshot::channel();
        let (shutdown, shutdown_requested) = oneshot::channel::<()>();
        let (stop, stopping) = oneshot::channel::<()>();
        let updates = Updates::default();
        let incoming = updates.clone();
        let requests = updates.clone();
        // Dropping the owner, including a cancelled startup, also releases this task.
        let task = tokio::spawn(async move {
            // The Main process owns the relay lease, including during negotiation.
            let connection = Client
                .v1()
                .on_receive_request(
                    async move |request: agent_client_protocol::v1::schema::RequestPermissionRequest, responder, cx| {
                        let cancellation = responder.cancellation();
                        let pending = requests.permission(request, cancellation.clone()).await;
                        let owner = requests.clone();
                        cx.spawn(async move {
                            let choice = match pending {
                                Some((id, reply)) => tokio::select! {
                                    biased;
                                    () = cancellation.cancelled() => {
                                        owner.withdraw(id).await;
                                        None
                                    }
                                    result = reply => result.ok().flatten(),
                                },
                                None => None,
                            };
                            responder.respond(super::permission::response(choice))
                        })
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        incoming.receive(notification).await;
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .connect_with(transport, async move |cx: ConnectionTo<Agent>| {
                    let _ = ready.send(cx.clone());
                    tokio::select! {
                        _ = stopping => {},
                        _ = cx.incoming_closed() => {},
                    }
                    Ok(())
                });
            tokio::pin!(connection);
            tokio::select! {
                _ = shutdown_requested => {
                    let _ = stop.send(());
                    // The SDK may be draining a write to a CLI that stopped reading.
                    let _ = tokio::time::timeout(Duration::from_secs(1), &mut connection).await;
                    drop(lease);
                }
                _ = &mut connection => drop(lease),
                _ = child.wait() => {
                    drop(lease);
                    // A helper can inherit stdout. Stop the process group and let the
                    // SDK dispatch any final reply already written by the agent.
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(1), connection).await;
                    return;
                }
            }
            // EOF lets the agent save its conversation. Bound the wait for an unresponsive CLI.
            let exited = tokio::time::timeout(Duration::from_secs(1), child.wait())
                .await
                .is_ok();
            // Helpers may survive a clean exit with all pipes closed.
            let _ = child.start_kill();
            if !exited {
                let _ = child.wait().await;
            }
        });
        let connection = connected
            .await
            .map_err(|_| format!("{}: ACP connection closed", profile.command()))?;
        Ok(Self {
            connection,
            updates,
            shutdown,
            task,
        })
    }

    pub(crate) async fn close(self) {
        let _ = self.shutdown.send(());
        let _ = self.task.await;
    }
}
