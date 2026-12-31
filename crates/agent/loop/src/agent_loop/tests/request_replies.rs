//! Requests in a `Command::Request` envelope: one commit carrying the id, one reply, and the
//! same reply for a retry, also after the Session is reopened.
use super::super::harness::seed;
use super::*;
pub(super) use crate::agent_loop::harness::turns::reply_of;
use miso_core::protocol::Decision;
use miso_core::protocol::{Reply, ReplySender, RequestId};
use miso_core::provider::types::StopReason;
use miso_core::session_log::LogLine;
use miso_core::types::event::{Rejection, SessionEvent};
use miso_core::types::{TurnStatus, UserTurnStatus};
use miso_session::{SessionLog, read_log};
use tokio::sync::oneshot;

/// Sends `action` to the loop's Session as request `request_id` and returns the receiver of its
/// reply.
pub(super) fn send_request(
    harness: &LoopHarness,
    request_id: RequestId,
    action: Action,
) -> oneshot::Receiver<Reply> {
    let (reply, receiver) = ReplySender::channel();
    harness.send_command(Command::Request {
        request_id,
        session_id: harness.id,
        reply,
        action,
    });
    receiver
}

pub(super) fn submit(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    }
}

pub(super) fn user_turns(session: &Session) -> usize {
    session
        .turns()
        .iter()
        .filter(|turn| matches!(***turn, Turn::User(_)))
        .count()
}

pub(super) async fn log_of(harness: &LoopHarness) -> Vec<LogLine> {
    harness.flush().await;
    read_log(&harness.store.log_path(harness.id)).unwrap()
}

pub(super) fn seeded_store() -> (Arc<tempfile::TempDir>, SessionStore, uuid::Uuid) {
    let state = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&state);
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let session = runtime.session().clone();
    seed(&store, &session);
    (state, store, session.id())
}

#[tokio::test]
async fn a_submit_retried_with_the_same_id_returns_the_original_reply_and_adds_no_turn() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = uuid::Uuid::new_v4();
    let first = reply_of(send_request(&harness, id, submit("hello"))).await;
    assert!(
        matches!(first, Reply::Accepted { ref seqs, .. } if !seqs.is_empty()),
        "{first:?}"
    );
    harness.session_until(|s| user_turns(s) == 1).await;

    let retried = reply_of(send_request(&harness, id, submit("hello"))).await;

    assert_eq!(retried, first);
    // A command sent after the retry is handled after it, so the Session read then has seen it.
    let marker = send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::SetMode("plan".into()),
    );
    reply_of(marker).await;
    assert_eq!(user_turns(&harness.session()), 1);
}

#[tokio::test]
async fn a_rejected_approval_retried_returns_the_same_rejection() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell as Arc<dyn miso_core::tool::Tool>],
    );
    let (_call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    let approval = || Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    };
    let id = uuid::Uuid::new_v4();

    let first = reply_of(send_request(&harness, id, approval())).await;
    let retried = reply_of(send_request(&harness, id, approval())).await;

    let rejected = Reply::Rejected {
        reason: Rejection::NotWaiting,
    };
    assert_eq!(first, rejected);
    assert_eq!(retried, rejected);
    let rejections = log_of(&harness)
        .await
        .into_iter()
        .filter(|line| line.request_id == Some(id))
        .count();
    assert_eq!(
        rejections, 1,
        "the retry is answered without a second commit"
    );
}

#[tokio::test]
async fn after_reopening_the_log_a_retry_returns_the_original_seqs_without_the_outcome() {
    let (_state, store, session_id) = seeded_store();
    let mut first_run = LoopHarness::root_resumed(
        tempfile::tempdir().unwrap(),
        store.clone(),
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let id = uuid::Uuid::new_v4();
    let original = reply_of(send_request(&first_run, id, submit("hello"))).await;
    assert!(matches!(original, Reply::Accepted { .. }), "{original:?}");
    first_run.send_command(Command::Shutdown);
    first_run.run_ended().await.unwrap();
    drop(first_run);

    let mut reopened = LoopHarness::root_resumed(
        tempfile::tempdir().unwrap(),
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let retried = reply_of(send_request(&reopened, id, submit("hello"))).await;

    // The log keeps the lines the request wrote, not what the submission became.
    let Reply::Accepted { seqs, outcome } = original else {
        panic!("the original was not accepted");
    };
    assert_eq!(outcome, Some(miso_core::protocol::Outcome::UserTurn));
    assert_eq!(
        retried,
        Reply::Accepted {
            seqs,
            outcome: None
        }
    );
    let session = reopened.session_until(|s| user_turns(s) >= 1).await;
    assert_eq!(user_turns(&session), 1, "the retry added no turn");
}

#[tokio::test]
async fn a_rejection_on_disk_is_answered_again_after_reopening() {
    let (_state, store, session_id) = seeded_store();
    let mut first_run = LoopHarness::root_resumed(
        tempfile::tempdir().unwrap(),
        store.clone(),
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    // A turn gives the root a log that keeps its `Rejected` line.
    reply_of(send_request(
        &first_run,
        uuid::Uuid::new_v4(),
        submit("hello"),
    ))
    .await;
    let id = uuid::Uuid::new_v4();
    let rejected = reply_of(send_request(&first_run, id, submit("   "))).await;
    assert_eq!(
        rejected,
        Reply::Rejected {
            reason: Rejection::Blank
        }
    );
    first_run.send_command(Command::Shutdown);
    first_run.run_ended().await.unwrap();
    drop(first_run);

    let reopened = LiveSession::start_mode(store, StartupSessionMode::Resume(session_id)).unwrap();

    assert_eq!(reopened.settled_reply(id), Some(rejected));
}

#[tokio::test]
async fn a_request_that_left_no_line_is_answered_from_memory() {
    // A rejection on a root with no turns writes no line (and the root has no log to reopen), so
    // only this process can answer the retry.
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = uuid::Uuid::new_v4();
    let rejected = Reply::Rejected {
        reason: Rejection::Blank,
    };
    assert_eq!(
        reply_of(send_request(&harness, id, submit(""))).await,
        rejected
    );
    assert_eq!(
        reply_of(send_request(&harness, id, submit(""))).await,
        rejected
    );
}

#[tokio::test]
async fn an_enveloped_command_commits_one_batch_carrying_its_request_id() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = uuid::Uuid::new_v4();
    let reply = reply_of(send_request(&harness, id, submit("hello"))).await;
    // The loop prepares the turn after the request ends; wait until it is Ready.
    harness
        .session_until(|s| {
            matches!(s.turns().back().map(|turn| &**turn), Some(Turn::User(user))
                if matches!(user.status(), UserTurnStatus::Ready | UserTurnStatus::Submitting))
        })
        .await;

    let lines = log_of(&harness).await;
    let own: Vec<&LogLine> = lines
        .iter()
        .filter(|line| line.request_id == Some(id))
        .filter(|line| !matches!(line.event, SessionEvent::Created { .. }))
        .collect();

    // The request ends once its Pending User Turn and Mode are written; preparation commits after.
    assert_eq!(own.len(), 2, "the request is two lines: {lines:?}");
    assert!(
        matches!(
            own[1].event,
            SessionEvent::SessionSet(miso_core::types::event::SessionField::Mode(_))
        ),
        "{own:?}"
    );
    assert_eq!(own.iter().filter(|line| line.end).count(), 1);
    assert!(own.last().unwrap().end);
    let (first, last) = (own[0].seq, own.last().unwrap().seq);
    assert_eq!(
        last - first + 1,
        own.len() as u64,
        "the batch is contiguous"
    );
    // The lines that mark the turn Ready come after the request's batch and carry no id.
    let after: Vec<&LogLine> = lines.iter().filter(|line| line.seq > last).collect();
    assert!(!after.is_empty(), "preparation wrote lines: {lines:?}");
    assert!(
        after.iter().all(|line| line.request_id.is_none()),
        "{after:?}"
    );
    // The Accepted range holds the request's own events, and the log's `Created` is not one.
    assert_eq!(
        reply,
        Reply::Accepted {
            seqs: first..=last,
            outcome: Some(miso_core::protocol::Outcome::UserTurn),
        }
    );
}

/// The event channel of the provider call the loop makes next.
async fn next_stream(
    calls: &mut mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) -> mpsc::UnboundedSender<ProviderEvent> {
    tokio::time::timeout(std::time::Duration::from_secs(3), calls.recv())
        .await
        .expect("the provider was called")
        .expect("the call channel is open")
}

fn last_assistant_status(session: &Session) -> Option<TurnStatus> {
    session.turns().iter().rev().find_map(|turn| match &**turn {
        Turn::Assistant(assistant) => Some(assistant.status()),
        _ => None,
    })
}

#[tokio::test]
async fn only_the_requests_own_lines_carry_its_id() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    let id = uuid::Uuid::new_v4();
    let reply = reply_of(send_request(&harness, id, submit("hello"))).await;
    // The loop's own work: the assistant turn that answers the submission.
    let stream = next_stream(&mut calls).await;
    stream.send(ProviderEvent::TextDelta("hi".into())).unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Finalized))
        .await;

    let lines = log_of(&harness).await;

    let own = lines
        .iter()
        .take_while(|line| line.request_id.is_some())
        .count();
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    assert!(own > 0);
    assert!(
        lines[..own].iter().all(|line| line.request_id == Some(id)),
        "the leading lines carry the request's id: {lines:?}"
    );
    assert!(
        own < lines.len(),
        "the loop wrote its own lines after the request's: {lines:?}"
    );
    assert!(lines[own..].iter().all(|line| line.request_id.is_none()));
}

#[tokio::test]
async fn a_cancel_retried_after_a_new_turn_started_leaves_that_turn_streaming() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    harness.send(submit("first"));
    let first = next_stream(&mut calls).await;
    first.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Streaming))
        .await;
    let id = uuid::Uuid::new_v4();
    let original = reply_of(send_request(&harness, id, harness.cancel_action())).await;

    harness.send(submit("second"));
    let second = next_stream(&mut calls).await;
    second.send(ProviderEvent::TextDelta("two".into())).unwrap();
    harness
        .session_until(|s| {
            user_turns(s) == 2 && last_assistant_status(s) == Some(TurnStatus::Streaming)
        })
        .await;
    let retried = reply_of(send_request(&harness, id, harness.cancel_action())).await;

    assert_eq!(retried, original);
    second
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Finalized))
        .await;
}

#[tokio::test]
async fn a_cancel_request_addressed_to_the_root_interrupts_its_own_turn() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    harness.send(submit("hello"));
    let stream = next_stream(&mut calls).await;
    stream.send(ProviderEvent::TextDelta("one".into())).unwrap();
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Streaming))
        .await;

    let answered = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        harness.cancel_action(),
    ))
    .await;

    assert!(matches!(answered, Reply::Accepted { .. }), "{answered:?}");
    let session = harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Interrupted))
        .await;
    assert!(session.live().error().is_none());
}

/// Streams `text` for the next provider call and waits for its Assistant Turn to be streaming.
async fn start_streaming(
    harness: &mut LoopHarness,
    calls: &mut mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
    text: &str,
    user_turns_so_far: usize,
) -> mpsc::UnboundedSender<ProviderEvent> {
    let stream = next_stream(calls).await;
    stream.send(ProviderEvent::TextDelta(text.into())).unwrap();
    harness
        .session_until(|s| {
            user_turns(s) == user_turns_so_far
                && last_assistant_status(s) == Some(TurnStatus::Streaming)
        })
        .await;
    stream
}

fn finish(stream: &mpsc::UnboundedSender<ProviderEvent>) {
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
}

#[tokio::test]
async fn a_cancel_naming_a_turn_followed_only_by_new_work_stops_that_work() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    harness.send(submit("first"));
    let first = start_streaming(&mut harness, &mut calls, "one", 1).await;
    let stale = harness.cancel_action();
    finish(&first);
    harness.send(submit("second"));
    start_streaming(&mut harness, &mut calls, "two", 2).await;

    let answered = reply_of(send_request(&harness, uuid::Uuid::new_v4(), stale)).await;

    assert!(matches!(answered, Reply::Accepted { .. }), "{answered:?}");
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Interrupted))
        .await;
}

#[tokio::test]
async fn a_cancel_naming_a_user_turn_whose_assistant_turn_just_started_interrupts_it() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    harness.send(submit("first"));
    start_streaming(&mut harness, &mut calls, "one", 1).await;
    let seen = harness.session();
    let user = seen
        .turns()
        .iter()
        .find(|turn| matches!(***turn, Turn::User(_)))
        .map(|turn| turn.id())
        .unwrap();

    let answered = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::Cancel { turn_id: user },
    ))
    .await;

    assert!(matches!(answered, Reply::Accepted { .. }), "{answered:?}");
    harness
        .session_until(|s| last_assistant_status(s) == Some(TurnStatus::Interrupted))
        .await;
}

#[tokio::test]
async fn a_cancel_naming_an_earlier_turn_is_rejected_as_moved_and_changes_nothing() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    harness.send(submit("first"));
    let first = start_streaming(&mut harness, &mut calls, "one", 1).await;
    let stale = harness.cancel_action();
    finish(&first);
    harness.send(submit("second"));
    let second = start_streaming(&mut harness, &mut calls, "two", 2).await;
    finish(&second);
    harness
        .session_until(|s| {
            user_turns(s) == 2 && last_assistant_status(s) == Some(TurnStatus::Finalized)
        })
        .await;
    harness.send(submit("third"));
    let third = start_streaming(&mut harness, &mut calls, "three", 3).await;
    let before = harness.session();

    let answered = reply_of(send_request(&harness, uuid::Uuid::new_v4(), stale)).await;

    assert_eq!(
        answered,
        Reply::Rejected {
            reason: Rejection::TurnMoved
        }
    );
    third.send(ProviderEvent::TextDelta("!".into())).unwrap();
    let after = harness
        .session_until(|s| s.turns().len() == before.turns().len() && s != &before)
        .await;
    assert_eq!(last_assistant_status(&after), Some(TurnStatus::Streaming));
}

#[tokio::test]
async fn a_request_queued_behind_shutdown_is_answered_by_the_drain() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let id = uuid::Uuid::new_v4();
    let (reply, receiver) = ReplySender::channel();
    // Both are queued before the loop runs: it sees the Shutdown first, stops serving, then the
    // teardown drain answers this request instead of dropping it when the channel closes.
    harness.send_command(Command::Shutdown);
    harness.send_command(Command::Request {
        request_id: id,
        session_id: harness.id,
        reply,
        action: Action::SetMode("plan".into()),
    });

    // The drained request is refused the way the stopped loop refuses a command.
    assert_eq!(
        reply_of(receiver).await,
        Reply::Rejected {
            reason: Rejection::ChildNotWaiting
        }
    );
    harness.run_ended().await.unwrap();
}

/// A restoration acknowledged from the Session the live one replaced, while that earlier log is
/// held by another writer: the acknowledgment cannot be written, so the request must reply
/// `Failed`, not `Accepted`.
#[tokio::test]
async fn an_acknowledgment_that_cannot_write_the_earlier_log_replies_failed() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let old = Session::default();
    let old_id = old.id();
    seed(&harness.store, &old);
    let (_held, _) = SessionLog::open_writer(
        &harness.store.log_path(old_id),
        old_id,
        harness.store.origin(),
    )
    .unwrap();

    let reply = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::AcknowledgeRestoration {
            session_id: old_id,
            turn_ids: Vec::new(),
        },
    ))
    .await;

    assert!(matches!(reply, Reply::Failed { .. }), "{reply:?}");
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

/// A background write failure after a batch was acknowledged on enqueue wakes the idle loop and
/// publishes the Session's live error, without needing another append to surface it.
#[tokio::test]
async fn a_background_write_failure_wakes_the_idle_loop_and_publishes_the_error() {
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (mut harness, faults) = LoopHarness::root_with_writer_faults(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    // A same-provider Model change is one durable commit and nothing else: no provider call and
    // no follow-up commit. The first one opens the log and lets the loop's startup writes land.
    let base = CallSettings::on_openai().model;
    let variant = |suffix: &str| model(&format!("{}/{}-{suffix}", base.provider(), base.model()));
    let warmup = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::SetModel(variant("warm")),
    ))
    .await;
    assert!(matches!(warmup, Reply::Accepted { .. }), "{warmup:?}");
    harness.flush().await;
    let lines = read_log(&harness.store.log_path(harness.id)).unwrap().len();
    assert!(lines > 0, "the warmup commit opened the log");
    let turns = harness.session().turns().len();
    faults.fail_write_after(0);

    // The reply is sent when the batch is enqueued, so it says nothing about the write; the
    // failure surfaces later as the Session's live error. Nothing else is committed after this
    // batch, so no later commit is there to observe the failed write.
    let reply = reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        Action::SetModel(variant("lost")),
    ))
    .await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");

    // Nothing more is sent to the loop: no command follows, the commits started no provider
    // call, and nothing further is appended. The failure must surface on its own.
    let session = harness
        .session_until(|session| session.live().error().is_some())
        .await;
    assert!(
        calls.try_recv().is_err(),
        "the commits started no provider call"
    );
    let error = session.live().error().cloned().expect("reported");
    assert!(
        error.to_string().contains("no longer being saved"),
        "{error}"
    );
    assert_eq!(
        session.turns().len(),
        turns,
        "the failure surfaces as a live change, not a further append"
    );
    assert_eq!(
        read_log(&harness.store.log_path(harness.id)).unwrap().len(),
        lines,
        "the failed commit and the error wrote no line"
    );
    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

mod provider_switch {
    use super::super::super::provider_switch_tests::{
        Behaviour, Resolution, inert_child, model, resolution_started, run_turn,
        snapshot_with_model, switching,
    };
    use super::*;

    fn gate() -> &'static tokio::sync::Notify {
        Box::leak(Box::new(tokio::sync::Notify::new()))
    }

    fn approval() -> Action {
        Action::ToolApproval {
            tool_item_id: uuid::Uuid::new_v4(),
            decision: Decision::Approve { note: None },
        }
    }

    #[tokio::test]
    async fn a_decision_refused_during_a_switch_does_not_reject_the_switch() {
        let gate = gate();
        let picked = model("openrouter/moonshotai/kimi-k3");
        let mut s = switching(
            Behaviour::Answer,
            Resolution::Gated(gate, Behaviour::Answer),
            inert_child(),
        );
        run_turn(&mut s.harness, "hello").await;
        let switch = send_request(
            &s.harness,
            uuid::Uuid::new_v4(),
            Action::SetModel(picked.clone()),
        );
        resolution_started(&s).await;

        s.harness.send(approval());
        gate.notify_one();

        snapshot_with_model(&mut s.harness, &picked).await;
        let reply = reply_of(switch).await;
        assert!(
            matches!(reply, Reply::Accepted { ref seqs, .. } if !seqs.is_empty()),
            "{reply:?}"
        );
    }

    #[tokio::test]
    async fn a_request_made_during_a_switch_gets_its_own_reply_and_the_switch_is_answered_after_its_effect()
     {
        let gate = gate();
        let picked = model("openrouter/moonshotai/kimi-k3");
        let mut s = switching(
            Behaviour::Answer,
            Resolution::Gated(gate, Behaviour::Answer),
            inert_child(),
        );
        run_turn(&mut s.harness, "hello").await;
        let mut switch = send_request(
            &s.harness,
            uuid::Uuid::new_v4(),
            Action::SetModel(picked.clone()),
        );
        resolution_started(&s).await;

        let nested = reply_of(send_request(&s.harness, uuid::Uuid::new_v4(), approval())).await;

        assert_eq!(
            nested,
            Reply::Rejected {
                reason: Rejection::NotWaiting
            }
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut switch)
                .await
                .is_err(),
            "the switch has not happened, so it is not answered"
        );
        gate.notify_one();
        let reply = reply_of(switch).await;
        assert!(
            matches!(reply, Reply::Accepted { ref seqs, .. } if !seqs.is_empty()),
            "{reply:?}"
        );
        snapshot_with_model(&mut s.harness, &picked).await;
    }

    #[tokio::test]
    async fn a_switch_retried_while_suspended_gets_the_one_original_reply_and_one_effect() {
        let gate = gate();
        let picked = model("openrouter/moonshotai/kimi-k3");
        let mut s = switching(
            Behaviour::Answer,
            Resolution::Gated(gate, Behaviour::Answer),
            inert_child(),
        );
        run_turn(&mut s.harness, "hello").await;
        let id = uuid::Uuid::new_v4();
        let original = send_request(&s.harness, id, Action::SetModel(picked.clone()));
        resolution_started(&s).await;

        let retry = send_request(&s.harness, id, Action::SetModel(picked.clone()));
        // A command sent after the retry is answered while the switch waits, so the retry
        // has been handled by then.
        let marker = send_request(&s.harness, uuid::Uuid::new_v4(), approval());
        reply_of(marker).await;
        gate.notify_one();

        let first = reply_of(original).await;
        let retried = reply_of(retry).await;
        assert!(
            matches!(first, Reply::Accepted { ref seqs, .. } if !seqs.is_empty()),
            "{first:?}"
        );
        assert_eq!(retried, first);
        snapshot_with_model(&mut s.harness, &picked).await;
        let lines = log_of(&s.harness)
            .await
            .into_iter()
            .filter(|line| line.request_id == Some(id))
            .count();
        assert_eq!(lines, 1, "the retry is answered without a second commit");
    }

    #[tokio::test]
    async fn a_switch_retried_while_suspended_and_then_cancelled_gets_the_one_original_reply() {
        let gate = gate();
        let picked = model("openrouter/moonshotai/kimi-k3");
        let s = switching(
            Behaviour::Answer,
            Resolution::Gated(gate, Behaviour::Answer),
            inert_child(),
        );
        let id = uuid::Uuid::new_v4();
        let original = send_request(&s.harness, id, Action::SetModel(picked.clone()));
        resolution_started(&s).await;

        let retry = send_request(&s.harness, id, Action::SetModel(picked));
        let cancel = send_request(&s.harness, uuid::Uuid::new_v4(), s.harness.cancel_action());
        reply_of(cancel).await;

        let first = reply_of(original).await;
        let retried = reply_of(retry).await;
        assert!(matches!(first, Reply::Rejected { .. }), "{first:?}");
        assert_eq!(retried, first);
        assert!(
            !s.harness.store.log_path(s.harness.id).exists(),
            "no turn ran, so there is no log and no barrier"
        );
    }
}

#[tokio::test]
async fn a_blank_or_too_large_command_is_refused_and_records_no_turn() {
    let harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    let too_large = "x".repeat(miso_core::input_limits::MAX_USER_INPUT_CHARS + 1);
    for (command, reason) in [
        (" \n".to_string(), Rejection::Blank),
        (too_large, Rejection::TooLarge),
    ] {
        let action = Action::SubmitShell {
            submission_id: uuid::Uuid::new_v4(),
            command,
        };
        let reply = reply_of(send_request(&harness, uuid::Uuid::new_v4(), action)).await;
        assert_eq!(reply, Reply::Rejected { reason });
    }
    assert!(harness.session().turns().is_empty());
}
