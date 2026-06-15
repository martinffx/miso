use std::io;

use tokio::task::JoinHandle;

use crate::agent::loop_task::agent_task;
use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::{CallSettings, Session};
use crate::provider::factory::ActiveProvider;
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
        initial_session: Option<Session>,
    ) -> io::Result<Self> {
        Ok(Self {
            ui: MisoUi { theme },
            agent: MisoAgent::new(provider, initial_settings, initial_session),
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let (agent_cmd_tx, agent_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent_event_tx, agent_event_rx) = tokio::sync::mpsc::channel(64);

        let agent_handle = self.agent.spawn(agent_cmd_rx, agent_event_tx);
        let ui_result = self.ui.run(agent_cmd_tx, agent_event_rx).await;

        agent_handle.abort();
        if let Err(err) = agent_handle.await
            && !err.is_cancelled()
        {
            tracing::error!(error = %err, "agent task failed");
            if ui_result.is_ok() {
                return Err(io::Error::other(format!("agent task failed: {err}")));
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
    initial_session: Option<Session>,
}

impl MisoAgent {
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        initial_session: Option<Session>,
    ) -> Self {
        Self {
            provider,
            initial_settings,
            initial_session,
        }
    }

    fn spawn(
        self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
        event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> JoinHandle<()> {
        tokio::spawn(agent_task(
            command_rx,
            event_tx,
            self.provider,
            self.initial_settings,
            self.initial_session,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;
    use crate::provider::openai::OpenAiProvider;

    #[test]
    fn miso_agent_uses_configured_call_settings() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let settings = CallSettings {
            model: "o3-mini".to_string(),
            reasoning_effort: Some(crate::agent::types::Effort::High),
        };

        let agent = MisoAgent::new(provider, settings, None);

        assert_eq!(agent.initial_settings.model, "o3-mini");
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }
}
