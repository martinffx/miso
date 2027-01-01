//! Which Subagents the store asks for, and what it shows of one it has not loaded.

use super::*;
use crate::agent::{History, Owner, child, prompt_head};
use crate::test_support::{approving_child, ask, child_with_outcome, with_outcome};
use miso_client::{ChildSnapshot, ListedSubagent, RpcError, ServerError};
use miso_core::protocol::{Decision, QuestionResponse};
use miso_core::question::QuestionReply;
use miso_core::types::{CallCost, CallUsage, ContextFill, RunOutcome, SessionUsage};

fn asked(wire: &FakeConnection) -> Vec<Uuid> {
    wire.sent()
        .into_iter()
        .filter_map(|message| match message.call {
            ClientCall::Subagent(params) => Some(params.subagent_id),
            _ => None,
        })
        .collect()
}

fn finished(root: &Session, definition: &str) -> Session {
    child_with_outcome(
        root,
        definition,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    )
}

fn subagent_reply(child: &Session) -> ChildSnapshot {
    ChildSnapshot::of(child.id(), 1, child.clone(), child.live())
}

/// `child` having spent 200 output tokens.
fn spend(child: &mut Session) {
    miso_core::types::apply_certain_decider(child, |s| {
        s.record_usage(
            &"openai/gpt-a".parse().unwrap(),
            CallUsage {
                tokens: miso_core::provider::types::TokenCounts {
                    input: 1_000,
                    cached: 0,
                    output: 200,
                },
                cost: CallCost::Billed(miso_core::provider::types::MicroUsd(42)),
                context: ContextFill {
                    used: 10,
                    window: None,
                },
            },
        )
    });
}

/// A store attached to `root`, which lists `children` with no Session of theirs. The fake Daemon
/// holds none of them: a test answers with `holding_subagent` before the ask.
fn attached(root: &Session, children: &[&Session]) -> (AgentStore, FakeConnection) {
    let wire = FakeConnection::default();
    for child in children {
        wire.holding_subagent(subagent_reply(child));
    }
    let listed = children
        .iter()
        .map(|child| ListedSubagent::of(child).expect("a Subagent"))
        .collect();
    let attach = Snapshot {
        subagents: listed,
        ..snapshot(root.clone())
    };
    let store = AgentStore::remote(Box::new(wire.clone()), open(), attach);
    (store, wire)
}

/// The parts of a frame that read what arrived.
fn frame(store: &mut AgentStore) {
    store.drain_inbound();
    store.drain_inbound();
    store.pin_root();
    store.observe_children();
    store.observe_prompts();
}

fn history(store: &AgentStore, id: Uuid) -> History {
    child(store.state(), id).expect("listed").history().clone()
}

#[test]
fn after_attach_only_running_subagents_are_requested() {
    let root = Session::default();
    let running = child_with_outcome(&root, "running", None);
    let done = finished(&root, "finished");

    let (mut store, wire) = attached(&root, &[&running, &done]);
    frame(&mut store);

    assert_eq!(asked(&wire), [running.id()]);
    assert!(matches!(history(&store, running.id()), History::Loaded(_)));
    assert!(matches!(history(&store, done.id()), History::Listed));
    let view = child(store.state(), done.id()).unwrap();
    assert_eq!(view.label(), "finished label", "listed by name");
    assert!(matches!(view.outcome(), Some(RunOutcome::Completed { .. })));
}

#[test]
fn a_viewed_finished_subagent_is_requested_once_and_loads() {
    let root = Session::default();
    let done = finished(&root, "general");
    let (mut store, wire) = attached(&root, &[&done]);
    frame(&mut store);

    store.view_subagent(Some(done.id()));
    store.pin_root();
    store.observe_listing();
    assert!(matches!(history(&store, done.id()), History::Loading));
    // Every frame says what is viewed.
    store.view_subagent(Some(done.id()));
    frame(&mut store);
    store.view_subagent(Some(done.id()));

    assert!(matches!(history(&store, done.id()), History::Loaded(_)));
    assert_eq!(asked(&wire), [done.id()]);
}

#[test]
fn a_subagent_chosen_in_the_context_tab_is_requested() {
    let root = Session::default();
    let done = finished(&root, "general");
    let (mut store, wire) = attached(&root, &[&done]);

    store.choose_subagent(Some(done.id()));
    frame(&mut store);

    assert_eq!(asked(&wire), [done.id()]);
    assert!(matches!(history(&store, done.id()), History::Loaded(_)));
}

#[test]
fn attaching_again_requests_what_is_running_or_viewed_and_nothing_else() {
    let root = Session::default();
    let running = child_with_outcome(&root, "running", None);
    let viewed = finished(&root, "viewed");
    let idle = finished(&root, "idle");
    let (mut store, wire) = attached(&root, &[&running, &viewed, &idle]);
    store.view_subagent(Some(viewed.id()));
    frame(&mut store);
    let before = asked(&wire).len();

    wire.arrive(updated(root.id(), Update::Lagged));
    frame(&mut store);
    let attach = wire.sent().last().expect("an attach").id;
    let listed = [&running, &viewed, &idle]
        .map(|child| ListedSubagent::of(child).expect("a Subagent"))
        .to_vec();
    wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(Snapshot {
            subagents: listed,
            ..snapshot(root.clone())
        })),
    ));
    frame(&mut store);

    assert_eq!(asked(&wire)[before..], [running.id(), viewed.id()]);
}

#[test]
fn an_announced_subagent_is_loading_and_not_requested() {
    let root = Session::default();
    let started = child_with_outcome(&root, "general", None);
    let (mut store, wire) = attached(&root, &[]);

    wire.arrive(updated(
        root.id(),
        Update::Live {
            after_seq: 0,
            change: LiveChange::ChildStarted {
                session_id: started.id(),
                delegation: started.delegation().expect("a child").clone(),
            },
        },
    ));
    frame(&mut store);
    store.view_subagent(Some(started.id()));
    frame(&mut store);

    assert!(matches!(history(&store, started.id()), History::Loading));
    assert!(asked(&wire).is_empty(), "the Daemon joins it unasked");
}

#[test]
fn a_subagent_that_ends_unloaded_shows_how_it_ended() {
    let root = Session::default();
    let running = child_with_outcome(&root, "general", None);
    let wire = FakeConnection::default();
    let attach = Snapshot {
        subagents: vec![ListedSubagent::of(&running).expect("a Subagent")],
        ..snapshot(root.clone())
    };
    let mut store = AgentStore::remote(Box::new(wire.clone()), open(), attach);
    store.pin_root();
    store.observe_children();

    wire.arrive(updated(
        root.id(),
        Update::Live {
            after_seq: 0,
            change: LiveChange::ChildEnded {
                session_id: running.id(),
                context_breakdown: None,
                outcome: RunOutcome::Cancelled {
                    incomplete_response: String::new(),
                },
            },
        },
    ));
    store.drain_inbound();
    store.pin_root();
    store.observe_listing();

    let view = child(store.state(), running.id()).expect("listed");
    assert!(matches!(view.outcome(), Some(RunOutcome::Cancelled { .. })));
}

#[test]
fn an_approval_of_an_unopened_running_subagent_can_be_answered() {
    let root = Session::default();
    let (approving, calls) = approving_child(&root, "general");
    let (mut store, wire) = attached(&root, &[&approving]);
    frame(&mut store);

    let head = prompt_head(store.state()).expect("the approval waits");
    assert_eq!(head.owner, Owner::Child(approving.id()));
    assert!(store.decide(calls[0], Decision::Approve { note: None }));

    assert!(wire.sent().iter().any(|message| matches!(
        &message.call,
        ClientCall::Request(params) if params.session_id == approving.id()
            && matches!(params.action, Action::ToolApproval { .. })
    )));
}

#[test]
fn a_question_of_an_unopened_running_subagent_can_be_answered() {
    let root = Session::default();
    let mut asking = child_with_outcome(&root, "asker", None);
    miso_core::types::apply_start_assistant_turn(&mut asking).unwrap();
    let call = ask(&mut asking, 0);
    assert!(miso_core::types::apply_certain_decider(&mut asking, |s| s.await_tool_response()));
    let (mut store, wire) = attached(&root, &[&asking]);
    frame(&mut store);

    let head = prompt_head(store.state()).expect("the question waits");
    assert_eq!(head.owner, Owner::Child(asking.id()));
    let id = head.shown_question().expect("a question").0.id;
    assert_eq!(id.tool_item_id, call);
    store.reply(QuestionResponse {
        id,
        reply: QuestionReply::Declined {},
    });

    assert!(wire.sent().iter().any(|message| matches!(
        &message.call,
        ClientCall::Request(params) if matches!(params.action, Action::QuestionResponse(_))
    )));
}

#[test]
fn usage_totals_are_the_same_before_and_after_a_running_subagent_loads() {
    let root = Session::default();
    let mut running = child_with_outcome(&root, "general", None);
    spend(&mut running);
    let (mut store, _wire) = attached(&root, &[&running]);
    let before: SessionUsage = store.usage_with_running_subagents();
    assert_eq!(before.tokens.output, 200, "from the listing");

    frame(&mut store);

    assert!(matches!(history(&store, running.id()), History::Loaded(_)));
    assert_eq!(store.usage_with_running_subagents(), before);
}

#[test]
fn a_failed_load_keeps_its_reason_and_viewing_again_retries() {
    let root = Session::default();
    let done = finished(&root, "general");
    let (mut store, wire) = attached(&root, &[]);
    wire.arrive(updated(root.id(), Update::Lagged));
    frame(&mut store);
    let attach = wire.sent().last().expect("an attach").id;
    wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(Snapshot {
            subagents: vec![ListedSubagent::of(&done).expect("a Subagent")],
            ..snapshot(root.clone())
        })),
    ));
    frame(&mut store);

    store.view_subagent(Some(done.id()));
    frame(&mut store);

    let History::Failed(reason) = history(&store, done.id()) else {
        panic!("the Daemon holds no such Subagent");
    };
    let refusal = RpcError::Server(ServerError::NotFound {
        message: "no such Subagent".into(),
    });
    assert_eq!(*reason, *refusal.to_string());
    assert!(!store.is_closed(), "the root is still followed");
    assert!(store.set_mode("plan".into()));

    wire.holding_subagent(subagent_reply(&with_outcome(
        &done,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    )));
    store.view_subagent(None);
    store.view_subagent(Some(done.id()));
    frame(&mut store);

    assert!(matches!(history(&store, done.id()), History::Loaded(_)));
}

#[test]
fn a_held_copy_of_a_subagent_that_ended_while_away_is_not_counted_twice() {
    let root = Session::default();
    let mut running = child_with_outcome(&root, "general", None);
    spend(&mut running);
    let (mut store, wire) = attached(&root, &[&running]);
    store.view_subagent(Some(running.id()));
    frame(&mut store);
    assert!(matches!(history(&store, running.id()), History::Loaded(_)));

    // It ended while the Client was away: the root's total now includes it.
    let ended = with_outcome(
        &running,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let mut imported = root.clone();
    assert!(miso_core::types::apply_certain_decider(
        &mut imported,
        |s| s.import_child_result(&ended)
    ));
    wire.withholding_subagents();
    wire.arrive(updated(root.id(), Update::Lagged));
    frame(&mut store);
    let attach = wire.sent().last().expect("an attach").id;
    wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(Snapshot {
            subagents: vec![ListedSubagent::of(&ended).expect("a Subagent")],
            ..snapshot(imported.clone())
        })),
    ));
    // The answer for the viewed Subagent is still on its way.
    frame(&mut store);
    assert_eq!(asked(&wire), [running.id(), running.id()]);

    assert_eq!(store.usage_with_running_subagents(), *imported.usage());
}

#[test]
fn a_finished_copy_nothing_looks_at_is_kept_over_an_attach_until_a_later_assignment() {
    let root = Session::default();
    let done = finished(&root, "general");
    let (mut store, wire) = attached(&root, &[&done]);
    store.view_subagent(Some(done.id()));
    frame(&mut store);
    frame(&mut store);
    store.view_subagent(None);

    let listed = ListedSubagent::of(&done).expect("a Subagent");
    let later = ListedSubagent {
        assignment_number: listed.assignment_number + 1,
        ..listed.clone()
    };
    for (listed, kept) in [(listed, true), (later, false)] {
        wire.arrive(updated(root.id(), Update::Lagged));
        frame(&mut store);
        let attach = wire.sent().last().expect("an attach").id;
        wire.arrive(answer(
            attach,
            ServerResult::Snapshot(Box::new(Snapshot {
                subagents: vec![listed],
                ..snapshot(root.clone())
            })),
        ));
        frame(&mut store);

        let history = history(&store, done.id());
        assert_eq!(matches!(history, History::Loaded(_)), kept, "{history:?}");
        assert_eq!(matches!(history, History::Listed), !kept, "{history:?}");
    }
    assert_eq!(asked(&wire), [done.id()]);
}
