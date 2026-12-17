//! Delivering a message to a Subagent through the coordinator: each test drives it with the
//! handle and reads what comes back as events and as what the model was asked.

use super::*;
use crate::agent::projection::PromptProjection;
use crate::agent::types::event::Rejection;
use crate::project::Project;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use futures::Stream;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

mod queueing;

const WAIT: Duration = Duration::from_secs(5);

/// One scripted model call: the text it answers once its gate, if it has one, opens.
struct Call {
    text: &'static str,
    gate: Option<oneshot::Receiver<()>>,
    /// Whether a first piece of the answer is out before the gate holds the rest.
    begun: bool,
    /// A shell command the model asks to run instead of answering in text.
    command: Option<&'static str>,
    /// Held before the stream opens at all, as a provider that has not answered yet is.
    unopened: Option<oneshot::Receiver<()>>,
    /// Whether the call ends in a provider error once its gate opens.
    fails: bool,
}

fn says(text: &'static str) -> Call {
    Call {
        text,
        gate: None,
        begun: false,
        command: None,
        unopened: None,
        fails: false,
    }
}

/// A call that asks to run `command` in the shell.
fn runs(command: &'static str) -> Call {
    Call {
        command: Some(command),
        ..says("")
    }
}

/// An answer already under way when the gate holds it, as a model mid-stream is.
fn says_after(text: &'static str) -> (Call, oneshot::Sender<()>) {
    let (open, gate) = oneshot::channel();
    (
        Call {
            text,
            gate: Some(gate),
            begun: true,
            ..says("")
        },
        open,
    )
}

/// An answer that has produced nothing yet when the gate holds it.
fn says_after_silence(text: &'static str) -> (Call, oneshot::Sender<()>) {
    let (mut call, open) = says_after(text);
    call.begun = false;
    (call, open)
}

/// A call whose stream never opens until the gate does.
fn unopened(text: &'static str) -> (Call, oneshot::Sender<()>) {
    let (open, gate) = oneshot::channel();
    (
        Call {
            text,
            unopened: Some(gate),
            ..says("")
        },
        open,
    )
}

/// An answer that fails once the gate opens, after nothing was said.
fn fails_after_silence() -> (Call, oneshot::Sender<()>) {
    let (mut call, open) = says_after_silence("");
    call.fails = true;
    (call, open)
}

/// Answers one scripted call per request and records what each was asked. A call past the script
/// never yields, so a loop that asks once too often is seen as a call that started.
struct Script {
    calls: Mutex<VecDeque<Call>>,
    prompts: Arc<Mutex<Vec<String>>>,
    started: mpsc::UnboundedSender<()>,
}

impl Provider for Script {
    async fn stream(
        &self,
        _: Uuid,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        self.prompts
            .lock()
            .unwrap()
            .push(format!("{:?}", prompt.turns()));
        let _ = self.started.send(());
        let Some(Call {
            text,
            gate,
            begun,
            command,
            unopened,
            fails,
        }) = self.calls.lock().unwrap().pop_front()
        else {
            return Box::pin(futures::stream::pending());
        };
        if let Some(unopened) = unopened {
            let _ = unopened.await;
        }
        if let Some(command) = command {
            // Each call names its own tool call, as a provider does.
            let call = self.prompts.lock().unwrap().len();
            return Box::pin(futures::stream::iter([
                ProviderEvent::ToolCallStarted {
                    item_id: format!("item-{call}"),
                    call_id: format!("call-{call}"),
                    name: "shell".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: format!("item-{call}"),
                    arguments: serde_json::json!({ "command": command }).to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]));
        }
        let answer = async move {
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            futures::stream::iter(if fails {
                vec![ProviderEvent::Error(ProviderError::Internal(
                    "provider failed".into(),
                ))]
            } else {
                vec![
                    ProviderEvent::TextDelta(text.into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]
            })
        };
        let begun =
            futures::stream::iter(begun.then(|| ProviderEvent::TextDelta("so far ".into())));
        Box::pin(futures::StreamExt::chain(
            begun,
            futures::StreamExt::flatten(futures::stream::once(answer)),
        ))
    }
}

fn context() -> LaunchContext {
    LaunchContext {
        settings: CallSettings::default(),
        mode: crate::prompt::PromptModeRegistry::built_in()
            .get("code")
            .unwrap()
            .clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(ToolRegistry::default()),
    }
}

fn spawn_request() -> SpawnRequest {
    SpawnRequest {
        definition: "general".into(),
        assignment: "inspect".into(),
        label: "inspection".into(),
        spawn_tool_call_id: Uuid::new_v4().to_string(),
    }
}

fn message(text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        text: text.into(),
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    store: SessionStore,
    prompts: Arc<Mutex<Vec<String>>>,
    started: mpsc::UnboundedReceiver<()>,
    handle: SubagentHandle,
}

/// A coordinator whose Subagents are answered by `calls`, in order, whichever Subagent asks.
fn rig(limit: usize, calls: Vec<Call>) -> Rig {
    rig_resolving(limit, calls, |_| async {})
}

/// As `rig`, with `before_provider` awaited before each provider is handed to a loop, numbered
/// from 0, so a test can hold a start where it is.
fn rig_resolving<G, Fut>(limit: usize, calls: Vec<Call>, before_provider: G) -> Rig
where
    G: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_owned(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let config = CoordinatorConfig {
        models: crate::model_catalog::ModelCatalog::empty(),
        delegating_session_id: Uuid::new_v4(),
        store: store.clone(),
        catalog: Arc::new(AgentCatalog::default()),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
        max_concurrent: limit,
        shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        auto_approval: None,
    };
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let (started_tx, started) = mpsc::unbounded_channel();
    let script = Arc::new(Script {
        calls: Mutex::new(calls.into()),
        prompts: prompts.clone(),
        started: started_tx,
    });
    let resolved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let before_provider = Arc::new(before_provider);
    let (owner, events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let (script, before_provider) = (script.clone(), before_provider.clone());
            let number = resolved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                before_provider(number).await;
                Ok(script)
            }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let handle = owner.handle();
    Rig {
        _dir: dir,
        owner,
        events,
        store,
        prompts,
        started,
        handle,
    }
}

impl Rig {
    async fn spawn(&self) -> Uuid {
        self.handle
            .spawn(spawn_request(), context())
            .await
            .unwrap()
            .child_session_id
    }

    /// The next event `pick` takes, skipping the rest.
    async fn event<T>(&mut self, mut pick: impl FnMut(ChildEvent) -> Option<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = self.events.recv().await.expect("the coordinator is alive");
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        })
        .await
        .expect("the event arrives")
    }

    /// The Session a Subagent finished with.
    async fn finished(&mut self) -> Session {
        self.event(|event| match event {
            ChildEvent::Finished { result, .. } => Some(result.unwrap()),
            _ => None,
        })
        .await
    }

    /// How `message`, held for Subagent `child`, ended.
    async fn settled(&mut self, child: Uuid, message: &Message) -> Settlement {
        let (wanted, parent) = (message.id, self.owner.delegating_session_id);
        self.event(|event| match event {
            ChildEvent::MessageSettled {
                delegating_session_id,
                child_session_id,
                message_id,
                outcome,
            } if message_id == wanted => {
                assert_eq!((delegating_session_id, child_session_id), (parent, child));
                Some(outcome)
            }
            _ => None,
        })
        .await
    }

    async fn call_started(&mut self) {
        tokio::time::timeout(WAIT, self.started.recv())
            .await
            .expect("a model call starts")
            .unwrap();
    }

    fn prompt(&self, call: usize) -> String {
        self.prompts.lock().unwrap()[call].clone()
    }

    fn calls_made(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }
}

fn response(session: &Session) -> String {
    match session.delegation().unwrap().outcome() {
        Some(RunOutcome::Completed { response }) => response.clone(),
        other => panic!("not completed: {other:?}"),
    }
}

#[tokio::test]
async fn a_message_to_a_running_subagent_steers_it() {
    let (first, open) = says_after("first");
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;

    let delivery = rig.handle.deliver(id, message("MSG-STEER")).await;
    open.send(()).unwrap();
    let ended = rig.finished().await;

    assert_eq!(delivery, Delivery::Steered);
    assert_eq!(response(&ended), "second");
    assert_eq!(rig.calls_made(), 2);
    assert!(rig.prompt(1).contains("MSG-STEER"));
    assert_eq!(ended.delegation().unwrap().assignment_number(), 0);
}

#[tokio::test]
async fn a_message_before_the_models_first_event_steers_the_open_assignment() {
    let (first, open) = says_after_silence("first");
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;

    let delivery = rig.handle.deliver(id, message("MSG-EARLY")).await;
    open.send(()).unwrap();
    let ended = rig.finished().await;

    assert_eq!(delivery, Delivery::Steered);
    assert_eq!(response(&ended), "second");
    assert_eq!(ended.delegation().unwrap().assignment_number(), 0);
    assert_eq!(rig.calls_made(), 2);
    assert!(!rig.prompt(0).contains("MSG-EARLY"));
    let prompt = rig.prompt(1);
    let at = |text: &str| {
        prompt
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {prompt}"))
    };
    assert!(at("inspect") < at("first") && at("first") < at("MSG-EARLY"));
}

/// Stops a Subagent that took a message before the model's first event, while its first call is
/// `first`; the message then waits in its Session for the next Assignment.
async fn stopped_after_an_early_message(first: Call) {
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;
    let early = message("MSG-EARLY");

    assert_eq!(rig.handle.deliver(id, early).await, Delivery::Steered);
    assert_eq!(rig.handle.stop(id).await.unwrap(), StopStatus::Cancelling);
    let stopped = rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let delivery = rig.handle.deliver(id, message("MSG-NEXT")).await;
    let next = rig.finished().await;

    assert!(matches!(
        stopped.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert_eq!(stopped.delegation().unwrap().assignment_number(), 0);
    assert_eq!(delivery, Delivery::Started);
    assert_eq!(
        next.delegation().unwrap().assignment_number(),
        1,
        "the stop opened no Assignment of its own"
    );
    assert_eq!(response(&next), "second");
    assert_eq!(rig.calls_made(), 2);
    let prompt = rig.prompt(1);
    for expected in ["MSG-EARLY", "MSG-NEXT"] {
        assert_eq!(prompt.matches(expected).count(), 1, "{expected}: {prompt}");
    }
}

#[tokio::test]
async fn a_stop_after_an_early_message_with_the_stream_open_keeps_it_queued() {
    let (first, _open) = says_after_silence("first");
    stopped_after_an_early_message(first).await;
}

#[tokio::test]
async fn a_stop_after_an_early_message_before_the_stream_opens_keeps_it_queued() {
    let (first, _open) = unopened("first");
    stopped_after_an_early_message(first).await;
}

#[tokio::test]
async fn a_provider_failure_after_an_early_message_settles_failed_and_keeps_it_queued() {
    let (first, open) = fails_after_silence();
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;

    assert_eq!(
        rig.handle.deliver(id, message("MSG-EARLY")).await,
        Delivery::Steered
    );
    open.send(()).unwrap();
    let failed = rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let delivery = rig.handle.deliver(id, message("MSG-NEXT")).await;
    let next = rig.finished().await;

    assert!(matches!(
        failed.delegation().unwrap().outcome(),
        Some(RunOutcome::Failed { .. })
    ));
    assert_eq!(delivery, Delivery::Started);
    assert_eq!(next.delegation().unwrap().assignment_number(), 1);
    let prompt = rig.prompt(1);
    for expected in ["MSG-EARLY", "MSG-NEXT"] {
        assert_eq!(prompt.matches(expected).count(), 1, "{expected}: {prompt}");
    }
}

#[tokio::test]
async fn a_message_to_an_idle_subagent_starts_an_assignment_with_its_earlier_context() {
    let mut rig = rig(4, vec![says("first answer"), says("second answer")]);
    let id = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);

    let delivery = rig.handle.deliver(id, message("MSG-AGAIN")).await;
    let ended = rig.finished().await;

    assert_eq!(delivery, Delivery::Started);
    assert_eq!(response(&ended), "second answer");
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    let prompt = rig.prompt(1);
    for expected in ["inspect", "first answer", "MSG-AGAIN"] {
        assert!(prompt.contains(expected), "{expected} is in the prompt");
    }
}

#[tokio::test]
async fn a_message_held_while_a_restart_starts_opens_the_next_assignment_once() {
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let (hold_tx, hold) = oneshot::channel::<()>();
    let hold = Arc::new(Mutex::new(Some(hold)));
    let mut rig = rig_resolving(4, vec![says("a"), says("b"), says("c")], move |number| {
        let (entered_tx, hold) = (entered_tx.clone(), hold.clone());
        async move {
            // The second provider is the restart's: it waits where the test can see it.
            if number == 1 {
                let _ = entered_tx.send(());
                let gate = hold.lock().unwrap().take().unwrap();
                let _ = gate.await;
            }
        }
    });
    let id = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let (first, second) = (message("MSG-ONE"), message("MSG-TWO"));
    let starting = tokio::spawn({
        let (handle, first) = (rig.handle.clone(), first.clone());
        async move { handle.deliver(id, first).await }
    });
    tokio::time::timeout(WAIT, entered.recv()).await.unwrap();

    // The restart has not opened its Assignment: nothing reads the Subagent's queue yet.
    let held = rig.handle.deliver(id, second.clone()).await;
    hold_tx.send(()).unwrap();
    let started = tokio::time::timeout(WAIT, starting).await.unwrap().unwrap();
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let settled = rig.settled(id, &second).await;
    let ended = rig.finished().await;

    assert_eq!((held, started), (Delivery::Held, Delivery::Started));
    assert_eq!(settled, Ok(()));
    assert_eq!(response(&ended), "c");
    assert_eq!(rig.calls_made(), 3, "each message opened one Assignment");
    assert!(rig.prompt(1).contains("MSG-ONE") && !rig.prompt(1).contains("MSG-TWO"));
    assert_eq!(rig.prompt(2).matches("MSG-TWO").count(), 1);
}

#[tokio::test]
async fn a_failed_finish_refuses_the_held_message_and_nothing_hangs() {
    let mut rig = rig(4, vec![says("first")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let held = message("MSG-HELD");

    let delivery = rig.handle.deliver(id, held.clone()).await;
    rig.handle.confirm(id, Confirmation::Failed);

    assert_eq!(delivery, Delivery::Held);
    assert_eq!(
        rig.settled(id, &held).await,
        Err(Rejection::ChildNotWaiting),
        "main's log never took the result, so the Subagent opens nothing"
    );
    assert_eq!(rig.calls_made(), 1);
}

#[tokio::test]
async fn a_drain_refuses_held_messages_without_waiting_for_a_confirmation() {
    let mut rig = rig(1, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let held = message("MSG-HELD");
    assert_eq!(rig.handle.deliver(id, held.clone()).await, Delivery::Held);

    tokio::time::timeout(WAIT, rig.owner.cancel_all())
        .await
        .expect("the drain does not wait for main's confirmation")
        .unwrap();

    assert_eq!(
        rig.settled(id, &held).await,
        Err(Rejection::ChildNotWaiting)
    );
    assert_eq!(rig.calls_made(), 1);
}

#[tokio::test]
async fn a_confirmation_during_a_drain_opens_no_assignment_and_refuses_the_held_message() {
    let (busy, _open) = says_after_silence("busy");
    let mut rig = rig(4, vec![says("first"), busy, says("never")]);
    let id = rig.spawn().await;
    rig.finished().await;
    rig.call_started().await;
    let held = message("MSG-HELD");
    assert_eq!(rig.handle.deliver(id, held.clone()).await, Delivery::Held);
    rig.spawn().await;
    rig.call_started().await;

    // Both reach the coordinator before the busy Subagent can end, so the drain is still on when
    // the confirmation arrives.
    rig.owner.request_cancel_all().unwrap();
    rig.handle.confirm(id, Confirmation::Imported);

    assert_eq!(
        rig.settled(id, &held).await,
        Err(Rejection::ChildNotWaiting)
    );
    tokio::time::timeout(WAIT, rig.owner.cancel_all())
        .await
        .expect("the drain does not hang")
        .unwrap();
    assert_eq!(rig.calls_made(), 2, "no Assignment opened for the message");
}

#[tokio::test]
async fn a_message_sent_as_the_loop_stops_reading_starts_the_next_assignment_once() {
    let (first, _open) = says_after_silence("first");
    let mut rig = rig(4, vec![first, says("second")]);
    let id = rig.spawn().await;
    rig.call_started().await;
    let late = message("MSG-LATE");

    // The stop and the message reach the coordinator, and so the loop, one after the other: the
    // loop stops on the first and never reads the second.
    let (stopped, delivery) =
        tokio::join!(rig.handle.stop(id), rig.handle.deliver(id, late.clone()));
    let ended = rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let settled = rig.settled(id, &late).await;
    let next = rig.finished().await;

    assert_eq!(stopped.unwrap(), StopStatus::Cancelling);
    assert_eq!(delivery, Delivery::Steered);
    assert!(matches!(
        ended.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert_eq!(settled, Ok(()));
    assert_eq!(response(&next), "second");
    assert_eq!(next.delegation().unwrap().assignment_number(), 1);
    assert_eq!(rig.calls_made(), 2);
    assert_eq!(rig.prompt(1).matches("MSG-LATE").count(), 1);
}

#[tokio::test]
async fn after_a_drain_a_message_to_an_idle_subagent_still_works() {
    let mut rig = rig(4, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    rig.owner.cancel_all().await.unwrap();

    let delivery = rig.handle.deliver(id, message("MSG-AFTER")).await;
    let ended = rig.finished().await;

    assert_eq!(delivery, Delivery::Started);
    assert_eq!(response(&ended), "second");
}

#[tokio::test]
async fn a_message_over_the_limit_is_refused_naming_the_limit() {
    let (running, _open) = says_after("busy");
    let mut rig = rig(1, vec![says("first"), running]);
    let idle = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(idle, Confirmation::Imported);
    let _busy = rig.spawn().await;

    let delivery = rig.handle.deliver(idle, message("MSG-LIMIT")).await;

    let Delivery::Refused(reason) = delivery else {
        panic!("{delivery:?}");
    };
    assert_eq!(reason, Rejection::SubagentLimit(1));
    assert!(reason.to_string().contains("1"), "{reason}");
    assert!(reason.to_string().contains("agents.max_concurrent"));
}

#[tokio::test]
async fn a_slot_is_held_by_a_subagent_that_has_ended_but_is_not_confirmed() {
    let rig = rig(1, vec![says("first")]);
    let id = rig.spawn().await;
    let mut rig = rig;
    rig.finished().await;

    let refused = rig.handle.spawn(spawn_request(), context()).await;
    rig.handle.confirm(id, Confirmation::Imported);
    let accepted = rig.handle.spawn(spawn_request(), context()).await;

    assert!(refused.is_err(), "its result is not in main's log yet");
    assert!(accepted.is_ok(), "an idle Subagent holds no slot");
}

/// A Subagent that ran under `definition`, ended and stored, that this coordinator never held.
fn stored_idle(store: &SessionStore, parent: Uuid, definition: &str) -> Uuid {
    let mut session = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            definition.into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "inspection".into(),
        ),
    );
    crate::agent::types::apply_decider(&mut session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "stored answer".into(),
        })
    })
    .unwrap();
    crate::session_store::log::seed_log(store, &session);
    session.id()
}

#[tokio::test]
async fn a_message_to_a_definition_that_is_gone_is_refused_naming_it() {
    let rig = rig(4, vec![]);
    let id = stored_idle(&rig.store, rig.owner.delegating_session_id, "ghost");
    rig.handle.set_context(context());

    let delivery = rig.handle.deliver(id, message("MSG-GONE")).await;

    assert_eq!(
        delivery,
        Delivery::Refused(Rejection::DefinitionMissing("ghost".into()))
    );
    assert!(
        Rejection::DefinitionMissing("ghost".into())
            .to_string()
            .contains("ghost")
    );
}

#[tokio::test]
async fn a_message_to_a_stored_idle_subagent_starts_it_and_a_stranger_is_refused() {
    let mut rig = rig(4, vec![says("resumed")]);
    let id = stored_idle(&rig.store, rig.owner.delegating_session_id, "general");
    rig.handle.set_context(context());

    let stranger = rig
        .handle
        .deliver(Uuid::new_v4(), message("MSG-NOBODY"))
        .await;
    let delivery = rig.handle.deliver(id, message("MSG-STORED")).await;
    let ended = rig.finished().await;

    assert_eq!(stranger, Delivery::Refused(Rejection::UnknownSession));
    assert_eq!(delivery, Delivery::Started);
    assert_eq!(response(&ended), "resumed");
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
}

#[tokio::test]
async fn a_message_to_a_stored_idle_subagent_whose_log_is_held_is_refused_and_frees_its_slot() {
    let rig = rig(1, vec![says("fresh")]);
    let parent = rig.owner.delegating_session_id;
    let id = stored_idle(&rig.store, parent, "general");
    rig.handle.set_context(context());
    let (_held, _) = crate::session_store::log::SessionLog::open_writer(
        &rig.store.child_log_path(parent, id),
        id,
        rig.store.origin(),
    )
    .unwrap();

    let delivery = rig.handle.deliver(id, message("MSG-LOCKED")).await;
    let spawned = rig.handle.spawn(spawn_request(), context()).await;

    let Delivery::Refused(Rejection::DeliveryFailed(reason)) = delivery else {
        panic!("{delivery:?}");
    };
    assert!(!reason.is_empty());
    assert!(spawned.is_ok(), "the refused restart gave its slot back");
}

#[tokio::test]
async fn a_restart_that_panics_refuses_the_held_message_and_frees_the_slot() {
    // The second provider is the restart's: resolving it panics.
    let mut rig = rig_resolving(
        1,
        vec![says("first"), says("second")],
        |number| async move {
            assert_ne!(number, 1, "the restart's provider cannot be resolved");
        },
    );
    let id = rig.spawn().await;
    rig.finished().await;
    let held = message("MSG-HELD");
    assert_eq!(rig.handle.deliver(id, held.clone()).await, Delivery::Held);

    rig.handle.confirm(id, Confirmation::Imported);
    let settled = rig.settled(id, &held).await;
    let ended = rig
        .event(|event| match event {
            ChildEvent::Finished { result, .. } => Some(result),
            _ => None,
        })
        .await;
    // The failed restart is a Subagent that ended, to be confirmed like any other.
    rig.handle.confirm(id, Confirmation::Imported);
    let again = rig.handle.deliver(id, message("MSG-AGAIN")).await;

    assert!(
        matches!(settled, Err(Rejection::DeliveryFailed(_))),
        "{settled:?}"
    );
    assert!(ended.is_err(), "the panic ended the Subagent as failed");
    assert_eq!(again, Delivery::Started, "it can be messaged again");
    assert_eq!(response(&rig.finished().await), "second");
}

#[tokio::test]
async fn a_blank_or_oversized_message_is_refused() {
    let rig = rig(4, vec![]);
    let id = Uuid::new_v4();

    let blank = rig.handle.deliver(id, message("  ")).await;
    let huge = rig
        .handle
        .deliver(
            id,
            message(&"x".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1)),
        )
        .await;

    assert_eq!(blank, Delivery::Refused(Rejection::Blank));
    assert_eq!(huge, Delivery::Refused(Rejection::TooLarge));
}

/// Commands no default rule lets through, so each is approved only by Yolo Mode.
const ON: &str = "python3 -c 'open(\"on.txt\", \"w\")'";
const OFF: &str = "python3 -c 'open(\"off.txt\", \"w\")'";

/// A coordinator whose Subagents have the production shell tool in `workspace`, reading the Yolo
/// Mode that `writer` sets.
fn shell_rig(
    workspace: &std::path::Path,
    calls: Vec<Call>,
) -> (
    Rig,
    crate::agent::shell_permissions::SessionRuleWriter,
    LaunchContext,
) {
    use crate::agent::shell_permissions::{ShellPermissions, ShellRules};
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let rig = rig(4, calls);
    let mut tools = ToolRegistry::default();
    let shell: Arc<dyn crate::tool::Tool> =
        Arc::new(crate::agent::tools::shell::ShellTool::with_permissions(
            workspace.to_path_buf(),
            "/bin/sh".into(),
            crate::project::ClientEnv::capture(),
            &ToolLimits::default(),
            permissions,
        ));
    tools.register_all(vec![shell]).unwrap();
    let context = LaunchContext {
        tools: Arc::new(tools),
        ..context()
    };
    (rig, writer, context)
}

fn set_yolo(writer: &crate::agent::shell_permissions::SessionRuleWriter, on: bool) {
    let mut session = Session::default();
    crate::agent::types::apply_decider(&mut session, |s| s.set_yolo(on)).unwrap();
    writer.sync(&session);
}

fn shell_status(session: &Session, command: &str) -> Option<crate::agent::types::ToolItemStatus> {
    session.turns().iter().find_map(|turn| match &**turn {
        crate::agent::types::Turn::Assistant(turn) => {
            turn.items().iter().find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool)
                    if tool
                        .canonical_arguments()
                        .is_some_and(|args| args["command"] == command) =>
                {
                    Some(tool.status())
                }
                _ => None,
            })
        }
        _ => None,
    })
}

#[tokio::test]
async fn turning_yolo_mode_on_or_off_while_a_subagent_is_idle_applies_to_its_next_assignment() {
    use crate::agent::types::ToolItemStatus;
    let workspace = tempfile::tempdir().unwrap();
    let (mut rig, writer, context) = shell_rig(
        workspace.path(),
        vec![says("first"), runs(ON), says("ran it"), runs(OFF)],
    );
    let id = rig
        .handle
        .spawn(spawn_request(), context)
        .await
        .unwrap()
        .child_session_id;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);

    // On while it is idle: the next Assignment's command runs without asking.
    set_yolo(&writer, true);
    assert_eq!(
        rig.handle.deliver(id, message("MSG-ON")).await,
        Delivery::Started
    );
    let ended = rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    assert_eq!(response(&ended), "ran it");
    assert_eq!(shell_status(&ended, ON), Some(ToolItemStatus::Completed));
    assert!(workspace.path().join("on.txt").exists());

    // Off while it is idle: the next Assignment's command waits for approval.
    set_yolo(&writer, false);
    assert_eq!(
        rig.handle.deliver(id, message("MSG-OFF")).await,
        Delivery::Started
    );
    let waiting = rig
        .event(|event| match event {
            ChildEvent::Session { session, .. }
                if shell_status(&session, OFF) == Some(ToolItemStatus::AwaitingApproval) =>
            {
                Some(session)
            }
            _ => None,
        })
        .await;
    assert!(!workspace.path().join("off.txt").exists());
    drop(waiting);
}
