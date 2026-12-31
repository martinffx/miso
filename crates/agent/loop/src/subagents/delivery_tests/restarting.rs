//! Starting an idle Subagent again: what a restart keeps, what it refuses, and what becomes of a
//! message when the restart opens no Assignment.

use super::*;
use miso_core::todo::TodoItem;
use tokio::task::JoinHandle;

/// A coordinator whose second provider, the first restart's, is handed over only once the sender
/// fires. The receiver says the restart has reached it.
pub(super) fn rig_holding_the_restart(
    calls: Vec<Call>,
) -> (Rig, mpsc::UnboundedReceiver<()>, oneshot::Sender<()>) {
    let (entered_tx, entered) = mpsc::unbounded_channel();
    let (open, hold) = oneshot::channel::<()>();
    let hold = Arc::new(Mutex::new(Some(hold)));
    let rig = rig_resolving(4, calls, move |number| {
        let (entered_tx, hold) = (entered_tx.clone(), hold.clone());
        async move {
            if number == 1 {
                let _ = entered_tx.send(());
                let gate = hold.lock().unwrap().take().unwrap();
                let _ = gate.await;
            }
        }
    });
    (rig, entered, open)
}

/// Delivers `message` to idle Subagent `id` on a task, and returns once its restart waits for its
/// provider.
pub(super) async fn restarting(
    rig: &Rig,
    id: Uuid,
    message: Message,
    entered: &mut mpsc::UnboundedReceiver<()>,
) -> JoinHandle<Delivery> {
    let handle = rig.handle.clone();
    let delivery = tokio::spawn(async move { deliver(&handle, id, message).await });
    tokio::time::timeout(WAIT, entered.recv()).await.unwrap();
    delivery
}

/// A Subagent whose first Assignment main has confirmed.
pub(super) async fn idle(rig: &mut Rig) -> Uuid {
    let id = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    id
}

/// The Subagent takes a message again, and nothing opened an Assignment before this one.
async fn starts_assignment_one(rig: &mut Rig, id: Uuid) {
    assert_eq!(rig.calls_made(), 1);
    let delivery = deliver(&rig.handle, id, message("MSG-AGAIN")).await;
    let ended = rig.finished().await;
    assert_eq!(delivery, Delivery::Started);
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    assert!(!rig.prompt(1).contains("MSG-FIRST"));
}

#[tokio::test]
async fn a_stop_while_a_restart_waits_for_its_provider_refuses_the_message_and_opens_nothing() {
    let (mut rig, mut entered, _hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = idle(&mut rig).await;
    let first = restarting(&rig, id, message("MSG-FIRST"), &mut entered).await;

    assert_eq!(rig.handle.stop(id).await.unwrap(), StopStatus::Cancelling);

    let first = tokio::time::timeout(WAIT, first).await.unwrap().unwrap();
    assert!(
        matches!(first, Delivery::Refused(Rejection::DeliveryFailed(_))),
        "{first:?}"
    );
    starts_assignment_one(&mut rig, id).await;
}

#[tokio::test]
async fn a_client_stop_while_a_restart_waits_for_its_provider_refuses_the_message_and_opens_nothing()
 {
    let (mut rig, mut entered, _hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = idle(&mut rig).await;
    let first = restarting(&rig, id, message("MSG-FIRST"), &mut entered).await;

    let (reply, _receiver) = ReplySender::channel();
    let stop = Action::Cancel {
        turn_id: Uuid::nil(),
    };
    let command = rig
        .owner
        .command(id, Uuid::new_v4(), reply, stop)
        .await
        .unwrap();

    assert_eq!(command, ChildCommand::NotWaiting);
    let first = tokio::time::timeout(WAIT, first).await.unwrap().unwrap();
    assert!(
        matches!(first, Delivery::Refused(Rejection::DeliveryFailed(_))),
        "{first:?}"
    );
    starts_assignment_one(&mut rig, id).await;
}

#[tokio::test]
async fn a_drain_while_a_restart_waits_for_its_provider_refuses_the_message_and_opens_nothing() {
    let (mut rig, mut entered, _hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = idle(&mut rig).await;
    let first = restarting(&rig, id, message("MSG-FIRST"), &mut entered).await;

    tokio::time::timeout(WAIT, rig.owner.drain(ChildEnd::Stop, false))
        .await
        .expect("the drain does not wait for the provider")
        .unwrap();

    let first = tokio::time::timeout(WAIT, first).await.unwrap().unwrap();
    assert!(
        matches!(first, Delivery::Refused(Rejection::DeliveryFailed(_))),
        "{first:?}"
    );
    starts_assignment_one(&mut rig, id).await;
}

#[tokio::test]
async fn a_message_held_behind_a_restart_that_opens_nothing_is_refused() {
    let (mut rig, mut entered, _hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = idle(&mut rig).await;
    let _first = restarting(&rig, id, message("MSG-FIRST"), &mut entered).await;
    let behind = message("MSG-BEHIND");
    assert_eq!(
        deliver(&rig.handle, id, behind.clone()).await,
        Delivery::Held
    );

    rig.handle.stop(id).await.unwrap();

    assert_eq!(rig.settled(&behind).await, Err(Rejection::ChildNotWaiting));
}

#[tokio::test]
async fn a_message_whose_caller_is_gone_before_the_restart_opens_is_not_delivered() {
    let (mut rig, mut entered, hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = idle(&mut rig).await;
    let first = restarting(&rig, id, message("MSG-FIRST"), &mut entered).await;
    // Held behind it, so its refusal says the restart is over.
    let behind = message("MSG-BEHIND");
    assert_eq!(
        deliver(&rig.handle, id, behind.clone()).await,
        Delivery::Held
    );

    first.abort();
    let _ = first.await;
    hold.send(()).unwrap();

    assert_eq!(rig.settled(&behind).await, Err(Rejection::ChildNotWaiting));
    starts_assignment_one(&mut rig, id).await;
}

#[tokio::test]
async fn a_restart_keeps_the_model_and_effort_the_subagent_launched_with() {
    let mut rig = rig(4, vec![says("a"), says("b")]);
    let launched = CallSettings {
        model: "openai/gpt-launched".parse().unwrap(),
        reasoning_effort: Some(miso_core::types::Effort::High),
    };
    let launch = LaunchContext {
        settings: launched.clone(),
        ..context()
    };
    let id = rig
        .handle
        .spawn(request(), launch)
        .await
        .unwrap()
        .child_session_id;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);

    // Main has changed its own Model since.
    rig.handle.set_context(context());
    deliver(&rig.handle, id, message("MSG-AGAIN")).await;
    let ended = rig.finished().await;

    assert_eq!(*ended.settings(), launched);
}

#[tokio::test]
async fn a_message_held_while_a_restart_starts_opens_the_next_assignment_once() {
    let (mut rig, mut entered, hold) =
        rig_holding_the_restart(vec![says("a"), says("b"), says("c")]);
    let id = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let second = message("MSG-TWO");
    let starting = restarting(&rig, id, message("MSG-ONE"), &mut entered).await;

    // The restart has not opened its Assignment: nothing reads the Subagent's queue yet.
    let held = deliver(&rig.handle, id, second.clone()).await;
    hold.send(()).unwrap();
    let started = tokio::time::timeout(WAIT, starting).await.unwrap().unwrap();
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let settled = rig.settled(&second).await;
    let ended = rig.finished().await;

    assert_eq!((held, started), (Delivery::Held, Delivery::Started));
    assert_eq!(settled, Ok(()));
    assert_eq!(response(&ended), "c");
    assert_eq!(rig.calls_made(), 3, "each message opened one Assignment");
    assert!(rig.prompt(1).contains("MSG-ONE") && !rig.prompt(1).contains("MSG-TWO"));
    assert_eq!(rig.prompt(2).matches("MSG-TWO").count(), 1);
}

/// A Subagent that ran under `definition`, ended and stored with `todos`, that this coordinator
/// never held.
pub(super) fn stored_idle(
    store: &SessionStore,
    parent: Uuid,
    definition: &str,
    todos: Vec<TodoItem>,
) -> Uuid {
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
    miso_core::types::apply_decider(&mut session, |s| s.replace_todos(todos)).unwrap();
    miso_core::types::apply_decider(&mut session, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "stored answer".into(),
        })
    })
    .unwrap();
    miso_session::seed_log(store, &session);
    session.id()
}

#[tokio::test]
async fn a_message_to_a_definition_that_is_gone_is_refused_naming_it() {
    let rig = rig(4, vec![]);
    let id = stored_idle(&rig.store, rig.owner.delegating_session_id, "ghost", vec![]);
    rig.handle.set_context(context());

    let delivery = deliver(&rig.handle, id, message("MSG-GONE")).await;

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
    let id = stored_idle(
        &rig.store,
        rig.owner.delegating_session_id,
        "general",
        vec![],
    );
    rig.handle.set_context(context());

    let stranger = deliver(&rig.handle, Uuid::new_v4(), message("MSG-NOBODY")).await;
    let delivery = deliver(&rig.handle, id, message("MSG-STORED")).await;
    let ended = rig.finished().await;

    assert_eq!(stranger, Delivery::Refused(Rejection::UnknownSession));
    assert_eq!(delivery, Delivery::Started);
    assert_eq!(response(&ended), "resumed");
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
}

#[test]
fn a_stop_read_from_the_store_behind_a_message_stops_the_restart() {
    // With one blocking thread the message's store read ends first, so the stop's finds the
    // Subagent it started. The provider is never handed over: the restart runs until it is stopped.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let rig = rig_resolving(4, vec![], |_| std::future::pending());
        let parent = rig.owner.delegating_session_id;
        let id = stored_idle(&rig.store, parent, "general", vec![]);
        rig.handle.set_context(context());

        let (delivery, stopped) = tokio::time::timeout(WAIT, async {
            tokio::join!(
                deliver(&rig.handle, id, message("MSG-STOPPED")),
                rig.handle.stop(id)
            )
        })
        .await
        .expect("the stop reaches the restart");

        assert_eq!(stopped.unwrap(), StopStatus::Cancelling);
        assert!(
            matches!(delivery, Delivery::Refused(Rejection::DeliveryFailed(_))),
            "{delivery:?}"
        );
    });
}

#[tokio::test]
async fn a_message_to_a_stored_idle_subagent_whose_log_is_held_is_refused_and_frees_its_slot() {
    let rig = rig(1, vec![says("fresh")]);
    let parent = rig.owner.delegating_session_id;
    let id = stored_idle(&rig.store, parent, "general", vec![]);
    rig.handle.set_context(context());
    let (_held, _) = miso_session::SessionLog::open_writer(
        &rig.store.child_log_path(parent, id),
        id,
        rig.store.origin(),
    )
    .unwrap();

    let delivery = deliver(&rig.handle, id, message("MSG-LOCKED")).await;
    let spawned = rig.handle.spawn(request(), context()).await;

    let Delivery::Refused(Rejection::DeliveryFailed(reason)) = delivery else {
        panic!("{delivery:?}");
    };
    assert!(!reason.is_empty());
    assert!(spawned.is_ok(), "the refused restart gave its slot back");
    rig.finish().await;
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
    assert_eq!(deliver(&rig.handle, id, held.clone()).await, Delivery::Held);

    rig.handle.confirm(id, Confirmation::Imported);
    let settled = rig.settled(&held).await;
    let ended = rig
        .event(|event| match event {
            ChildEvent::Finished { result, .. } => Some(result),
            _ => None,
        })
        .await;
    // The failed restart is a Subagent that ended, to be confirmed like any other.
    rig.handle.confirm(id, Confirmation::Imported);
    let again = deliver(&rig.handle, id, message("MSG-AGAIN")).await;

    assert!(
        matches!(settled, Err(Rejection::DeliveryFailed(_))),
        "{settled:?}"
    );
    assert!(ended.is_err(), "the panic ended the Subagent as failed");
    assert_eq!(again, Delivery::Started, "it can be messaged again");
    assert_eq!(response(&rig.finished().await), "second");
}

#[tokio::test]
async fn a_reload_that_lowers_the_limit_refuses_a_message_to_an_idle_subagent_over_it() {
    let (running, _open) = says_after("busy");
    let mut rig = rig(2, vec![says("first"), running]);
    let idle = rig.spawn().await;
    rig.finished().await;
    rig.handle.confirm(idle, Confirmation::Imported);
    let _busy = rig.spawn().await;
    rig.call_started().await;
    rig.call_started().await;

    rig.owner
        .update(CoordinatorUpdate {
            catalog: Arc::new(AgentCatalog::default()),
            limits: ToolLimits::default(),
            max_concurrent: 1,
            shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(),
        })
        .await
        .unwrap();
    let delivery = deliver(&rig.handle, idle, message("MSG-RELOADED")).await;

    assert_eq!(delivery, Delivery::Refused(Rejection::SubagentLimit(1)));
    assert_eq!(rig.calls_made(), 2, "no restart began");
    rig.finish().await;
}

#[tokio::test]
async fn a_drain_requested_during_a_store_lookup_refuses_the_message_and_makes_no_call() {
    let rig = rig(4, vec![says("never")]);
    let id = stored_idle(
        &rig.store,
        rig.owner.delegating_session_id,
        "general",
        vec![],
    );
    rig.handle.set_context(context());

    // Nothing is awaited between the two, so the drain reaches the coordinator while the store
    // is still being read for the message.
    let answer = rig.handle.begin_delivery(id, message("MSG-STOPPED"));
    rig.owner
        .request_end_all(crate::subagents::ChildEnd::Stop)
        .unwrap();
    let delivery = crate::subagents::delivery::answered(answer).await;

    assert_eq!(delivery, Delivery::Refused(Rejection::ChildNotWaiting));
    assert_eq!(rig.calls_made(), 0);
    rig.finish().await;
}
