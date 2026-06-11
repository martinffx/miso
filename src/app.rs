use std::io;

use tokio::task::JoinHandle;

use crate::agent::loop_task::agent_task;
use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::CallSettings;
use crate::provider::factory::ActiveProvider;
use crate::ui::realm::agent_events::AgentEventReceiver;
use crate::ui::realm::model::Model;
use crate::ui::realm::types::AgentCommandSink;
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
    ) -> io::Result<Self> {
        Ok(Self {
            ui: MisoUi { theme },
            agent: MisoAgent::new(provider, initial_settings),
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
}

impl MisoAgent {
    pub fn new(provider: ActiveProvider, initial_settings: CallSettings) -> Self {
        Self {
            provider,
            initial_settings,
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

        let agent = MisoAgent::new(provider, settings);

        assert_eq!(agent.initial_settings.model, "o3-mini");
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }
}
