use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = miso::config::Config::load();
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

    let mut app = miso::ui::app::App::new(msg_rx, cmd_tx)?;
    app.run().await?;

    // Clean shutdown
    drop(app);
    running.store(false, Ordering::Relaxed);
    let _ = msg_tx.send(miso::msg::Msg::Quit);
    let _ = tokio::join!(input_handle, executor_handle);

    Ok(())
}
