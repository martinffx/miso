use super::*;
use crate::agent::live_session::attach::{Attachment, Lagged, SessionUpdate, Start};
use crate::agent::protocol::ReplySender;
use crate::agent::replica::Replica;
use crate::agent::types::event::LiveDelta;
use tokio::sync::broadcast::error::TryRecvError;

fn commit_turn(live: &mut LiveSession, text: &str) {
    live.change(|draft| add_finished_user_turn(draft, text));
}

fn start_assistant(live: &mut LiveSession) {
    live.change(|draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
    });
}

fn chunk(live: &LiveSession) -> LiveDelta {
    live.session().response_text_delta("x").unwrap()
}

/// The lines on disk once every commit so far is written.
async fn logged(live: &LiveSession) -> Vec<crate::session_store::log::LogLine> {
    live.flush().await.unwrap();
    log_lines(live.store(), live.session().id())
}

fn seqs(lines: &[crate::session_store::log::LogLine]) -> Vec<u64> {
    lines.iter().map(|line| line.seq).collect()
}

/// A Replica started from the Snapshot `attached` began with, as a follower holds it.
fn replica_of(attached: &Attachment) -> Replica {
    let Start::Snapshot { seq, session } = &attached.start else {
        panic!("expected a snapshot");
    };
    Replica::new(*seq, (**session).clone())
}

/// The updates already waiting for `attached`, folded into `client` as a follower would.
async fn apply_updates(client: &mut Replica, attached: &mut Attachment) -> Vec<SessionUpdate> {
    let mut got = Vec::new();
    while let Ok(update) =
        tokio::time::timeout(std::time::Duration::from_millis(50), attached.recv()).await
    {
        let Some(update) = update.unwrap() else { break };
        client.apply(&update).unwrap();
        got.push(update);
    }
    got
}

#[tokio::test]
async fn attach_none_gives_a_snapshot_then_committed_lines_and_deltas() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "first");
    let mut attached = live.attach(None).await.unwrap();
    let Start::Snapshot { seq, session } = &attached.start else {
        panic!("expected a snapshot");
    };
    let seq = *seq;
    assert_eq!(seq, logged(&live).await.len() as u64);
    assert!(session.same(live.session()));
    let mut client = replica_of(&attached);

    commit_turn(&mut live, "second");
    // One commit that applies events and then streams: the delta follows the events' lines.
    live.change(|draft| {
        add_finished_user_turn(draft, "third");
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        let delta = draft.session().response_text_delta("Hel").unwrap();
        draft.stream(&delta).unwrap();
    });
    let delta = live.session().response_text_delta("lo").unwrap();
    live.stream(delta.clone()).unwrap();

    let got = apply_updates(&mut client, &mut attached).await;
    let last_line = *logged(&live).await.last().map(|l| &l.seq).unwrap();
    let shape: Vec<&str> = got
        .iter()
        .map(|update| match update {
            SessionUpdate::Committed(_) => "lines",
            SessionUpdate::Delta { .. } => "delta",
            SessionUpdate::Live { .. } => "live",
        })
        .collect();
    assert_eq!(shape, ["lines", "lines", "delta", "delta", "delta"]);
    for update in &got {
        if let SessionUpdate::Delta { after_seq, .. } = update {
            assert_eq!(*after_seq, last_line, "after the lines the draft applied");
        }
    }
    assert_eq!(client.session().turns(), live.session().turns());
}

#[tokio::test]
async fn attach_since_returns_exactly_the_later_lines_and_drops_the_overlap() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    let after_first = logged(&live).await.len() as u64;
    commit_turn(&mut live, "two");
    commit_turn(&mut live, "three");
    let all = logged(&live).await;

    let mut attached = live.attach(Some(after_first)).await.unwrap();
    let Start::Events(lines) = &attached.start else {
        panic!("expected events");
    };
    assert_eq!(seqs(lines), seqs(&all[after_first as usize..]));

    // A commit after the attach reaches the receiver once.
    commit_turn(&mut live, "four");
    let newest = logged(&live).await;
    let mut got = Vec::new();
    while let Ok(update) =
        tokio::time::timeout(std::time::Duration::from_millis(50), attached.recv()).await
    {
        let Some(SessionUpdate::Committed(lines)) = update.unwrap() else {
            break;
        };
        got.extend(seqs(&lines));
    }
    let mut expected = seqs(&all[after_first as usize..]);
    expected.extend(seqs(&newest[all.len()..]));
    let mut joined = seqs(match &attached.start {
        Start::Events(lines) => lines,
        Start::Snapshot { .. } => unreachable!(),
    });
    joined.extend(got);
    assert_eq!(joined, expected, "no gap and no duplicate");
}

#[tokio::test]
async fn attach_with_a_future_seq_returns_a_snapshot() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    let attached = live.attach(Some(9999)).await.unwrap();
    assert!(matches!(attached.start, Start::Snapshot { .. }));
}

#[tokio::test]
async fn a_root_with_no_log_attaches_at_seq_zero() {
    let (_dir, live) = new_live();
    let attached = live.attach(None).await.unwrap();
    assert!(matches!(attached.start, Start::Snapshot { seq: 0, .. }));
    let attached = live.attach(Some(0)).await.unwrap();
    assert!(matches!(&attached.start, Start::Events(lines) if lines.is_empty()));
}

#[tokio::test]
async fn a_lagged_receiver_is_detected_and_a_snapshot_recovers_what_deltas_it_missed() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    start_assistant(&mut live);
    let mut attached = live.attach(None).await.unwrap();
    for _ in 0..2000 {
        let delta = chunk(&live);
        live.stream(delta).unwrap();
    }
    assert!(matches!(attached.recv().await, Err(Lagged(_))));

    // The missed deltas are not in any line: only a snapshot has them.
    let mut again = live.attach(None).await.unwrap();
    let Start::Snapshot { session, .. } = &again.start else {
        panic!("expected a snapshot");
    };
    assert!(session.same(live.session()));
    let delta = chunk(&live);
    live.stream(delta).unwrap();
    assert!(matches!(
        again.recv().await,
        Ok(Some(SessionUpdate::Delta { .. }))
    ));
}

#[tokio::test]
async fn a_held_requests_deltas_reach_a_follower_at_once() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "before");
    let mut attached = live.attach(None).await.unwrap();

    let (reply, _receiver) = ReplySender::channel();
    assert!(live.begin_request(Uuid::new_v4(), reply));
    start_assistant(&mut live);

    let Some(SessionUpdate::Delta { delta, .. }) = attached.recv().await.unwrap() else {
        panic!("expected the delta before the request finishes");
    };
    assert!(matches!(delta, LiveDelta::AssistantTurnStarted { .. }));
}

#[tokio::test]
async fn a_follower_of_a_log_left_by_a_new_session_sees_it_end_and_attaches_to_the_next() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "old");
    let mut follower = live.attach(None).await.unwrap();

    let settings = live.session().settings().clone();
    live.begin_new_session(settings, false).await;
    assert!(
        follower.recv().await.unwrap().is_none(),
        "the channel closed"
    );

    let mut next = live.attach(None).await.unwrap();
    assert_ne!(
        next.session_id, follower.session_id,
        "the client can tell the Session changed"
    );
    assert_eq!(next.session_id, live.session().id());
    assert!(matches!(next.start, Start::Snapshot { seq: 0, .. }));
    commit_turn(&mut live, "new");
    let Some(SessionUpdate::Committed(lines)) = next.recv().await.unwrap() else {
        panic!("expected the new log's lines");
    };
    assert_eq!(lines[0].seq, 1);
    assert!(matches!(lines[0].event, SessionEvent::Created { .. }));
}

/// A Follower re-attaches the moment its feed closes, on another thread, while `/new` is still
/// swapping the fresh Session in: whenever it lands, it must be given the fresh Session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follower_that_re_attaches_as_a_new_session_begins_gets_the_fresh_session() {
    for round in 0..300 {
        let (_dir, mut live) = new_live();
        commit_turn(&mut live, "old");
        let feed = live.feed_handle();
        let mut follower = feed.attach(None).await.unwrap();
        let reattached = tokio::spawn(async move {
            assert!(follower.recv().await.unwrap().is_none(), "the feed closed");
            feed.attach(None).await.unwrap()
        });

        let settings = live.session().settings().clone();
        live.begin_new_session(settings, false).await;

        let next = reattached.await.unwrap();
        assert_eq!(
            next.session_id,
            live.session().id(),
            "round {round}: the re-attached Follower was given the Session that was left"
        );
    }
}

#[tokio::test]
async fn a_follower_of_a_turnless_roots_deleted_log_sees_it_end() {
    let (_dir, mut live) = new_live();
    let turn_id = live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("only turn")))
            .unwrap()
    });
    let mut follower = live.attach(None).await.unwrap();

    live.change(|draft| {
        draft
            .apply([SessionEvent::TurnRemoved { turn_id }])
            .unwrap()
    });

    assert!(follower.recv().await.unwrap().is_none());
}

#[tokio::test]
async fn a_requests_held_commits_reach_a_follower_as_one_batch_after_it_finishes() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "before");
    let written = logged(&live).await.len() as u64;
    let mut attached = live.attach(None).await.unwrap();

    let request_id = Uuid::new_v4();
    let (reply, _receiver) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    commit_turn(&mut live, "held one");
    commit_turn(&mut live, "held two");
    assert!(matches!(
        attached.updates.try_recv(),
        Err(TryRecvError::Empty)
    ));

    // A snapshot taken now is the Session as of the last written line, without the held turns.
    let mid = live.attach(None).await.unwrap();
    let Start::Snapshot { seq, session } = &mid.start else {
        panic!("expected a snapshot");
    };
    assert_eq!(*seq, written);
    assert_eq!(session.turns().len(), 1);

    live.finish_request();
    let Some(SessionUpdate::Committed(lines)) = attached.recv().await.unwrap() else {
        panic!("expected one batch");
    };
    assert_eq!(seqs(&lines)[0], written + 1);
    assert!(lines.iter().all(|line| line.request_id == Some(request_id)));
    assert_eq!(lines.iter().filter(|line| line.end).count(), 1);
    assert!(matches!(
        attached.updates.try_recv(),
        Err(TryRecvError::Empty)
    ));

    let after = live.attach(None).await.unwrap();
    let Start::Snapshot { seq, session } = &after.start else {
        panic!("expected a snapshot");
    };
    assert_eq!(*seq, *lines.last().map(|l| &l.seq).unwrap());
    assert_eq!(session.turns().len(), 3);
}

/// Commits an assistant turn holding one Running tool item and returns its id.
fn start_running_tool(live: &mut LiveSession) -> crate::agent::types::ItemId {
    start_assistant(live);
    live.change(|draft| {
        let id = draft
            .apply_decider(|s| s.append_provider_tool_call("call", "call", "todo", "{}"))
            .unwrap();
        draft
            .apply_decider(|s| {
                s.prepare_provider_tool(id, crate::tool::GateRequest::new(serde_json::json!({})))
            })
            .unwrap();
        draft
            .apply_decider(|s| s.start_provider_tool_item(id))
            .unwrap();
        id
    })
}

#[tokio::test]
async fn a_follower_receives_tool_progress_as_a_delta_and_can_apply_it() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    let item_id = start_running_tool(&mut live);
    let mut attached = live.attach(None).await.unwrap();
    let mut client = replica_of(&attached);

    live.stream(LiveDelta::ToolProgress {
        item_id,
        progress: progress(),
    })
    .unwrap();

    let got = apply_updates(&mut client, &mut attached).await;
    assert!(matches!(
        &got[..],
        [SessionUpdate::Delta {
            delta: LiveDelta::ToolProgress { .. },
            ..
        }]
    ));
    assert_eq!(
        client
            .session()
            .live()
            .tool_progress()
            .get(&item_id)
            .map(|progress| progress.text.as_str()),
        Some("working")
    );
}

#[tokio::test]
async fn a_follower_keeps_a_tool_start_time_through_output_and_loses_it_when_the_tool_settles() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    let item_id = start_running_tool(&mut live);
    let mut attached = live.attach(None).await.unwrap();
    let mut client = replica_of(&attached);
    let started_at = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

    live.stream(LiveDelta::ToolProgress {
        item_id,
        progress: crate::tool::context::ToolProgress {
            started_at: Some(started_at),
            text: String::new(),
            data: None,
        },
    })
    .unwrap();
    apply_updates(&mut client, &mut attached).await;
    assert_eq!(
        client
            .session()
            .live()
            .tool_progress()
            .get(&item_id)
            .and_then(|progress| progress.started_at),
        Some(started_at)
    );

    // The settling is the only thing that tells the follower: no delta removes progress.
    live.change(|draft| {
        draft.apply_decider(|s| {
            s.settle_provider_tool(
                item_id,
                crate::tool::ToolResult::Completed {
                    output: crate::tool::ToolOutput::from("done"),
                },
            )
        })
    })
    .unwrap();
    apply_updates(&mut client, &mut attached).await;

    assert!(
        client
            .session()
            .live()
            .tool_progress()
            .get(&item_id)
            .is_none()
    );
}

/// Moves `live` into a task that never polls it again, as a loop does while it awaits something
/// else (a provider switch resolving). Dropping the returned task ends it.
fn park(live: LiveSession) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _held = live;
        std::future::pending::<()>().await;
    })
}

#[tokio::test]
async fn a_feed_handle_attaches_while_the_live_session_is_held_by_a_suspended_loop() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "first");
    let feed = live.feed_handle();
    let written = logged(&live).await.len() as u64;
    let before_request = live.session().clone();
    let (reply, _receiver) = ReplySender::channel();
    assert!(live.begin_request(uuid::Uuid::new_v4(), reply));
    commit_turn(&mut live, "held by the open request");
    let parked = park(live);

    let attached = tokio::time::timeout(std::time::Duration::from_secs(5), feed.attach(None))
        .await
        .expect("attach does not wait for the loop")
        .unwrap();

    let Start::Snapshot { seq, session } = &attached.start else {
        panic!("expected a snapshot");
    };
    assert_eq!(
        *seq, written,
        "the held request's lines are not written yet"
    );
    assert!(
        session.same(&before_request),
        "the Session before the request"
    );
    parked.abort();
}

#[tokio::test]
async fn a_feed_handle_follows_what_the_live_session_writes_after_it() {
    let (_dir, mut live) = new_live();
    let feed = live.feed_handle();
    let mut attached = feed.attach(None).await.unwrap();
    assert!(matches!(attached.start, Start::Snapshot { seq: 0, .. }));

    commit_turn(&mut live, "first");
    let again = feed.attach(None).await.unwrap();

    let Some(SessionUpdate::Committed(lines)) = attached.recv().await.unwrap() else {
        panic!("expected the lines");
    };
    let Start::Snapshot { seq, session } = &again.start else {
        panic!("expected a snapshot");
    };
    assert_eq!(*seq, lines.last().unwrap().seq);
    assert!(session.same(live.session()));
}

#[tokio::test]
async fn a_feed_handle_reads_the_lines_after_a_seq_from_the_log() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "one");
    let after_first = logged(&live).await.len() as u64;
    commit_turn(&mut live, "two");
    let all = logged(&live).await;
    let feed = live.feed_handle();
    let parked = park(live);

    let attached = feed.attach(Some(after_first)).await.unwrap();

    let Start::Events(lines) = &attached.start else {
        panic!("expected events");
    };
    assert_eq!(seqs(lines), seqs(&all[after_first as usize..]));
    parked.abort();
}

#[tokio::test]
async fn a_feed_handle_follows_the_fresh_session_after_a_new_session() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "old");
    let feed = live.feed_handle();
    let mut old = feed.attach(None).await.unwrap();

    let settings = live.session().settings().clone();
    live.begin_new_session(settings, false).await;

    assert!(old.recv().await.unwrap().is_none(), "the old feed ended");
    let next = feed.attach(None).await.unwrap();
    assert_eq!(next.session_id, live.session().id());
    assert!(matches!(next.start, Start::Snapshot { seq: 0, .. }));
}

#[tokio::test]
async fn an_emitted_live_change_reaches_a_follower_after_the_lines_it_followed() {
    use crate::agent::types::LiveChange;
    let (_dir, mut live) = new_live();
    let mut attached = live.attach(None).await.unwrap();

    live.change(|draft| {
        add_finished_user_turn(draft, "first");
        draft.emit(LiveChange::Mode("plan".into()));
    });
    live.change(|draft| draft.emit(LiveChange::Mode("plan".into())));

    let last_line = *logged(&live).await.last().map(|l| &l.seq).unwrap();
    let got = apply_updates(&mut replica_of(&attached), &mut attached).await;
    let shape: Vec<&str> = got
        .iter()
        .map(|update| match update {
            SessionUpdate::Committed(_) => "lines",
            SessionUpdate::Live { .. } => "live",
            SessionUpdate::Delta { .. } => "delta",
        })
        .collect();
    assert_eq!(shape[0], "lines");
    assert!(shape[1..].iter().all(|kind| *kind == "live"));
    let SessionUpdate::Live { after_seq, change } = &got[1] else {
        panic!("expected the live change");
    };
    assert_eq!(*after_seq, last_line);
    assert!(matches!(change, LiveChange::Mode(mode) if mode == "plan"));
}

#[tokio::test]
async fn a_feed_ends_when_its_live_session_is_dropped() {
    let (_dir, mut live) = new_live();
    commit_turn(&mut live, "first");
    let handle = live.feed_handle();
    let attached = live.attach(None).await.unwrap();
    let written = logged(&live).await.len() as u64;

    drop(live);

    // A handle never keeps the feed open.
    let ended = |mut attached: Attachment| async move {
        tokio::time::timeout(std::time::Duration::from_secs(5), attached.recv())
            .await
            .expect("the feed has ended")
            .unwrap()
            .is_none()
    };
    assert!(ended(attached).await);
    let after = handle.attach(None).await.unwrap();
    let Start::Snapshot { seq, .. } = &after.start else {
        panic!("expected a snapshot");
    };
    assert_eq!(*seq, written);
    assert!(ended(after).await);
}
