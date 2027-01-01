//! Loading the Subagents a Snapshot lists: listed, loading, loaded, and what is folded meanwhile.

use std::collections::HashSet;

use uuid::Uuid;

use super::*;
use crate::protocol::{
    ClientCall, ClientMessage, ListedSubagent, ServerMessage, ServerResult, Snapshot,
};
use crate::{RpcError, feed_commit, turns_reply};
use miso_core::test_support::child_with_outcome;
use miso_core::types::{LiveChange, RunOutcome, Session};

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn running_child(root: &Session) -> Session {
    child_with_outcome(root, "general", None)
}

fn finished_child(root: &Session) -> Session {
    child_with_outcome(root, "general", Some(completed()))
}

fn snapshot_of(root: &Session, children: &[&Session]) -> Snapshot {
    let listed = children
        .iter()
        .map(|child| ListedSubagent::of(child).expect("a Subagent"))
        .collect();
    Snapshot::of(0, root.clone(), listed)
}

/// Answers `call` with `child`'s turns, which fit in one reply; whether it was waited for.
fn answer(replicas: &mut Replicas, call: &ClientMessage, child: &Session) -> bool {
    let ClientCall::Turns(params) = &call.call else {
        panic!("a Subagent is asked for with `turns`");
    };
    let ServerMessage::Result {
        result: ServerResult::Turns(reply),
        ..
    } = turns_reply(call.id, params, 1, child)
    else {
        panic!("the turns are read");
    };
    !matches!(replicas.answered(call.id, *reply), Answered::Not)
}

fn replicas(root: &Session, children: &[&Session]) -> Replicas {
    Replicas::new(snapshot_of(root, children))
}

fn ids(replicas: &Replicas) -> Vec<Uuid> {
    replicas.subagents().map(|child| child.id).collect()
}

fn live(change: LiveChange) -> Update {
    Update::Live {
        after_seq: 1,
        change,
    }
}

fn started(child: &Session) -> Update {
    live(LiveChange::ChildStarted {
        session_id: child.id(),
        delegation: child.delegation().expect("a Subagent").clone(),
    })
}

fn ended(child: &Session) -> Update {
    live(LiveChange::ChildEnded {
        session_id: child.id(),
        outcome: completed(),
        context_breakdown: None,
    })
}

fn mode_of(replicas: &Replicas) -> String {
    let child = replicas.subagents().next().expect("a loaded Subagent");
    child.session.live().mode().to_string()
}

#[test]
fn each_listed_subagent_is_asked_for_once() {
    let root = Session::default();
    let (first, second) = (running_child(&root), running_child(&root));
    let done = finished_child(&root);
    let mut replicas = replicas(&root, &[&first, &done, &second]);

    let asked: Vec<Uuid> = replicas.ask_running().into_iter().map(|a| a.0).collect();

    assert_eq!(asked, [first.id(), second.id()], "only the running ones");
    assert!(replicas.ask_running().is_empty(), "no more asks");
    assert_eq!(replicas.ended(), [done.id()]);
    assert!(replicas.ask_finished(done.id()).is_some());
    assert!(replicas.ask_finished(done.id()).is_none(), "once");
    assert!(
        replicas.ask_finished(first.id()).is_none(),
        "a running one is not a finished one"
    );
}

#[test]
fn a_snapshot_of_no_subagents_asks_for_none() {
    let mut replicas = replicas(&Session::default(), &[]);

    assert!(replicas.ask_running().is_empty());
    assert!(replicas.ended().is_empty());
    assert!(!replicas.is_loading());
}

#[test]
fn updates_before_an_answer_are_older_than_it_and_those_after_are_folded() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);
    assert!(replicas.is_loading());

    let mode = |mode: &str| live(LiveChange::Mode(mode.into()));
    assert!(!replicas.apply(child.id(), mode("before")).unwrap());
    assert!(answer(&mut replicas, &ask, &child));
    assert!(!replicas.is_loading());
    assert_ne!(mode_of(&replicas), "before", "it is not folded");
    assert!(replicas.apply(child.id(), mode("after")).unwrap());

    assert_eq!(mode_of(&replicas), "after");
}

#[test]
fn the_roots_announcements_count_while_a_subagent_is_loading() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);

    replicas.apply(root.id(), started(&child)).unwrap();
    assert!(
        replicas.ask_running().is_empty(),
        "one the Daemon joins is not asked for again"
    );
    replicas.apply(root.id(), ended(&child)).unwrap();

    assert!(replicas.unfinished().is_empty());
    assert!(
        replicas.subagents_unfinished(),
        "its Session is still on the way"
    );
    answer(&mut replicas, &ask, &child);
    assert!(!replicas.subagents_unfinished());
    assert_eq!(ids(&replicas), [child.id()]);
}

#[test]
fn a_loading_subagent_of_others_does_not_count() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    replicas.ask_running();

    assert!(!replicas.subagents_unfinished_besides(&HashSet::from([child.id()])));
}

#[test]
fn a_subagent_the_root_announces_is_not_asked_for() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[]);

    replicas.apply(root.id(), started(&child)).unwrap();

    assert!(replicas.ask_running().is_empty());
    assert_eq!(ids(&replicas), [child.id()]);
}

#[test]
fn a_refused_load_is_skipped_and_the_other_subagents_still_load() {
    let root = Session::default();
    let (first, second) = (running_child(&root), running_child(&root));
    let mut replicas = replicas(&root, &[&first, &second]);
    let asks = replicas.ask_running();

    let refused = |replicas: &mut Replicas, id| {
        let error = RpcError::InvalidParams("no".into());
        replicas.refused(id, &error).map(|(child, _)| child)
    };
    assert_eq!(refused(&mut replicas, asks[0].1.id), Some(first.id()));
    answer(&mut replicas, &asks[1].1, &second);

    assert_eq!(ids(&replicas), [second.id()], "the refused one has none");
    assert!(!replicas.is_loading());
    assert!(replicas.unfinished().contains(&first.id()), "it still runs");
    assert_eq!(refused(&mut replicas, Uuid::new_v4()), None);
}

#[test]
fn the_roots_updates_are_folded_in_order_while_subagents_load() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);
    let (mut daemon, mut seq) = (root.clone(), 0);
    let updates = feed_commit(&mut daemon, &mut seq, None, |draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    });

    for update in updates {
        replicas.apply(root.id(), update).unwrap();
    }
    assert!(replicas.root().auto_approval(), "folded before the answer");
    answer(&mut replicas, &ask, &child);

    assert!(replicas.root().auto_approval());
    assert!(matches!(
        replicas.apply(root.id(), Update::Closed),
        Err(Gap::Closed)
    ));
}

#[test]
fn only_a_finished_subagent_is_unloaded_and_stays_listed() {
    let root = Session::default();
    let (done, live) = (finished_child(&root), running_child(&root));
    let mut replicas = replicas(&root, &[&done, &live]);
    let ask = replicas.ask_finished(done.id()).expect("listed");
    answer(&mut replicas, &ask, &done);
    let (_, running) = replicas.ask_running().remove(0);
    answer(&mut replicas, &running, &live);

    assert_eq!(replicas.unload_finished(), [done.id()]);

    assert_eq!(ids(&replicas), [live.id()]);
    assert_eq!(replicas.listed_only().collect::<Vec<_>>(), [(done.id(), 0)]);
}

#[test]
fn a_reattach_keeps_a_copy_until_the_answer_replaces_it() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);
    answer(&mut replicas, &ask, &child);

    replicas.reattach(snapshot_of(&root, &[&child]));
    assert_eq!(ids(&replicas), [child.id()]);
    let (_, again) = replicas.ask_running().remove(0);

    assert!(replicas.is_loading());
    assert_eq!(ids(&replicas), [child.id()]);
    assert!(!answer(&mut replicas, &ask, &child), "an old ask's answer");
    assert!(answer(&mut replicas, &again, &child));
}

#[test]
fn an_old_copy_of_a_subagent_that_ended_waits_for_the_answer() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);
    answer(&mut replicas, &ask, &child);
    replicas.reattach(snapshot_of(&root, &[&child]));
    let (_, again) = replicas.ask_running().remove(0);

    replicas.apply(root.id(), ended(&child)).unwrap();

    assert!(ids(&replicas).is_empty());
    assert!(
        replicas.unload_finished().is_empty(),
        "it is still asked for"
    );
    assert!(answer(&mut replicas, &again, &child));
    assert_eq!(ids(&replicas), [child.id()]);
}

/// `child` as it is on its next Assignment.
fn reassigned(child: &Session) -> Session {
    let mut draft = miso_core::types::event::SessionDraft::new(child.clone());
    draft
        .apply_decider(|s| s.settle_delegation(completed()))
        .unwrap();
    draft.apply_decider(Session::open_assignment).unwrap();
    draft.into_parts().0
}

#[test]
fn an_end_older_than_the_copys_assignment_does_not_retire_it() {
    let root = Session::default();
    let child = running_child(&root);
    let mut replicas = replicas(&root, &[&child]);
    let (_, ask) = replicas.ask_running().remove(0);
    // The answer is ahead of the root's updates: it is on the next Assignment.
    answer(&mut replicas, &ask, &reassigned(&child));

    assert!(!replicas.apply(root.id(), ended(&child)).unwrap());

    assert!(replicas.unfinished().contains(&child.id()));
    let next = reassigned(&child);
    replicas.apply(root.id(), started(&next)).unwrap();
    replicas.apply(root.id(), ended(&next)).unwrap();
    assert!(replicas.unfinished().is_empty());
}

#[test]
fn an_answer_on_an_assignment_not_yet_announced_is_kept() {
    let root = Session::default();
    let done = finished_child(&root);
    let mut draft = miso_core::types::event::SessionDraft::new(done.clone());
    draft.apply_decider(Session::open_assignment).unwrap();
    let next = draft.into_parts().0;
    let mut replicas = replicas(&root, &[&done]);
    let ask = replicas.ask_finished(done.id()).expect("listed");
    // The Subagent started again before the Daemon read it, and the root has yet to say so.
    answer(&mut replicas, &ask, &next);

    assert!(replicas.unload_finished().is_empty(), "it is not finished");
    let mode = live(LiveChange::Mode("plan".into()));
    assert!(replicas.apply(done.id(), mode).unwrap(), "and is folded");
    replicas.apply(root.id(), started(&next)).unwrap();

    assert!(replicas.unfinished().contains(&done.id()));
    assert_eq!(mode_of(&replicas), "plan");
}
