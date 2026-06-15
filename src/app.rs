use std::io;
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::agent::loop_task::agent_task;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::{SessionRuntime, SessionRuntimeError, StartupSessionMode};
use crate::agent::types::{CallSettings, Session};
use crate::provider::factory::ActiveProvider;
use crate::session_store::{SessionStore, SessionStoreError};
use crate::ui::realm::{AgentCommandSink, AgentEventReceiver, Model};
use crate::ui::theme::UiTheme;

pub struct MisoApp {
    ui: MisoUi,
    agent: MisoAgent,
}

impl MisoApp {
    pub fn new(
        theme: UiTheme,
        provider: ActiveProvider,
        initial_settings: CallSettings,
        session_store: SessionStore,
        startup_mode: StartupSessionMode,
    ) -> io::Result<Self> {
        Ok(Self {
            ui: MisoUi { theme },
            agent: MisoAgent::new(provider, initial_settings, session_store, startup_mode)?,
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let (agent_cmd_tx, agent_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent_event_tx, agent_event_rx) = tokio::sync::mpsc::channel(64);
        let shutdown_tx = agent_cmd_tx.clone();

        let mut agent_handle = self.agent.spawn(agent_cmd_rx, agent_event_tx);
        let ui_result = self.ui.run(agent_cmd_tx, agent_event_rx).await;

        let _ = shutdown_tx.send(Command::Shutdown);
        match tokio::time::timeout(Duration::from_millis(250), &mut agent_handle).await {
            Ok(join_result) => {
                match join_result {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::error!(error = %err, "agent task failed");
                        if ui_result.is_ok() {
                            return Err(io::Error::other(format!("agent task failed: {err}")));
                        }
                    }
                    Err(err) if !err.is_cancelled() => {
                        tracing::error!(error = %err, "agent task failed");
                        if ui_result.is_ok() {
                            return Err(io::Error::other(format!("agent task failed: {err}")));
                        }
                    }
                    Err(_) => {}
                }
            }
            Err(_) => {
                tracing::warn!("agent shutdown timed out; aborting task");
                agent_handle.abort();
                let _ = agent_handle.await;
            }
        }

        ui_result
    }
}

pub struct MisoUi {
    theme: UiTheme,
}

impl MisoUi {
    pub async fn run(
        self,
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
    ) -> io::Result<()> {
        let theme = self.theme;
        tokio::task::spawn_blocking(move || {
            let mut model = Model::new_with_io(command_sink, agent_events, theme)?;
            model.run()
        })
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
    }
}

pub struct MisoAgent {
    provider: ActiveProvider,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
}

impl MisoAgent {
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        session_store: SessionStore,
        startup_mode: StartupSessionMode,
    ) -> io::Result<Self> {
        let (session_runtime, initial_session) =
            SessionRuntime::start(session_store, startup_mode).map_err(map_session_runtime_error)?;
        Ok(Self {
            provider,
            initial_settings,
            initial_session,
            session_runtime,
        })
    }

    fn spawn(
        self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
        event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> JoinHandle<Result<(), AgentError>> {
        tokio::spawn(agent_task(
            command_rx,
            event_tx,
            self.provider,
            self.initial_settings,
            self.initial_session,
            self.session_runtime,
        ))
    }
}

fn map_session_runtime_error(err: SessionRuntimeError) -> io::Error {
    match err {
        SessionRuntimeError::Store(store_err) => map_session_store_error(store_err),
        SessionRuntimeError::NoStoredSessionForProject { .. } => {
            io::Error::new(io::ErrorKind::NotFound, err.to_string())
        }
    }
}

fn map_session_store_error(err: SessionStoreError) -> io::Error {
    match err {
        SessionStoreError::Io(err) => err,
        SessionStoreError::NotFound { .. } => io::Error::new(io::ErrorKind::NotFound, err),
        SessionStoreError::Parse(_) | SessionStoreError::Validation(_) => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use crate::auth::SecretValue;
    use crate::provider::openai::OpenAiProvider;
    use std::path::Path;

    fn session_store() -> SessionStore {
        SessionStore::new(std::env::temp_dir(), Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap())
    }

    #[test]
    fn miso_agent_uses_configured_call_settings() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let settings = CallSettings {
            model: "o3-mini".to_string(),
            reasoning_effort: Some(crate::agent::types::Effort::High),
        };

        let agent = MisoAgent::new(provider, settings, session_store(), StartupSessionMode::New)
            .unwrap();

        assert_eq!(agent.initial_settings.model, "o3-mini");
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }
}
