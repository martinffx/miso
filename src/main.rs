use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

static TRACING_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

fn init_tracing(config: &miso::config::Config) {
    // Priority: RUST_LOG env var > config.log_level > "info"
    let log_level = std::env::var("RUST_LOG").unwrap_or_else(|_| config.log_level.clone());

    let env_filter = EnvFilter::new(&log_level);

    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("miso.log")
        .expect("Failed to open miso.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file);

    TRACING_GUARD
        .set(guard)
        .expect("Failed to set tracing guard");

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt::layer().with_writer(non_blocking).with_ansi(false))
        .init();
    tracing::info!("tracing initialized");
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let command = miso::cli::parse_from(std::env::args_os())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    match command {
        miso::cli::Command::Run => {}
        miso::cli::Command::AuthOpenAi => {
            return Err(std::io::Error::other(
                "miso auth openai is not implemented yet",
            ));
        }
        miso::cli::Command::AuthOpenRouter { .. } => {
            return Err(std::io::Error::other(
                "miso auth openrouter is not implemented yet",
            ));
        }
    }

    let config = miso::config::Config::load()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    init_tracing(&config);
    tracing::info!("main started");
    let theme = miso::ui::theme::resolve(&config.theme);
    miso::ui::theme::init_theme(theme);

    // Channel topology:
    // input task -> msg_tx -> App (input messages)
    // App -> agent_cmd_tx -> agent task (commands)
    // agent task -> agent_event_tx -> App (events)
    let (msg_tx, msg_rx) = mpsc::unbounded_channel();
    let (agent_cmd_tx, agent_cmd_rx) = mpsc::unbounded_channel();
    let (agent_event_tx, agent_event_rx) = mpsc::channel(64);

    let running = Arc::new(AtomicBool::new(true));
    let running_input = running.clone();
    let msg_tx_input = msg_tx.clone();
    let input_handle = tokio::task::spawn_blocking(move || {
        miso::ui::input::input_task(running_input, msg_tx_input);
    });

    // Spawn the agent loop task
    let provider = miso::provider::openai::OpenAiProvider::new(&config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let initial_settings = miso::agent::types::CallSettings {
        model: config.model.clone(),
        reasoning_effort: config.reasoning_effort,
    };
    let agent_handle = tokio::spawn(miso::agent::loop_task::agent_task(
        agent_cmd_rx,
        agent_event_tx,
        provider,
        initial_settings,
    ));

    tracing::info!("creating app");
    let mut app = miso::ui::app::App::new(msg_rx, agent_event_rx, agent_cmd_tx)?;
    tracing::info!("app created, running");
    app.run().await?;
    tracing::info!("app finished");

    // Clean shutdown
    drop(app);
    running.store(false, Ordering::Relaxed);
    let _ = msg_tx.send(miso::msg::Msg::Quit);
    let (input_result, agent_result) = tokio::join!(input_handle, agent_handle);
    if let Err(err) = input_result {
        tracing::error!(error = %err, "input task failed");
    }
    if let Err(err) = agent_result {
        tracing::error!(error = %err, "agent task failed");
    }

    Ok(())
}
