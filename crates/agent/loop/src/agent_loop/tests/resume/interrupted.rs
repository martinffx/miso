//! What the model is told of a call a restart interrupted, and a message cut off before it was
//! Ready.

use super::*;

const NOTE: &str = "may have partially run";

/// A root cut off while an approved shell call runs, with `meanwhile` done first.
async fn cut_off_during_a_shell_call(
    offered: Vec<Arc<dyn Tool>>,
    shell: &Arc<HoldTool>,
    asked: &[(&str, &str)],
    meanwhile: impl AsyncFnOnce(&mut LoopHarness),
) -> Restart {
    let (mut first, mut calls) = root_with_scripted_children(offered).await;
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, asked);
    let waiting = first
        .session_until(|session| {
            statuses(session).first() == Some(&ToolItemStatus::AwaitingApproval)
        })
        .await;
    approve(&first, items(&waiting)[0].id());
    soon(shell.entered.notified()).await;
    meanwhile(&mut first).await;
    Restart::of(&first).await
}

async fn queue_a_message(first: &mut LoopHarness) {
    submit(first, "queued-meanwhile");
    first.session_until(Session::has_ready_user_turn).await;
}

#[tokio::test]
async fn a_message_queued_during_a_cut_off_call_goes_with_what_the_model_is_told() {
    let shell = shell_tool();
    let restart = cut_off_during_a_shell_call(
        tools(&[&shell]),
        &shell,
        &[("shell", "{}")],
        queue_a_message,
    )
    .await;

    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&shell_tool()]));
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, NOTE), 1);
    assert_eq!(times(&prompt, "queued-meanwhile"), 1);
}

#[tokio::test]
async fn a_result_waiting_on_a_cut_off_call_goes_with_what_the_model_is_told() {
    let shell = shell_tool();
    let restart = cut_off_during_a_shell_call(
        tools(&[&shell]),
        &shell,
        &[("shell", "{}")],
        async |first| {
            finish(first, "the-finding");
            first
                .session_until(|session| results(session) == [ResultDeliveryState::Pending])
                .await;
        },
    )
    .await;

    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&shell_tool()]));
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, NOTE), 1);
    assert_eq!(times(&prompt, "the-finding"), 1);
}

#[tokio::test]
async fn a_queued_message_goes_with_the_note_once_a_rerun_call_settles() {
    let shell = shell_tool();
    let read = Arc::new(HoldTool::new("read"));
    let restart = cut_off_during_a_shell_call(
        tools(&[&shell, &read]),
        &shell,
        &[("shell", "{}"), ("read", "{}")],
        async |first| {
            soon(read.entered.notified()).await;
            queue_a_message(first).await;
        },
    )
    .await;

    let read = Arc::new(HoldTool::new("read"));
    read.release.notify_one();
    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&shell_tool(), &read]));
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, NOTE), 1);
    assert_eq!(times(&prompt, "queued-meanwhile"), 1);
}

#[tokio::test]
async fn a_second_restart_during_a_later_answer_keeps_a_queued_message_waiting() {
    let shell = shell_tool();
    let restart =
        cut_off_during_a_shell_call(tools(&[&shell]), &shell, &[("shell", "{}")], async |_| {})
            .await;
    let read = Arc::new(HoldTool::new("read"));
    read.release.notify_one();
    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&shell_tool(), &read]));
    let (_, call) = next_call(&mut calls).await;
    call.send(ProviderEvent::TextDelta("checking".into()))
        .unwrap();
    call_tools(&call, &[("read", "{}")]);
    let _later_answer = next_call(&mut calls).await;
    queue_a_message(&mut second).await;
    let restart = Restart::of(&second).await;

    let (third_provider, mut calls) = provider();
    let _third = restart.start(third_provider, tools(&[&shell_tool()]));
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, NOTE), 1);
    assert_eq!(times(&prompt, "queued-meanwhile"), 0);
}

#[derive(Debug, Clone, Copy)]
enum Ending {
    Steered,
    Failed,
    Cancelled,
}

#[tokio::test]
async fn a_continued_turn_keeps_the_note_however_it_later_ends() {
    for ending in [Ending::Steered, Ending::Failed, Ending::Cancelled] {
        let shell = shell_tool();
        let restart =
            cut_off_during_a_shell_call(tools(&[&shell]), &shell, &[("shell", "{}")], async |_| {})
                .await;
        let (second_provider, mut calls) = provider();
        let mut second = restart.start(second_provider, tools(&[&shell_tool()]));
        let (prompt, call) = next_call(&mut calls).await;
        assert_eq!(times(&prompt, NOTE), 1, "{ending:?}");
        call.send(ProviderEvent::TextDelta("so".into())).unwrap();
        second
            .session_until(|session| last_answer(session) == Some(TurnStatus::Streaming))
            .await;

        match ending {
            Ending::Steered => {
                queue_a_message(&mut second).await;
                second.send(Action::SendQueued);
            }
            Ending::Failed => call
                .send(ProviderEvent::Error(
                    miso_core::provider::types::ProviderError::Parse("broke".into()),
                ))
                .unwrap(),
            Ending::Cancelled => second.send(second.cancel_action()),
        }
        second
            .session_until(|session| {
                session
                    .turns()
                    .iter()
                    .filter_map(|turn| turn.as_assistant())
                    .any(|turn| turn.status() == TurnStatus::Interrupted)
            })
            .await;
        if !matches!(ending, Ending::Steered) {
            submit(&second, "next");
        }

        let (prompt, _) = next_call(&mut calls).await;
        assert_eq!(times(&prompt, NOTE), 1, "{ending:?}");
    }
}

/// A `shell` tool that ends as interrupted as soon as it is cancelled.
struct Obeys(Arc<HoldTool>, tokio::sync::Notify);

#[async_trait::async_trait]
impl Tool for Obeys {
    fn definition(&self) -> &miso_core::tool::ToolDefinition {
        self.0.definition()
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: miso_core::tool::ToolContext,
    ) -> Result<miso_core::tool::ToolOutput, miso_core::tool::ToolError> {
        context
            .permission(miso_core::tool::GateRequest::new(arguments))
            .await?;
        self.1.notify_one();
        context.cancelled().await;
        Err(miso_core::tool::ToolError::cancelled())
    }
}

#[tokio::test]
async fn send_now_on_a_running_call_says_nothing_of_a_restart() {
    let tool = Arc::new(Obeys(shell_tool(), tokio::sync::Notify::new()));
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, vec![tool.clone()], RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("shell", "{}")]);
    soon(tool.1.notified()).await;
    queue_a_message(&mut first).await;
    first.send(Action::SendQueued);

    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(statuses(&first.session()), [ToolItemStatus::Interrupted]);
    assert_eq!(times(&prompt, "queued-meanwhile"), 1);
    assert_eq!(times(&prompt, "restart of Miso"), 0);
}

/// Drops what the log of `restart` holds after the batch that created the last message.
fn cut_after_the_pending_batch(restart: &Restart) {
    let path = restart.store.log_path(restart.id);
    let log = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = log.split_inclusive('\n').collect();
    let pending = lines
        .iter()
        .rposition(|line| line.contains(r#""status":"Pending""#))
        .expect("the message is logged");
    let end = pending
        + lines[pending..]
            .iter()
            .position(|line| line.contains(r#""end":true"#))
            .unwrap();
    std::fs::write(path, lines[..=end].concat()).unwrap();
}

#[tokio::test]
async fn a_message_cut_off_before_it_was_ready_is_sent_in_its_mode() {
    for idle in [false, true] {
        let (first_provider, mut calls) = provider();
        let mut first = root(first_provider, vec![write_tool().1], RootOptions::default());
        if idle {
            submit(&first, "hello");
            answer(&next_call(&mut calls).await.1, "hi");
            first
                .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
                .await;
        }
        enter_plan_mode(&mut first).await;
        submit(&first, "go-on");
        next_call(&mut calls).await;
        let restart = Restart::of(&first).await;
        cut_after_the_pending_batch(&restart);

        let (second_provider, mut calls) = provider();
        let _second = restart.start(second_provider, vec![write_tool().1]);
        let (prompt, _) = next_call(&mut calls).await;

        assert_eq!(times(&prompt, "go-on"), 1, "idle: {idle}");
        assert!(!offers_write(&prompt), "idle: {idle}");
    }
}

#[tokio::test]
async fn a_command_waiting_behind_another_is_answered_after_a_restart() {
    let read = Arc::new(HoldTool::new("read"));
    let shell = Arc::new(HoldTool::new("shell"));
    let (first_provider, mut calls) = provider();
    let mut first = root(
        first_provider,
        tools(&[&read, &shell]),
        RootOptions::default(),
    );
    let run = |first: &LoopHarness, command: &str| {
        first.send(Action::SubmitShell {
            submission_id: uuid::Uuid::new_v4(),
            command: command.into(),
        });
    };
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    soon(read.entered.notified()).await;
    run(&first, "first-command");
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    first.session_until(Session::has_recorded_user_turn).await;
    run(&first, "second-command");
    soon(shell.entered.notified()).await;
    // The turn ends for the first command, and the call waits for the second.
    read.release.notify_one();
    first
        .session_until(|session| last_answer(session) == Some(TurnStatus::Interrupted))
        .await;
    let restart = Restart::of(&first).await;

    let again = Arc::new(HoldTool::new("shell"));
    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&read, &again]));
    let (prompt, _) = next_call(&mut calls).await;

    assert!(times(&prompt, "first-command") > 0);
    assert!(times(&prompt, "second-command") > 0);
    assert_eq!(again.executions(), 0);
}
