//! A request addressed to a child Session is answered by the child's loop, on what the child did,
//! and a retry of its id is answered once without acting again.
use super::super::harness::HoldTool;
use super::super::root_subagent_tests::{ChildProvider, RootProvider};
use super::request_replies::reply_of;
use super::*;
use crate::agent::protocol::{Decision, Reply, ReplySender};
use crate::agent::types::event::Rejection;
use crate::session_store::log::{LogLine, read_log};
use tokio::sync::oneshot;

/// A child provider whose first response is one call to the approval-gated `shell` tool.
struct ShellCallChild(std::sync::atomic::AtomicUsize);
impl Provider for ShellCallChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Box::pin(futures::stream::pending());
        }
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "shell-item".into(),
                call_id: "shell-call".into(),
                name: "shell".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "shell-item".into(),
                arguments: "{}".into(),
            },
            ProviderEvent::Done {
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

/// A child provider whose first response makes one call to the approval-gated `shell` tool and
/// whose second response completes, so the child finishes once the approval is answered.
struct FinishingShellChild(std::sync::atomic::AtomicUsize);
impl Provider for FinishingShellChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            return Box::pin(futures::stream::iter(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell-item".into(),
                    call_id: "shell-call".into(),
                    name: "shell".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell-item".into(),
                    arguments: "{}".into(),
                },
                ProviderEvent::Done {
                    stop_reason: crate::provider::types::StopReason::EndTurn,
                },
            ]));
        }
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::TextDelta("child done".into()),
            ProviderEvent::Done {
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

fn gated_shell() -> Arc<HoldTool> {
    Arc::new(HoldTool::new("shell").approval(shell_approval()))
}

fn rejected(reason: Rejection) -> Reply {
    Reply::Rejected { reason }
}

fn approve(tool_item_id: ItemId) -> Action {
    Action::ToolApproval {
        tool_item_id,
        decision: Decision::Approve { note: None },
    }
}

/// Sends `action` to Session `session_id` as request `request_id`.
fn request_to(
    harness: &LoopHarness,
    session_id: uuid::Uuid,
    request_id: uuid::Uuid,
    action: Action,
) -> oneshot::Receiver<Reply> {
    let (reply, receiver) = ReplySender::channel();
    harness.send_command(Command::Request {
        request_id,
        session_id,
        reply,
        action,
    });
    receiver
}

fn log_at(path: std::path::PathBuf) -> Vec<LogLine> {
    read_log(&path).unwrap()
}

/// The child's log once the writer has `expected` lines of request `id`: a reply is sent when its
/// batch is appended, before the writer has put it on disk.
async fn child_log_with(
    harness: &LoopHarness,
    child: uuid::Uuid,
    id: uuid::Uuid,
    expected: usize,
) -> Vec<LogLine> {
    let path = harness.store.child_log_path(harness.root, child);
    for _ in 0..300 {
        if let Ok(lines) = read_log(&path)
            && lines
                .iter()
                .filter(|line| line.request_id == Some(id))
                .count()
                >= expected
        {
            return lines;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    log_at(path)
}

/// A root whose child is waiting for approval of a `shell` call.
async fn root_with_waiting_child() -> (LoopHarness, Arc<HoldTool>, uuid::Uuid, ItemId) {
    let shell = gated_shell();
    let mut harness = LoopHarness::root(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(ShellCallChild(std::sync::atomic::AtomicUsize::new(0))),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(submit_action("delegate"));
    let session = harness
        .session_until(|session| {
            session
                .live()
                .children()
                .iter()
                .any(|(_, child)| !child.awaiting_approvals().is_empty())
        })
        .await;
    let (child, item) = session
        .live()
        .children()
        .iter()
        .find_map(|(id, child)| Some((*id, child.awaiting_approvals().first()?.id())))
        .unwrap();
    (harness, shell, child, item)
}

/// A root whose child has been launched and is still streaming its first response.
async fn root_with_streaming_child() -> (LoopHarness, uuid::Uuid) {
    let (launched, mut launches) = mpsc::unbounded_channel();
    let harness = LoopHarness::root(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(ChildProvider(launched)),
        Vec::new(),
    );
    harness.send(submit_action("delegate"));
    let (child, _, _) = tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
        .await
        .expect("the child launches")
        .expect("launch notice");
    (harness, child)
}

fn submit_action(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    }
}

#[tokio::test]
async fn an_approval_to_a_waiting_child_replies_accepted_with_the_childs_seqs() {
    let (mut harness, shell, child, item) = root_with_waiting_child().await;
    let id = uuid::Uuid::new_v4();

    let reply = reply_of(request_to(&harness, child, id, approve(item))).await;

    let Reply::Accepted { seqs, .. } = reply else {
        panic!("expected Accepted, got {reply:?}");
    };
    let child_log = child_log_with(&harness, child, id, seqs.clone().count()).await;
    let committed: Vec<_> = child_log
        .iter()
        .filter(|line| line.request_id == Some(id))
        .map(|line| line.seq)
        .collect();
    assert!(!committed.is_empty());
    assert_eq!(committed, seqs.collect::<Vec<_>>());
    // The root did not settle the request on delivery: nothing of it is in the root's log.
    harness.flush().await;
    let root_log = log_at(harness.store.log_path(harness.root));
    assert!(root_log.iter().all(|line| line.request_id != Some(id)));
    shell.entered.notified().await;
    shell.release.notify_one();
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_retried_approval_to_a_child_is_answered_once_and_does_not_act_twice() {
    let (mut harness, shell, child, item) = root_with_waiting_child().await;
    let id = uuid::Uuid::new_v4();

    let first = reply_of(request_to(&harness, child, id, approve(item))).await;
    shell.entered.notified().await;
    let retried = reply_of(request_to(&harness, child, id, approve(item))).await;

    assert!(matches!(first, Reply::Accepted { .. }), "{first:?}");
    assert_eq!(retried, first);
    assert_eq!(shell.executions(), 1);
    let Reply::Accepted { seqs, .. } = first else {
        unreachable!()
    };
    let child_log = child_log_with(&harness, child, id, seqs.clone().count()).await;
    let batch = child_log
        .iter()
        .filter(|line| line.request_id == Some(id))
        .count();
    assert_eq!(batch, seqs.count(), "the retry committed nothing");
    shell.release.notify_one();
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn an_approval_to_a_child_that_is_not_waiting_is_rejected_as_not_waiting() {
    let (mut harness, child) = root_with_streaming_child().await;

    let reply = reply_of(request_to(
        &harness,
        child,
        uuid::Uuid::new_v4(),
        approve(uuid::Uuid::new_v4()),
    ))
    .await;

    assert_eq!(reply, rejected(Rejection::NotWaiting));
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_non_approval_action_to_a_child_that_is_not_waiting_is_rejected_as_child_not_waiting() {
    let (mut harness, child) = root_with_streaming_child().await;
    let id = uuid::Uuid::new_v4();

    let reply = reply_of(request_to(
        &harness,
        child,
        id,
        Action::SetMode("plan".into()),
    ))
    .await;

    assert_eq!(reply, rejected(Rejection::ChildNotWaiting));
    // A retry of the refused request gets the same reply.
    let retried = reply_of(request_to(
        &harness,
        child,
        id,
        Action::SetMode("plan".into()),
    ))
    .await;
    assert_eq!(retried, reply);
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

/// A Cancel naming the latest turn of `child`, as the root's Session shows it.
fn cancel_of_child(harness: &LoopHarness, child: uuid::Uuid) -> Action {
    let session = harness.view().observe();
    let (_, child) = session
        .live()
        .children()
        .iter()
        .find(|(id, _)| *id == child)
        .expect("the root lists the child");
    super::super::harness::cancel_latest(child)
}

#[tokio::test]
async fn a_cancel_to_a_child_naming_another_turn_is_rejected_as_moved() {
    let (mut harness, child) = root_with_streaming_child().await;
    harness
        .session_until(|s| {
            s.live()
                .children()
                .iter()
                .any(|(id, c)| *id == child && !c.turns().is_empty())
        })
        .await;

    let reply = reply_of(request_to(
        &harness,
        child,
        uuid::Uuid::new_v4(),
        Action::Cancel {
            turn_id: uuid::Uuid::new_v4(),
        },
    ))
    .await;

    assert_eq!(reply, rejected(Rejection::TurnMoved));
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_cancel_to_a_child_that_already_finished_is_rejected_as_moved() {
    let (mut harness, child) = root_with_streaming_child().await;
    harness
        .session_until(|s| {
            s.live()
                .children()
                .iter()
                .any(|(id, c)| *id == child && !c.turns().is_empty())
        })
        .await;
    let current = cancel_of_child(&harness, child);

    let first = reply_of(request_to(
        &harness,
        child,
        uuid::Uuid::new_v4(),
        current.clone(),
    ))
    .await;
    assert!(matches!(first, Reply::Accepted { .. }), "{first:?}");
    harness
        .session_until(|s| {
            s.live().children().iter().any(|(id, c)| {
                *id == child && c.delegation().is_some_and(|d| d.outcome().is_some())
            })
        })
        .await;
    let again = reply_of(request_to(&harness, child, uuid::Uuid::new_v4(), current)).await;

    assert_eq!(again, rejected(Rejection::TurnMoved));
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

/// A Cancel addressed to a child is answered on the child's own effect: its id lands in the
/// child's log, not only in the root's.
#[tokio::test]
async fn a_cancel_to_a_child_is_answered_by_the_child_on_its_own_log() {
    let (mut harness, child) = root_with_streaming_child().await;
    harness
        .session_until(|s| {
            s.live()
                .children()
                .iter()
                .any(|(id, c)| *id == child && !c.turns().is_empty())
        })
        .await;
    let current = cancel_of_child(&harness, child);
    let id = uuid::Uuid::new_v4();

    let reply = reply_of(request_to(&harness, child, id, current)).await;

    let Reply::Accepted { ref seqs, .. } = reply else {
        panic!("expected Accepted, got {reply:?}");
    };
    let child_log = child_log_with(&harness, child, id, seqs.clone().count()).await;
    let committed = child_log
        .iter()
        .filter(|line| line.request_id == Some(id))
        .count();
    assert!(
        committed > 0,
        "the child answers the request on its own log"
    );
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

/// A child that has finished still answers a same-id retry with the reply it gave, so a retry
/// through the root does not flip an `Accepted` into a fresh rejection.
#[tokio::test]
async fn a_retry_after_the_child_finished_gets_the_original_acceptance() {
    let shell = gated_shell();
    let mut harness = LoopHarness::root(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(FinishingShellChild(std::sync::atomic::AtomicUsize::new(0))),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(submit_action("delegate"));
    let session = harness
        .session_until(|session| {
            session
                .live()
                .children()
                .iter()
                .any(|(_, child)| !child.awaiting_approvals().is_empty())
        })
        .await;
    let (child, item) = session
        .live()
        .children()
        .iter()
        .find_map(|(id, child)| Some((*id, child.awaiting_approvals().first()?.id())))
        .unwrap();
    let id = uuid::Uuid::new_v4();
    let first = reply_of(request_to(&harness, child, id, approve(item))).await;
    assert!(matches!(first, Reply::Accepted { .. }), "{first:?}");
    shell.entered.notified().await;
    shell.release.notify_one();
    // Wait for the coordinator to have imported the finished child, not only the child's own
    // settled publication: the terminal entry that answers the retry is written alongside it.
    harness
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;

    let retried = reply_of(request_to(&harness, child, id, approve(item))).await;

    assert_eq!(retried, first);
    assert_eq!(shell.executions(), 1, "the retry did not act again");
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}
