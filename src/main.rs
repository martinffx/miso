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

    TRACING_GUARD.set(guard).expect("Failed to set tracing guard");

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt::layer().with_writer(non_blocking).with_ansi(false))
        .init();
    tracing::info!("tracing initialized");
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = miso::config::Config::load();
    init_tracing(&config);
    tracing::info!("main started");
    let theme = miso::ui::theme::resolve(&config.theme);
    miso::ui::theme::init_theme(theme);

    let (msg_tx, msg_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let running = Arc::new(AtomicBool::new(true));
    let running_input = running.clone();
    let msg_tx_input = msg_tx.clone();
    let input_handle = tokio::task::spawn_blocking(move || {
        miso::ui::input::input_task(running_input, msg_tx_input);
    });
    let executor_handle =
        tokio::spawn(miso::agent::executor::executor_task(cmd_rx, msg_tx.clone()));

    tracing::info!("creating app");
    let mut app = miso::ui::app::App::new(msg_rx, cmd_tx)?;
    tracing::info!("app created, running");
    app.run().await?;
    tracing::info!("app finished");

    // Clean shutdown
    drop(app);
    running.store(false, Ordering::Relaxed);
    let _ = msg_tx.send(miso::msg::Msg::Quit);
    let _ = tokio::join!(input_handle, executor_handle);

    Ok(())
}
