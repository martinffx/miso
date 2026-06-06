use crate::cmd::Cmd;
use crate::msg::Msg;
use crate::ui::state::ToolOutput;
use tokio::sync::mpsc;
use tokio::time::{Duration, sleep};

pub async fn executor_task(
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    msg_tx: mpsc::UnboundedSender<Msg>,
) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::CallLlm { .. } => {
                // Stub: send a few tokens then complete
                let msg_tx = msg_tx.clone();
                tokio::spawn(async move {
                    let tokens = vec![
                        "Hello", ",", " world", "!", "\n", "This", " is", " a", " test", ".",
                    ];
                    for token in tokens {
                        let _ = msg_tx.send(Msg::TokenDelta(token.to_string()));
                        sleep(Duration::from_millis(50)).await;
                    }
                    let _ = msg_tx.send(Msg::TurnComplete);
                });
            }
            Cmd::RunTool(_, id) => {
                let msg_tx = msg_tx.clone();
                tokio::spawn(async move {
                    sleep(Duration::from_millis(100)).await;
                    let _ = msg_tx.send(Msg::ToolResult(
                        id,
                        ToolOutput {
                            stdout: "tool output".to_string(),
                            stderr: String::new(),
                            exit_code: 0,
                        },
                    ));
                });
            }
            Cmd::KillTool(_) => {
                // no-op in stub
            }
            Cmd::KillLlm => {
                // no-op in stub
            }
            Cmd::InsertHistory(lines) => {
                // TODO: insert into scrollback (T18)
                let _ = msg_tx.send(Msg::TokenDelta(format!(
                    "[inserted {} lines]\n",
                    lines.len()
                )));
            }
            Cmd::Quit => break,
        }
    }
}
