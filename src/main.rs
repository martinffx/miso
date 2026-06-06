use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let (msg_tx, msg_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let input_handle = tokio::spawn(miso::ui::input::input_task(msg_tx.clone()));
    let executor_handle =
        tokio::spawn(miso::agent::executor::executor_task(cmd_rx, msg_tx.clone()));

    let mut app = miso::ui::app::App::new(msg_rx, cmd_tx)?;
    app.run().await?;

    // Clean shutdown
    drop(app);
    let _ = msg_tx.send(miso::msg::Msg::Quit);
    let _ = tokio::join!(input_handle, executor_handle);

    Ok(())
}
