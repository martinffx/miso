use std::io;

use tokio::task::JoinHandle;

use crate::agent::loop_task::agent_task;
use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::CallSettings;
use crate::config::Config;
use crate::provider::factory::ActiveProvider;
use crate::ui::realm::{AgentCommandSink, AgentEventReceiver, Model, StartupSelectionMetadata};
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
        config: &Config,
    ) -> io::Result<Self> {
        Ok(Self {
            ui: MisoUi {
                theme,
                selection_metadata: StartupSelectionMetadata {
                    provider_profile: config.provider.clone(),
                    current_model: config.model.clone(),
                    current_theme: config.theme.clone(),
                    current_working_directory: std::env::current_dir()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|_| ".".to_string()),
                },
            },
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
    selection_metadata: StartupSelectionMetadata,
}

impl MisoUi {
    pub async fn run(
        self,
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
    ) -> io::Result<()> {
        let theme = self.theme;
        let selection_metadata = self.selection_metadata;
        tokio::task::spawn_blocking(move || {
            let mut model =
                Model::new_with_io(command_sink, agent_events, theme, selection_metadata)?;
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
    fn app_construction_passes_startup_metadata_into_ui_state() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let config = Config {
            provider: crate::config::OPENROUTER_PROVIDER.to_string(),
            model: "moonshotai/kimi-k2.6".to_string(),
            theme: "catppuccin".to_string(),
            ..Config::default()
        };

        let app = MisoApp::new(
            crate::ui::theme::default_theme(),
            provider,
            CallSettings::with_model("moonshotai/kimi-k2.6"),
            &config,
        )
        .unwrap();

        assert_eq!(
            app.ui.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            app.ui.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
        assert_eq!(app.ui.selection_metadata.current_theme, "catppuccin");
        assert!(
            !app.ui
                .selection_metadata
                .current_working_directory
                .is_empty()
        );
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

        let agent = MisoAgent::new(provider, settings);

        assert_eq!(agent.initial_settings.model, "o3-mini");
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }
}
