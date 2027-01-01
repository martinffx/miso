//! A deliberate stop (`miso stop`): the store stays disconnected until the user sends something,
//! and the first submission wakes a Daemon and goes out once.

use super::*;
use crate::agent::{DAEMON_STOPPED, DAEMON_STOPPED_REFUSAL, stopped};

/// A store whose Daemon said it is stopping.
fn stopped_rig() -> Rig {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig
}

/// The `request` the store sent last, as its target and its Action.
fn last_request(rig: &Rig) -> (Uuid, Action) {
    match rig.calls().pop().expect("a call was sent").call {
        ClientCall::Request(params) => (params.session_id, params.action),
        other => panic!("expected a request, got {other:?}"),
    }
}

/// The root Session with one user turn: it has a Session Log, so a wake resumes it.
fn with_a_turn(mut session: Session) -> Session {
    session
        .turns_mut_for_test()
        .push(miso_core::types::Turn::User(
            miso_core::types::UserTurn::for_test(
                Uuid::new_v4(),
                Utc::now(),
                &["hi"],
                miso_core::types::UserTurnStatus::Done,
            ),
        ));
    session
}

/// A Snapshot of `session` under the id `id`.
fn snapshot_of(mut session: Session, id: Uuid) -> Snapshot {
    session.set_id_for_test(id);
    snapshot(session)
}

// ---- the notice ----

#[test]
fn the_notice_stops_the_store_and_keeps_its_session() {
    let mut rig = Rig::new();
    rig.commit(vec![line(1, todos(&["kept"]))]);
    let before = rig.session();

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    assert!(rig.store.is_stopped());
    assert!(!rig.store.is_closed(), "a stop is not a lost Agent");
    assert!(before.same(&rig.session()), "the Session is kept");
    assert_eq!(
        stopped(&rig.store),
        Some(TurnSummary::Notice(DAEMON_STOPPED.into()))
    );
}

#[test]
fn a_notice_and_an_eof_in_one_batch_never_reconnect() {
    let mut rig = Rig::new();
    rig.reconnects();
    rig.wire
        .arrive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire.arrive(Inbound::Disconnected(None));

    rig.store.drain_inbound();

    assert!(rig.store.is_stopped());
    assert!(rig.wire.reopened().is_empty(), "the EOF did not reconnect");
    assert!(rig.wire.woken().is_empty(), "and nothing woke it either");
}

#[test]
fn a_notice_and_an_eof_in_separate_drains_never_reconnect() {
    let mut rig = Rig::new();
    rig.reconnects();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    rig.receive(Inbound::Disconnected(None));

    assert!(rig.store.is_stopped());
    assert!(rig.wire.reopened().is_empty());
    assert!(rig.wire.woken().is_empty());
}

#[test]
fn a_stop_from_restarting_still_stops_and_never_reconnects() {
    let mut rig = Rig::new();
    // `/restart` asked the Daemon to stop; it answers with the deliberate stop notice instead.
    assert!(rig.store.restart());
    rig.reconnects();

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.receive(Inbound::Disconnected(None));

    assert!(rig.store.is_stopped());
    assert!(rig.wire.reopened().is_empty());
}

#[test]
fn an_eof_without_a_notice_reconnects_as_before() {
    let mut rig = Rig::new();
    let mut session = Session::default();
    session.set_id_for_test(rig.root);
    rig.wire.reconnects_with(Ok(snapshot(session)));

    rig.receive(Inbound::Disconnected(None));

    assert!(!rig.store.is_stopped());
    assert_eq!(rig.wire.reopened().len(), 1, "it connected again");
}

#[test]
fn the_rest_of_the_stopped_connections_traffic_is_ignored() {
    let mut rig = Rig::new();
    rig.wire
        .arrive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire.arrive(updated(
        rig.root,
        Update::Committed {
            lines: vec![line(1, todos(&["late"]))],
        },
    ));

    rig.store.drain_inbound();

    assert!(rig.store.is_stopped());
    assert!(
        todo_texts(&rig.session()).is_empty(),
        "nothing after the notice folded"
    );
}

// ---- the cleanup on a stop ----

#[test]
fn a_pending_submission_settles_as_rejected_and_the_draft_is_the_composers() {
    let mut rig = Rig::new();
    let id = rig
        .store
        .submit("hi".into(), SubmissionSource::Picker)
        .unwrap();

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    // The reply the stop answers the request with settles the submission at the next frame, and
    // the frame's step keeps the draft: nothing waits, and nothing was sent again.
    let settled = rig.store.drain_replies();
    assert!(
        matches!(settled.submission, Some((settled_id, Reply::Rejected { .. })) if settled_id == id),
        "{:?}",
        settled.submission
    );
    assert!(rig.store.settle(id).is_some(), "the submission settles");
    assert!(awaiting(rig.store.state()).is_none());
    assert_eq!(
        rig.calls().len(),
        1,
        "the submission was sent once and never again"
    );
}

#[test]
fn a_probe_and_a_search_in_flight_end_empty_on_a_stop_and_never_wake() {
    let mut rig = Rig::new();
    rig.store.probe_git();
    rig.store.search_files();

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    assert_eq!(rig.store.take_git(), Some(None), "the probe failed");
    assert_eq!(
        rig.store.take_files(),
        Some(Vec::new()),
        "the search found nothing"
    );
    assert!(rig.wire.woken().is_empty(), "neither woke a Daemon");
}

#[test]
fn files_and_git_asked_for_while_stopped_answer_empty_and_never_wake() {
    let mut rig = stopped_rig();
    let calls = rig.calls().len();

    rig.store.probe_git();
    rig.store.search_files();

    assert_eq!(rig.store.take_git(), Some(None));
    assert_eq!(rig.store.take_files(), Some(Vec::new()));
    assert_eq!(rig.calls().len(), calls, "nothing was sent");
    assert!(rig.wire.woken().is_empty(), "nothing woke a Daemon");
}

#[test]
fn a_pending_reload_fails_on_a_stop() {
    let mut rig = Rig::new();
    let config = miso_core::config::LoadedConfig {
        config: miso_core::config::Config::default(),
        saved: crate::agent::remote::tests::saved_defaults(),
        env_locks: Default::default(),
        warnings: Vec::new(),
    };
    assert!(rig.store.remote.reload(config, Default::default()));

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    assert!(rig.store.take_reloaded().is_none());
    assert!(
        matches!(rig.store.take_notice(), Some(TurnSummary::Error(message)) if message.contains("reload")),
        "the pending reload is reported"
    );
}

// ---- the wake a submission makes ----

#[test]
fn the_first_submission_wakes_opens_the_root_and_sends_once_after_the_snapshot() {
    let mut rig = Rig::over(snapshot(with_a_turn(Session::default())));
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    let resumed = Session::default()
        .fold(&todos(&["from the daemon"]))
        .map(|mut session| {
            session.set_id_for_test(rig.root);
            session
        })
        .unwrap();
    rig.wire.wakes_with(Ok(snapshot(resumed)));

    let id = rig
        .store
        .submit("hello".into(), SubmissionSource::Picker)
        .unwrap();

    assert!(!rig.store.is_stopped(), "the wake connected again");
    let opens = rig.wire.woken();
    assert_eq!(opens.len(), 1, "one wake, and no reconnect");
    assert!(rig.wire.reopened().is_empty());
    assert_eq!(opens[0].start, OpenStart::Resume { id: rig.root });
    // The Snapshot is published at once, so the next frame pins the root it opened with what
    // the Daemon now holds.
    rig.store.pin_root();
    assert_eq!(todo_texts(&rig.session()), ["from the daemon"]);
    let (to, action) = last_request(&rig);
    assert_eq!(to, rig.root);
    assert_eq!(
        action,
        Action::SubmitComposer {
            submission_id: id,
            text: "hello".into()
        }
    );
    assert!(
        awaiting(rig.store.state()).is_some(),
        "the wait is recorded after the send"
    );
}

#[test]
fn a_turnless_root_wakes_new_and_the_message_goes_to_the_new_root() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    let fresh = Session::default();
    let fresh_id = fresh.id();
    rig.wire.wakes_with(Ok(snapshot(fresh)));

    rig.store
        .submit("hello".into(), SubmissionSource::Picker)
        .unwrap();

    assert_eq!(rig.wire.woken()[0].start, OpenStart::New);
    let (to, _) = last_request(&rig);
    assert_eq!(to, fresh_id, "the message goes to the root the wake opened");
    // The root the wake opened is what the next frame pins.
    rig.store.pin_root();
    assert_eq!(rig.session().id(), fresh_id);
}

#[test]
fn a_wake_that_fails_keeps_the_draft_and_a_retry_works() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Err("the daemon would not start".into()));

    assert!(
        rig.store
            .submit("kept".into(), SubmissionSource::Picker)
            .is_none()
    );

    assert!(
        rig.store.is_stopped(),
        "the store stays stopped, free to retry"
    );
    assert!(awaiting(rig.store.state()).is_none(), "nothing awaits");
    assert!(rig.calls().is_empty(), "nothing was sent");
    let summary = stopped(&rig.store).expect("the stop still shows");
    assert!(
        matches!(&summary, TurnSummary::Error(message) if message.contains("could not start the daemon")),
        "{summary:?}"
    );

    // The next wake answers: the same message goes out once.
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    assert!(
        rig.store
            .submit("kept".into(), SubmissionSource::Picker)
            .is_some()
    );
    assert_eq!(rig.wire.woken().len(), 2);
    assert!(matches!(
        last_request(&rig).1,
        Action::SubmitComposer { .. }
    ));
}

#[test]
fn a_written_wake_follows_a_failed_write_with_a_stop_so_a_retry_works() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    // The wake opens a connection whose write fails.
    let wire = rig.wire.clone();
    rig.store.wake_for_submission().unwrap();
    wire.stop();

    assert!(
        rig.store
            .submit("kept".into(), SubmissionSource::Picker)
            .is_none()
    );

    assert!(
        rig.store.is_stopped(),
        "a failed write returns the store to stopped"
    );
    assert!(
        awaiting(rig.store.state()).is_none(),
        "nothing awaits the request"
    );
    let summary = stopped(&rig.store).expect("the failure shows");
    assert!(
        matches!(&summary, TurnSummary::Error(message) if message.contains("daemon stopped before taking")),
        "{summary:?}"
    );

    // Sending again wakes another Daemon and goes out once.
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    assert!(
        rig.store
            .submit("kept".into(), SubmissionSource::Picker)
            .is_some()
    );
    assert_eq!(rig.wire.woken().len(), 2);
}

#[test]
fn a_plan_task_wakes_before_its_mode_switch_and_submits_in_order() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));

    rig.store
        .submit_plan_task("do it".into(), SubmissionSource::Picker)
        .unwrap();

    assert_eq!(rig.wire.woken().len(), 1, "the wake came first");
    let sent = rig.calls();
    let actions: Vec<_> = sent
        .iter()
        .map(|call| match &call.call {
            ClientCall::Request(params) => params.action.clone(),
            other => panic!("expected a request, got {other:?}"),
        })
        .collect();
    assert_eq!(
        actions,
        [
            Action::SetMode("plan".into()),
            Action::SubmitComposer {
                submission_id: awaiting(rig.store.state()).unwrap().id,
                text: "do it".into()
            }
        ]
    );
}

#[test]
fn a_plan_task_whose_wake_fails_switches_no_mode_and_keeps_the_draft() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire.wakes_with(Err("no daemon".into()));

    assert!(
        rig.store
            .submit_plan_task("do it".into(), SubmissionSource::Picker)
            .is_none()
    );

    assert!(rig.calls().is_empty(), "no set_mode, no submission");
    assert!(rig.store.is_stopped());
}

#[test]
fn a_draft_written_for_a_subagent_that_is_gone_is_not_redirected_to_main() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    let gone = Uuid::new_v4();

    let id = rig.store.submit(
        "hello".into(),
        SubmissionSource::Composer {
            draft: "hello".into(),
            kind: crate::composer::DraftKind::Prompt,
            agent: Some(gone),
        },
    );

    assert!(
        id.is_none(),
        "the draft keeps it and nothing is sent to main"
    );
    assert!(rig.calls().is_empty(), "no request went out");
    let summary = stopped(&rig.store).expect("the refusal shows");
    assert!(
        matches!(&summary, TurnSummary::Error(message) if message.contains("subagent is gone")),
        "{summary:?}"
    );
    // The draft is the Composer's: publishing a refusal keeps it.
    assert!(!rig.store.is_stopped(), "the wake itself succeeded");
}

#[test]
fn a_draft_written_for_a_listed_subagent_still_goes_to_it_after_a_wake() {
    let mut rig = Rig::new();
    let child = crate::test_support::child_with_outcome(&Session::default(), "general", None);
    let child_id = child.id();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    let mut woken = Session::default();
    woken.set_id_for_test(rig.root);
    rig.wire.wakes_with(Ok(Snapshot {
        subagents: vec![miso_client::ListedSubagent::of(&child).expect("a Subagent")],
        ..snapshot(woken)
    }));

    rig.store
        .submit(
            "hello".into(),
            SubmissionSource::Composer {
                draft: "hello".into(),
                kind: crate::composer::DraftKind::Prompt,
                agent: Some(child_id),
            },
        )
        .unwrap();

    let (to, _) = last_request(&rig);
    assert_eq!(to, child_id, "the Subagent keeps its destination");
}

// ---- refused actions ----

#[test]
fn a_daemon_setting_while_stopped_is_refused_sends_nothing_and_does_not_reopen() {
    let mut rig = stopped_rig();
    let calls = rig.calls().len();

    assert!(!rig.store.set_mode("plan".into()));
    assert!(!rig.store.set_yolo(true));
    assert!(!rig.store.set_auto_approval(true));
    assert!(
        !rig.store
            .set_setting(miso_core::config::Setting::Mode("plan".into()))
    );
    assert!(!rig.store.set_model("openai/gpt-5.5".parse().unwrap(), None));
    assert!(!rig.store.reload());
    assert!(!rig.store.restart());

    assert_eq!(rig.calls().len(), calls, "nothing was sent");
    assert!(rig.wire.reopened().is_empty(), "no reconnect");
    assert!(rig.wire.woken().is_empty(), "no wake");
    assert_eq!(
        stopped(&rig.store),
        Some(TurnSummary::Error(DAEMON_STOPPED_REFUSAL.into()))
    );
}

#[test]
fn an_approval_an_answer_and_a_cancel_while_stopped_are_refused_and_send_nothing() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    let calls = rig.calls().len();

    assert!(!rig.store.cancel(None));
    assert!(!rig.store.send_queued());
    assert!(!rig.store.decide(
        Uuid::new_v4(),
        miso_core::protocol::Decision::Deny { note: None }
    ));
    assert_eq!(
        rig.store.reply(miso_core::protocol::QuestionResponse {
            id: miso_core::protocol::QuestionId {
                session_id: rig.root,
                tool_item_id: Uuid::new_v4(),
            },
            reply: miso_core::question::QuestionReply::Declined {},
        }),
        crate::agent::ReplyOutcome::Refused
    );

    assert_eq!(rig.calls().len(), calls);
    assert!(rig.wire.woken().is_empty());
}

// ---- the prompts a stop suppresses ----

#[test]
fn a_stop_suppresses_the_prompts_the_daemon_left_waiting_and_a_wake_restores_them() {
    use crate::agent::waiting_kind;
    let (mut session, ids) = crate::test_support::approving(1);
    let mut rig = Rig::over(snapshot(session.clone()));
    session.set_id_for_test(rig.root);
    rig.receive(updated(
        rig.root,
        Update::Live {
            after_seq: 0,
            change: LiveChange::Error(None),
        },
    ));
    // Publish the Session that waits, then read its prompt.
    let mut waiting = crate::test_support::approving(1).0;
    waiting.set_id_for_test(rig.root);
    rig.wire.arrive(answer(
        Uuid::new_v4(),
        ServerResult::Snapshot(Box::new(snapshot(waiting))),
    ));
    rig.store.drain_inbound();
    rig.store.pin_root();
    rig.store.observe_prompts();
    assert!(waiting_kind(rig.store.state()).is_some(), "the call waits");
    let _ = ids;

    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));

    assert!(
        waiting_kind(rig.store.state()).is_none(),
        "the prompt is suppressed"
    );
    assert!(!crate::agent::waits_on_user(rig.store.state()));
    assert!(crate::agent::composer_free(rig.store.state()));

    // The wake opens a Daemon whose Session waits on nothing: the frame that pins it reads none.
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    rig.store.wake_for_submission().unwrap();
    rig.store.pin_root();
    rig.store.observe_prompts();
    assert!(waiting_kind(rig.store.state()).is_none());
}

/// A write that fails after an ordinary reconnect is not a woken write: the store was never
/// stopped, so it must not report a stopped Daemon or refuse the next request.
#[test]
fn a_failed_write_after_a_plain_reconnect_does_not_stop_the_store() {
    let mut rig = Rig::new();
    let mut session = Session::default();
    session.set_id_for_test(rig.root);
    rig.wire.reconnects_with(Ok(snapshot(session)));
    rig.receive(Inbound::Disconnected(None));
    assert!(!rig.store.is_stopped(), "a reconnect is not a stop");

    rig.wire.stop();
    // The drop has not been drained yet: the write fails on the reconnected connection.
    assert!(
        rig.store
            .submit("hi".into(), SubmissionSource::Picker)
            .is_some(),
        "an ordinary write failure is left to the reconnect, as before"
    );
    assert!(!rig.store.is_stopped(), "the store was never stopped");
}

// ---- a refused write never leaves anything outstanding ----

#[test]
fn a_refused_submission_write_leaves_no_reply_and_no_submission_awaiting() {
    let mut rig = Rig::new();
    rig.wire.refuses_writes();

    let id = rig.store.submit("hello".into(), SubmissionSource::Picker);

    assert!(id.is_none(), "a refused write is no submission");
    assert!(
        awaiting(rig.store.state()).is_none(),
        "nothing awaits an answer that cannot come"
    );
    rig.store.drain_replies();
    assert_eq!(
        replies_settled(rig.store.state()),
        0,
        "no reply was left pending"
    );
}

/// `/plan task` after a wake: the Mode switch lands, then the write of the task itself is refused
/// by the Client before it reaches the Daemon. Nothing may be left outstanding — no reply entry
/// and no submission awaiting — and the store is not stopped: the Daemon is still reachable.
#[test]
fn a_plan_task_whose_second_write_is_refused_leaves_nothing_outstanding() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    // The Mode switch goes out; every write after it is refused locally.
    rig.wire.refuses_writes_after(1);

    let id = rig
        .store
        .submit_plan_task("do it".into(), SubmissionSource::Picker);

    assert!(id.is_none(), "the task was not sent");
    assert!(
        awaiting(rig.store.state()).is_none(),
        "no submission awaits an answer that cannot come"
    );
    rig.store.drain_replies();
    assert_eq!(
        replies_settled(rig.store.state()),
        0,
        "the refused request kept no reply"
    );
    assert!(
        !rig.store.is_stopped(),
        "the Daemon is still reachable: the mode switch landed"
    );
    // The refusal shows, and the next command behaves as connected.
    let summary = stopped(&rig.store).expect("the refusal shows");
    assert!(
        matches!(&summary, TurnSummary::Error(message) if message.contains("over the line limit")),
        "{summary:?}"
    );
    rig.wire.allows_writes();
    assert!(
        rig.store.set_mode("plan".into()),
        "a later command goes out"
    );
}

/// A wake whose Subagent destination is gone still leaves the Daemon reached: the refusal is a
/// message, not a stopped Daemon. `/restart`, `/reload` and `/model` go out, and `/exit` asks the
/// Daemon to shut down.
#[test]
fn after_a_wake_whose_subagent_is_gone_the_store_behaves_as_connected() {
    let mut rig = Rig::new();
    rig.receive(Inbound::Message(ServerMessage::DaemonStopped));
    rig.wire
        .wakes_with(Ok(snapshot_of(Session::default(), rig.root)));
    let gone = Uuid::new_v4();

    let id = rig.store.submit(
        "hello".into(),
        SubmissionSource::Composer {
            draft: "hello".into(),
            kind: crate::composer::DraftKind::Prompt,
            agent: Some(gone),
        },
    );

    assert!(id.is_none(), "nothing went to main or to the gone Subagent");
    assert!(
        !rig.store.is_stopped(),
        "the Daemon was reached: the refusal is not a stop"
    );
    let summary = stopped(&rig.store).expect("the refusal shows");
    assert!(
        matches!(&summary, TurnSummary::Error(message) if message.contains("subagent is gone")),
        "{summary:?}"
    );
    // Every action that needs a Daemon behaves as it does while connected.
    assert!(rig.store.set_mode("plan".into()), "/plan goes out");
    assert!(rig.store.reload(), "/reload goes out");
    assert!(rig.store.set_model("openai/gpt-5.5".parse().unwrap(), None));
    assert!(rig.store.restart(), "/restart goes out");
    assert!(
        rig.calls().iter().any(|call| matches!(
            &call.call,
            ClientCall::Shutdown(params) if !params.deliberate
        )),
        "the Daemon is asked to shut down: {:?}",
        rig.calls()
            .iter()
            .map(|c| format!("{:?}", c.call))
            .collect::<Vec<_>>()
    );
}
