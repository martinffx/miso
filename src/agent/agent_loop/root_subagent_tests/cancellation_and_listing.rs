use super::*;
use crate::agent::types::Turn;
use crate::provider::types::ProviderEvent;
use std::pin::Pin;

struct ObservedChild(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
struct ObservedStream(Arc<tokio::sync::Notify>);
impl futures::Stream for ObservedStream {
    type Item = ProviderEvent;
    fn poll_next(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<ProviderEvent>> {
        std::task::Poll::Pending
    }
}
impl Drop for ObservedStream {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}
impl Provider for ObservedChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.1.notify_one();
        Box::pin(ObservedStream(self.0.clone()))
    }
}
#[tokio::test]
async fn root_cancel_reaches_children_before_root_committing_tool_finishes() {
    let child_dropped = Arc::new(tokio::sync::Notify::new());
    let child_started = Arc::new(tokio::sync::Notify::new());
    let child_provider = Arc::new(ObservedChild(child_dropped.clone(), child_started.clone()));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let commit: Arc<dyn crate::tool::Tool> = Arc::new(CommitTool {
        definition: crate::tool::ToolDefinition {
            name: "commit".into(),
            description: "test".into(),
            parameters: serde_json::json!({"type":"object"}),
            eligibility: crate::tool::ToolEligibility::AllModes,
            scope: crate::tool::ToolScope::AllSessions,
        },
        entered: entered.clone(),
        release: release.clone(),
    });
    let mut root = LoopHarness::root_with_options(
        RootProvider(AtomicUsize::new(0), true),
        child_provider,
        vec![commit],
        RootOptions {
            admission: Some(crate::tool::SharedAdmission::new(
                NonZeroUsize::new(1).unwrap(),
            )),
            script_child_events: false,
        },
    );
    root.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "delegate".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), child_started.notified())
        .await
        .unwrap();
    root.send(root.cancel_action());
    let cancelled =
        tokio::time::timeout(std::time::Duration::from_secs(1), child_dropped.notified()).await;
    assert!(!root.run_is_finished());
    release.notify_one();
    root.send_command(Command::Shutdown);
    root.run_ended().await.unwrap();
    assert!(
        cancelled.is_ok(),
        "child cancellation waited for root commit cleanup"
    );
}
#[tokio::test]
async fn a_late_child_version_from_a_root_the_loop_has_left_is_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let first = live.session().id();
    let late = ChildEvent::Session {
        delegating_session_id: first,
        session: terminal_child(
            first,
            RunOutcome::Completed {
                response: "r".into(),
            },
        ),
    };
    let current = ChildEvent::Session {
        delegating_session_id: first,
        session: terminal_child(
            first,
            RunOutcome::Completed {
                response: "r".into(),
            },
        ),
    };
    forward_child_event(current, &mut live, &LoopRules::None).unwrap();
    assert_eq!(live.session().live().children().len(), 1);

    live.begin_new_session(CallSettings::default()).await;
    assert!(live.session().live().children().is_empty());
    forward_child_event(late, &mut live, &LoopRules::None).unwrap();

    assert!(live.session().live().children().is_empty());
    assert_ne!(live.session().id(), first);
}

#[tokio::test]
async fn a_finished_child_is_listed_and_its_result_imported_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let root = live.session().id();
    let child = terminal_child(
        root,
        RunOutcome::Completed {
            response: "answer".into(),
        },
    );
    let finished = || ChildEvent::Finished {
        delegating_session_id: root,
        child_session_id: child.id(),
        result: Ok(child.clone()),
    };

    let first = forward_child_event(finished(), &mut live, &LoopRules::None).unwrap();
    let again = forward_child_event(finished(), &mut live, &LoopRules::None).unwrap();

    assert!(first, "the first delivery wakes the root");
    assert!(!again, "a repeated delivery does not");
    let delivered = live
        .session()
        .turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::DelegatedResult(_)))
        .count();
    assert_eq!(delivered, 1);
    assert_eq!(live.session().live().children().len(), 1);
}

/// A root that delegates on its first message to a child that never finishes by itself. The test
/// delivers child events itself through `send_child_event`, so it controls when a completion
/// arrives. `child_started` and `child_dropped` fire as that child's stream starts and drops.
struct RunningRoot {
    harness: LoopHarness,
    child_started: Arc<tokio::sync::Notify>,
    child_dropped: Arc<tokio::sync::Notify>,
}

fn start_delegating_root<P: Provider + Send + Sync + 'static>(provider: P) -> RunningRoot {
    let child_dropped = Arc::new(tokio::sync::Notify::new());
    let child_started = Arc::new(tokio::sync::Notify::new());
    let child_provider = Arc::new(ObservedChild(child_dropped.clone(), child_started.clone()));
    let harness = LoopHarness::root_with_options(
        provider,
        child_provider,
        Vec::new(),
        RootOptions {
            admission: Some(crate::tool::SharedAdmission::new(
                NonZeroUsize::new(1).unwrap(),
            )),
            script_child_events: true,
        },
    );
    seed(&harness.store, &harness.view().observe());
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "delegate".into(),
    });
    RunningRoot {
        harness,
        child_started,
        child_dropped,
    }
}

/// A finished child of `root`, saved so the root can list it.
fn finished_child(
    root: uuid::Uuid,
    store: &SessionStore,
    response: &str,
) -> (uuid::Uuid, ChildEvent) {
    let finished = terminal_child(
        root,
        RunOutcome::Completed {
            response: response.into(),
        },
    );
    let id = finished.id();
    seed(store, &finished);
    let event = ChildEvent::Finished {
        delegating_session_id: root,
        child_session_id: id,
        result: Ok(finished),
    };
    (id, event)
}

/// Waits until `calls` reaches `n`.
async fn calls_reach(calls: &AtomicUsize, n: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while calls.load(Ordering::SeqCst) < n {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// Counts the provider calls the root makes: the first spawns a child, every later one waits.
struct CountedRoot(Arc<AtomicUsize>);
impl Provider for CountedRoot {
    async fn stream(
        &self,
        id: uuid::Uuid,
        prompt: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            RootProvider(AtomicUsize::new(0), false)
                .stream(id, prompt, settings)
                .await
        } else {
            Box::pin(futures::stream::pending())
        }
    }
}

/// A Cancel and a child completion that are both ready when the loop next selects: the command is
/// served first, so the root cancels its children and the completion starts no new call.
#[tokio::test]
async fn cancel_arriving_with_a_child_completion_cancels_children_and_starts_no_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut root = start_delegating_root(CountedRoot(calls.clone()));
    // The child runs and the root's continuation call is streaming.
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        root.child_started.notified(),
    )
    .await
    .unwrap();
    calls_reach(&calls, 2).await;

    let (finished_id, finished) = finished_child(root.harness.root, &root.harness.store, "answer");
    // Neither send yields, so both are ready the next time the loop selects.
    root.harness.send(root.harness.cancel_action());
    root.harness.send_child_event(finished);

    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        root.child_dropped.notified(),
    )
    .await
    .expect("the root cancelled its running child");
    root.harness
        .session_until(|session| {
            session
                .live()
                .children()
                .iter()
                .any(|(known, _)| *known == finished_id)
        })
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the completion started no new provider call"
    );
    root.harness.send_command(Command::Shutdown);
    root.harness.run_ended().await.unwrap();
}

/// Spawns a child on the first call, ends the second call at once so the root goes idle with
/// the child still running, and reports the prompt of every later call.
struct IdleRoot(Arc<AtomicUsize>, mpsc::UnboundedSender<PromptProjection>);
impl Provider for IdleRoot {
    async fn stream(
        &self,
        id: uuid::Uuid,
        prompt: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => {
                RootProvider(AtomicUsize::new(0), false)
                    .stream(id, prompt, settings)
                    .await
            }
            1 => Box::pin(futures::stream::iter([
                ProviderEvent::TextDelta("waiting".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ])),
            _ => {
                let _ = self.1.send(prompt.clone());
                Box::pin(futures::stream::pending())
            }
        }
    }
}

/// A message and a child completion that are both ready while the root is idle: the command is
/// served first, so the message is accepted as an ordinary turn and the next call carries it.
/// (Served the other way round, the completion would start a call of its own, without the
/// message, which would be queued as Steering behind it.)
#[tokio::test]
async fn message_arriving_with_a_child_completion_in_idle_starts_the_call_with_the_message() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (prompts, mut prompt_rx) = mpsc::unbounded_channel();
    let mut root = start_delegating_root(IdleRoot(calls.clone(), prompts));
    // The child runs and the root's second call has ended: the root is idle.
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        root.child_started.notified(),
    )
    .await
    .unwrap();
    calls_reach(&calls, 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let (_, finished) = finished_child(root.harness.root, &root.harness.store, "child answer");
    // Neither send yields, so both are ready the next time the loop selects.
    root.harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "hello there".into(),
    });
    root.harness.send_child_event(finished);

    let prompt = tokio::time::timeout(std::time::Duration::from_secs(3), prompt_rx.recv())
        .await
        .expect("the next call starts")
        .unwrap();
    let carries = |needle: &str| {
        prompt.turns().iter().any(|turn| {
            matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains(needle))
        })
    };
    assert!(
        carries("hello there"),
        "the call started by the message is not the completion's"
    );
    root.harness.send_command(Command::Shutdown);
    root.harness.run_ended().await.unwrap();
}

/// A Cancel and a child completion that are both ready while the root is idle: the command is
/// served first, so the Cancel is handled and the completion starts no call. Before the
/// per-stage selects were merged, the idle select ran closed, child event, saves, command, so
/// the completion woke the root and started a call (a third one here) before the Cancel was
/// read.
#[tokio::test]
async fn cancel_arriving_with_a_child_completion_in_idle_starts_no_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (prompts, mut prompt_rx) = mpsc::unbounded_channel();
    let mut root = start_delegating_root(IdleRoot(calls.clone(), prompts));
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        root.child_started.notified(),
    )
    .await
    .unwrap();
    calls_reach(&calls, 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let (_, finished) = finished_child(root.harness.root, &root.harness.store, "child answer");
    // Neither send yields, so both are ready the next time the loop selects.
    root.harness.send(root.harness.cancel_action());
    root.harness.send_child_event(finished);

    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), prompt_rx.recv())
            .await
            .is_err(),
        "no call started after the Cancel"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    root.harness.send_command(Command::Shutdown);
    root.harness.run_ended().await.unwrap();
}
