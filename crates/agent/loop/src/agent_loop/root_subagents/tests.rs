use super::*;
use crate::command::Command;
use crate::subagents::ChildHandoff;
use miso_core::project::Project;
use miso_core::protocol::{Action, Reply, ReplySender};
use miso_core::types::event::Rejection;
use miso_session::SessionStore;
use miso_session::{LiveSession, SharedReplies, StartupSessionMode};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::sync::oneshot;

fn live() -> (tempfile::TempDir, LiveSession) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    (dir, live)
}

fn handoff(replies: SharedReplies) -> ChildHandoff {
    ChildHandoff {
        servicing: Arc::new(AtomicBool::new(false)),
        replies,
        handed_back: Default::default(),
        start: Vec::new(),
    }
}

fn request(
    session_id: uuid::Uuid,
    request_id: uuid::Uuid,
    action: Action,
) -> (Command, oneshot::Receiver<Reply>) {
    let (reply, receiver) = ReplySender::channel();
    (
        Command::Request {
            request_id,
            session_id,
            reply,
            action,
        },
        receiver,
    )
}

#[test]
fn a_drained_settled_reply_is_replayed_from_the_shared_index() {
    let (_dir, live) = live();
    let id = uuid::Uuid::new_v4();
    let original = Reply::Rejected {
        reason: Rejection::TurnMoved,
    };
    let replies: SharedReplies = Arc::default();
    replies.lock().unwrap().insert(id, original.clone());
    let handoff = handoff(replies);

    let (command, mut receiver) = request(uuid::Uuid::new_v4(), id, Action::SetMode("plan".into()));
    answer_drained(command, &live, Some(&handoff));

    assert_eq!(receiver.try_recv().unwrap(), original);
}

#[test]
fn a_drained_request_replays_the_roots_own_settled_reply() {
    let (_dir, mut live) = live();
    let id = uuid::Uuid::new_v4();
    let (reply, _receiver) = ReplySender::channel();
    assert!(live.begin_request(id, reply));
    live.finish_request();
    let original = live.settled_reply(id).expect("the request is settled");

    let (command, mut receiver) = request(live.session().id(), id, Action::SetMode("plan".into()));
    answer_drained(command, &live, None);

    assert_eq!(receiver.try_recv().unwrap(), original);
}

#[test]
fn a_drained_approval_is_refused_as_not_waiting() {
    let (_dir, live) = live();
    let (command, mut receiver) = request(uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), approval());
    answer_drained(command, &live, Some(&handoff(Arc::default())));

    assert_eq!(
        receiver.try_recv().unwrap(),
        Reply::Rejected {
            reason: Rejection::NotWaiting
        }
    );
}

#[test]
fn a_drained_cancel_is_refused_as_moved_and_recorded_for_a_retry() {
    let (_dir, live) = live();
    let id = uuid::Uuid::new_v4();
    let replies: SharedReplies = Arc::default();
    let handoff = handoff(replies.clone());
    let session_id = uuid::Uuid::new_v4();
    let cancel = || Action::Cancel {
        turn_id: uuid::Uuid::new_v4(),
    };

    let (command, mut receiver) = request(session_id, id, cancel());
    answer_drained(command, &live, Some(&handoff));

    let refusal = Reply::Rejected {
        reason: Rejection::TurnMoved,
    };
    assert_eq!(receiver.try_recv().unwrap(), refusal);
    // The refusal is indexed, so a same-id retry replays it rather than recomputing.
    assert_eq!(replies.lock().unwrap().get(&id), Some(&refusal));

    let (retry, mut retried) = request(session_id, id, cancel());
    answer_drained(retry, &live, Some(&handoff));
    assert_eq!(retried.try_recv().unwrap(), refusal);
}

#[test]
fn a_drained_other_action_is_refused_as_child_not_waiting() {
    let (_dir, live) = live();
    let (command, mut receiver) = request(
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        Action::SetMode("plan".into()),
    );
    answer_drained(command, &live, Some(&handoff(Arc::default())));

    assert_eq!(
        receiver.try_recv().unwrap(),
        Reply::Rejected {
            reason: Rejection::ChildNotWaiting
        }
    );
}

fn approval() -> Action {
    Action::ToolApproval {
        tool_item_id: uuid::Uuid::new_v4(),
        decision: miso_core::protocol::Decision::Approve { note: None },
    }
}

fn child_of(parent: uuid::Uuid) -> Session {
    use miso_core::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "label".into(),
        ),
    )
}

fn finished(root: uuid::Uuid, child: &Session, result: Result<Session, AgentError>) -> ChildEvent {
    ChildEvent::Finished {
        delegating_session_id: root,
        child_session_id: child.id(),
        result,
    }
}

/// The live changes waiting for a follower, with the feed's end seen as `None`.
async fn live_changes(
    attached: &mut miso_session::Attachment,
) -> Vec<Option<miso_core::types::LiveChange>> {
    use miso_core::session_log::SessionUpdate;
    let mut got = Vec::new();
    while let Ok(update) =
        tokio::time::timeout(std::time::Duration::from_millis(50), attached.recv()).await
    {
        match update.unwrap() {
            Some(SessionUpdate::Live { change, .. }) => got.push(Some(change)),
            Some(_) => {}
            None => got.push(None),
        }
    }
    got
}

#[tokio::test]
async fn a_new_child_emits_started_once_and_a_finishing_child_emits_ended_not_closed() {
    use miso_core::types::LiveChange;
    let (_dir, mut live) = live();
    let root = live.session().id();
    let mut attached = live.attach(None).await.unwrap();
    let mut child = child_of(root);
    let rules = LoopRules::None;

    forward_child_event(
        ChildEvent::Started {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &rules,
    );
    forward_child_event(
        ChildEvent::Session {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &rules,
    );
    miso_core::types::apply_decider(&mut child, |s| {
        s.settle_delegation(miso_core::types::RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    let report = Arc::new(miso_core::types::ContextBreakdown {
        model: "openai/gpt-test".parse().unwrap(),
        fill: miso_core::types::ContextFill {
            used: 17,
            window: None,
        },
        items: Vec::new(),
    });
    child.live_mut().set_context_breakdown(report.clone());
    forward_child_event(finished(root, &child, Ok(child.clone())), &mut live, &rules);

    let changes = live_changes(&mut attached).await;
    assert_eq!(changes.len(), 2, "started once, then ended: {changes:?}");
    assert!(matches!(
        &changes[0],
        Some(LiveChange::ChildStarted { session_id, delegation })
            if *session_id == child.id() && delegation.label == "label"
    ));
    assert!(matches!(
        &changes[1],
        Some(LiveChange::ChildEnded { session_id, outcome: miso_core::types::RunOutcome::Completed { response }, context_breakdown: Some((0, details)) })
            if *session_id == child.id() && response == "done" && details == &report
    ));
    assert!(
        changes.iter().all(Option::is_some),
        "the root's feed did not close with its child"
    );
    assert_eq!(
        live.session().live().children().len(),
        1,
        "the child stays listed"
    );
}

#[tokio::test]
async fn a_restarted_child_is_announced_again_once_and_listed_running() {
    use miso_core::types::{LiveChange, RunOutcome, apply_decider};
    let (_dir, mut live) = live();
    let root = live.session().id();
    let mut attached = live.attach(None).await.unwrap();
    let rules = LoopRules::None;
    let mut child = child_of(root);
    let session = |child: &Session| ChildEvent::Session {
        delegating_session_id: root,
        session: child.clone(),
    };
    let started = |child: &Session| ChildEvent::Started {
        delegating_session_id: root,
        session: child.clone(),
    };
    forward_child_event(started(&child), &mut live, &rules);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    forward_child_event(finished(root, &child, Ok(child.clone())), &mut live, &rules);

    // The Subagent is messaged: its next Assignment opens and its Sessions are published again.
    apply_decider(&mut child, |s| s.open_assignment()).unwrap();
    forward_child_event(started(&child), &mut live, &rules);
    forward_child_event(session(&child), &mut live, &rules);

    let changes = live_changes(&mut attached).await;
    let [
        Some(LiveChange::ChildStarted {
            delegation: first, ..
        }),
        Some(LiveChange::ChildEnded { .. }),
        Some(LiveChange::ChildStarted {
            delegation: second, ..
        }),
    ] = &changes[..]
    else {
        panic!("expected started, ended, started once more: {changes:?}");
    };
    assert_eq!(first.assignment_number(), 0);
    assert_eq!(second.assignment_number(), 1);
    assert!(
        !listed_child_settled(&live, child.id()),
        "the restarted Subagent shows running"
    );
}

fn listed_child_settled(live: &LiveSession, id: uuid::Uuid) -> bool {
    live.session()
        .live()
        .children()
        .iter()
        .find(|(known, _)| *known == id)
        .and_then(|(_, child)| child.delegation())
        .is_some_and(|run| run.is_settled())
}

#[tokio::test]
async fn a_feed_announced_for_a_listed_assignment_starts_the_child_again() {
    use miso_core::types::LiveChange;
    let (_dir, mut live) = live();
    let root = live.session().id();
    let child = child_of(root);
    // Recovery lists a continued Subagent before its Feed exists.
    live.change(|draft| draft.live_mut().put_child(child.clone()));
    let mut attached = live.attach(None).await.unwrap();

    forward_child_event(
        ChildEvent::Started {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &LoopRules::None,
    );

    let changes = live_changes(&mut attached).await;
    assert!(
        matches!(&changes[..], [Some(LiveChange::ChildStarted { session_id, .. })]
            if *session_id == child.id()),
        "{changes:?}"
    );
}

#[tokio::test]
async fn only_a_finished_event_settles_a_listed_child() {
    use miso_core::types::{ResultDeliveryState, RunOutcome};
    let (_dir, mut live) = live();
    let root = live.session().id();
    let rules = LoopRules::None;
    let mut child = child_of(root);
    forward_child_event(
        ChildEvent::Session {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &rules,
    );
    miso_core::types::apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();

    // The child's own loop has settled and published; its final Session is still on its way.
    forward_child_event(
        ChildEvent::Session {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &rules,
    );

    assert!(
        !listed_child_settled(&live, child.id()),
        "a Session event leaves the listed child unsettled"
    );
    assert!(
        live.session().is_executing(),
        "so the unimported result still holds the root"
    );
    assert!(live.session().turns().is_empty(), "nothing is imported yet");

    let wake = forward_child_event(finished(root, &child, Ok(child.clone())), &mut live, &rules);

    assert!(wake, "the result is waiting for the root");
    assert!(listed_child_settled(&live, child.id()));
    let delivery = live
        .session()
        .turns()
        .iter()
        .find_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().delivery),
            _ => None,
        });
    assert_eq!(delivery, Some(ResultDeliveryState::Pending));
}

#[tokio::test]
async fn a_child_that_finishes_with_an_error_settles_failed_and_stops_holding_the_root() {
    use miso_core::types::RunOutcome;
    let (_dir, mut live) = live();
    let root = live.session().id();
    let rules = LoopRules::None;
    let child = child_of(root);
    forward_child_event(
        ChildEvent::Session {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &rules,
    );
    assert!(
        live.session().is_executing(),
        "the unsettled child holds the root"
    );

    forward_child_event(
        finished(root, &child, Err(AgentError::Other("loop broke".into()))),
        &mut live,
        &rules,
    );

    let session = live.session();
    let listed = &session.live().children()[0].1;
    let Some(RunOutcome::Failed {
        error,
        incomplete_response,
    }) = listed.delegation().and_then(|run| run.outcome())
    else {
        panic!("expected a failed outcome on the listed child");
    };
    assert!(error.contains("loop broke"));
    assert!(incomplete_response.is_empty());
    assert!(!session.is_executing(), "nothing holds the root any more");
}

#[tokio::test]
async fn a_child_returned_without_an_outcome_is_tolerated_and_imports_nothing() {
    let (_dir, mut live) = live();
    let root = live.session().id();
    let child = child_of(root);
    let before = live.session().clone();

    let wake = forward_child_event(
        finished(root, &child, Ok(child.clone())),
        &mut live,
        &LoopRules::None,
    );

    assert!(!wake, "no wake");
    assert_eq!(
        live.session().turns().len(),
        before.turns().len(),
        "no result is imported"
    );
}

#[tokio::test]
async fn a_child_returned_without_an_outcome_emits_no_end() {
    use miso_core::types::LiveChange;
    let (_dir, mut live) = live();
    let root = live.session().id();
    let child = child_of(root);
    let mut attached = live.attach(None).await.unwrap();

    forward_child_event(
        finished(root, &child, Ok(child.clone())),
        &mut live,
        &LoopRules::None,
    );

    let changes = live_changes(&mut attached).await;
    assert!(
        changes
            .iter()
            .all(|change| !matches!(change, Some(LiveChange::ChildEnded { .. }))),
        "{changes:?}"
    );
}

#[tokio::test]
async fn a_child_loop_that_ends_with_an_error_ends_as_failed_with_that_error() {
    use miso_core::types::{LiveChange, RunOutcome};
    let (_dir, mut live) = live();
    let root = live.session().id();
    let child = child_of(root);
    let mut attached = live.attach(None).await.unwrap();
    forward_child_event(
        ChildEvent::Started {
            delegating_session_id: root,
            session: child.clone(),
        },
        &mut live,
        &LoopRules::None,
    );

    forward_child_event(
        finished(root, &child, Err(AgentError::Other("loop broke".into()))),
        &mut live,
        &LoopRules::None,
    );

    let changes = live_changes(&mut attached).await;
    let [
        Some(LiveChange::ChildStarted { .. }),
        Some(LiveChange::ChildEnded {
            session_id,
            outcome: RunOutcome::Failed { error, .. },
            ..
        }),
    ] = &changes[..]
    else {
        panic!("expected one failed end, got {changes:?}");
    };
    assert_eq!(*session_id, child.id());
    assert!(error.contains("loop broke"));
}

#[tokio::test]
async fn a_child_loop_error_for_a_child_never_listed_ends_nothing() {
    let (_dir, mut live) = live();
    let root = live.session().id();
    let child = child_of(root);
    let mut attached = live.attach(None).await.unwrap();

    forward_child_event(
        finished(root, &child, Err(AgentError::Other("loop broke".into()))),
        &mut live,
        &LoopRules::None,
    );

    assert!(live_changes(&mut attached).await.is_empty());
}

#[tokio::test]
async fn a_finished_child_of_another_session_ends_nothing() {
    let (_dir, mut live) = live();
    let child = child_of(uuid::Uuid::new_v4());
    let mut attached = live.attach(None).await.unwrap();

    forward_child_event(
        finished(
            child.delegation().unwrap().delegating_session_id,
            &child,
            Ok(child.clone()),
        ),
        &mut live,
        &LoopRules::None,
    );

    assert!(live_changes(&mut attached).await.is_empty());
}

#[test]
fn cancel_absorbs_a_later_wake() {
    let mut signal = ChildSignal::Idle;
    signal.raise_cancel();
    signal.raise_wake();
    assert_eq!(signal, ChildSignal::Cancel);
}

#[tokio::test]
async fn stopping_an_idle_acp_main_before_its_wake_holds_the_result_after_reopen() {
    let (_dir, mut root) = live();
    let store = root.store().clone();
    let id = root.session().id();
    let mut child = child_of(id);
    miso_core::types::apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    root.change(|d| {
        d.apply_decider(|s| {
            s.bind_acp(
                miso_core::config::ProviderId::new("example").unwrap(),
                "main".to_string().try_into().unwrap(),
            )
        })
        .unwrap();
        miso_session::add_turn(d, "delegate");
        d.start_assistant_turn().unwrap();
        d.apply_decider(Session::finalize_assistant_turn).unwrap();
        d.apply_certain_decider(|s| s.import_child_result(&child));
    });
    assert!(root.feed_handle().has_work_to_wake());
    root.close().await.unwrap();
    let mut root = LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(id)).unwrap();
    assert!(root.feed_handle().has_work_to_wake());
    let cancel = Action::Cancel {
        turn_id: root.session().current_turn_id(),
    };
    let (command, rx) = request(id, uuid::Uuid::new_v4(), cancel);
    let routed = route_command(None, &Default::default(), command, &mut root).await;
    assert!(matches!(
        routed,
        Some(Routed::Action(Action::Cancel { .. }))
    ));
    root.finish_request();
    assert!(matches!(rx.await.unwrap(), Reply::Accepted { .. }));
    root.close().await.unwrap();
    let root = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    assert!(root.session().has_pending_child_results());
    assert!(root.session().continuation().holds());
    assert!(!root.feed_handle().has_work_to_wake());
}

#[test]
fn wake_then_cancel_becomes_cancel() {
    let mut signal = ChildSignal::Idle;
    signal.raise_wake();
    assert_eq!(signal, ChildSignal::Wake);
    signal.raise_cancel();
    assert_eq!(signal, ChildSignal::Cancel);
}

#[test]
fn clear_wake_resets_to_idle_but_leaves_cancel_alone() {
    let mut signal = ChildSignal::Idle;
    signal.raise_wake();
    signal.clear_wake();
    assert_eq!(signal, ChildSignal::Idle);

    let mut signal = ChildSignal::Idle;
    signal.raise_cancel();
    signal.clear_wake();
    assert_eq!(signal, ChildSignal::Cancel);
}

#[test]
fn clear_cancel_resets_to_idle_but_leaves_wake_alone() {
    let mut signal = ChildSignal::Idle;
    signal.raise_cancel();
    signal.clear_cancel();
    assert_eq!(signal, ChildSignal::Idle);

    let mut signal = ChildSignal::Idle;
    signal.raise_wake();
    signal.clear_cancel();
    assert_eq!(signal, ChildSignal::Wake);
}

mod delegated_messages {
    use super::*;
    use miso_core::types::{
        AssignmentProvenance, AssistantTurn, CallSettings, DelegatedAssignment, DelegationMetadata,
        MessageContent, Turn, TurnStatus, apply_certain_decider,
    };

    fn with_message(turn: Turn) -> (Session, uuid::Uuid) {
        let mut session = Session::with_turns_for_test(vec![turn.clone()]);
        let child = Session::delegated(
            CallSettings::default(),
            DelegationMetadata::new(
                session.id(),
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect".into(),
                },
                "Inspection".into(),
            ),
        );
        apply_certain_decider(&mut session, |s| {
            s.record_delegated_message(
                uuid::Uuid::new_v4(),
                &child,
                MessageContent::Text("hi".into()),
            )
        });
        (session, turn.id())
    }

    fn streaming() -> Turn {
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            chrono::Utc::now(),
            vec![],
        ))
    }

    #[test]
    fn a_cancel_after_one_was_recorded_still_stops_mains_work() {
        // The Client saw the open turn, then a message was recorded behind it.
        let (session, seen) = with_message(streaming());
        assert!(names_active_work(&session, seen));

        // Or the Client saw the finished turn: the message is not work that moved on.
        let (session, seen) = with_message(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Finalized,
            chrono::Utc::now(),
            vec![],
        )));
        assert!(names_active_work(&session, seen));
    }
}
