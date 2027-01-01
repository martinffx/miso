//! The children of a remote store: each child's feed folds into its own copy, listed for the
//! children slice's selectors (the Agent Rows, the inspector and the `/agents` picker read
//! them; `run/tests/remote_transport.rs` draws them).

use super::*;
use crate::Shared;
use crate::agent::{child, children_in_launch_order, children_slice};
use crate::test_support::child_with_outcome;
use miso_client::{ChildSnapshot, ListedSubagent};
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::types::RunOutcome;

/// A remote store over a fake Daemon, held as the Components hold it.
struct World {
    store: Shared<AgentStore>,
    wire: FakeConnection,
    root: Session,
}

impl World {
    fn new() -> Self {
        Self::over(Session::default(), Vec::new())
    }

    fn over(root: Session, children: Vec<ChildSnapshot>) -> Self {
        let wire = FakeConnection::default();
        let listed = children
            .iter()
            .map(|child| ListedSubagent::of(&child.session).expect("a Subagent"))
            .collect();
        let snapshot = Snapshot {
            seq: 0,
            session: root.clone(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: listed,
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        for child in children {
            wire.holding_subagent(child);
        }
        let store = AgentStore::remote(Box::new(wire.clone()), open(), snapshot);
        let world = Self {
            store: Shared::new(store),
            wire,
            root,
        };
        world.frame();
        world
    }

    /// The frame: drain, pin, and read the children the root lists.
    fn frame(&self) {
        let mut store = self.store.borrow_mut();
        store.drain_inbound();
        store.pin_root();
        store.observe_children();
        store.record_delivered_results();
    }

    fn receive(&self, session_id: Uuid, update: Update) {
        self.wire.arrive(updated(session_id, update));
        self.frame();
    }

    fn root_update(&self, update: Update) {
        self.receive(self.root.id(), update);
    }

    /// A running child of the root, not yet announced.
    fn child(&self, definition: &str) -> Session {
        child_with_outcome(&self.root, definition, None)
    }

    /// The root announces `child`, and the child's feed starts with its `Created` line.
    fn start(&self, child: &Session) {
        self.root_update(Update::Live {
            after_seq: 0,
            change: LiveChange::ChildStarted {
                session_id: child.id(),
                delegation: child.delegation().expect("a child").clone(),
            },
        });
        self.receive(
            child.id(),
            Update::Committed {
                lines: vec![created(child)],
            },
        );
    }

    fn end(&self, child: &Session, outcome: RunOutcome) {
        self.root_update(Update::Live {
            after_seq: 0,
            change: LiveChange::ChildEnded {
                session_id: child.id(),
                context_breakdown: child.assignment_breakdown(),
                outcome,
            },
        });
    }

    fn root_copy(&self) -> Session {
        self.store.borrow().root().expect("pinned").clone()
    }

    /// The children the root copy lists, in order: what a Snapshot replaces.
    fn held(&self) -> Vec<Uuid> {
        self.root_copy()
            .live()
            .children()
            .iter()
            .map(|(id, _)| *id)
            .collect()
    }

    /// The children the store's slice knows, in launch order.
    fn listed(&self) -> Vec<Uuid> {
        let store = self.store.borrow();
        children_in_launch_order(store.state())
            .iter()
            .map(|view| view.id())
            .collect()
    }
}

/// The first line of a child's feed: the whole child Session.
fn created(child: &Session) -> LogLine {
    line(
        1,
        SessionEvent::Created {
            id: child.id(),
            kind: child.kind().clone(),
            origin: SessionOrigin::new("/work".into(), "/work".into()).unwrap(),
            branch: None,
            created_at: Utc::now(),
            session: Box::new(child.clone()),
        },
    )
}

fn streamed(text: &str) -> [Update; 2] {
    let item_id = Uuid::new_v4();
    [
        Update::Delta {
            after_seq: 1,
            delta: LiveDelta::AssistantTurnStarted {
                turn_id: Uuid::new_v4(),
                started_at: Utc::now(),
            },
        },
        Update::Delta {
            after_seq: 1,
            delta: LiveDelta::TextChunk {
                item_id,
                text: text.into(),
            },
        },
    ]
}

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

/// The text the Session's last assistant turn has streamed.
fn streamed_text(session: &Session) -> String {
    session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .map(|turn| {
            turn.items()
                .iter()
                .filter_map(|item| match &**item {
                    miso_core::types::Item::Response(response) => {
                        Some(response.text().into_owned())
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_childs_feed_folds_into_its_own_copy() {
    let world = World::new();
    let child = world.child("general");
    assert!(world.listed().is_empty());

    world.start(&child);
    for update in streamed("combing the repository") {
        world.receive(child.id(), update);
    }
    world.receive(
        child.id(),
        Update::Live {
            after_seq: 1,
            change: LiveChange::Error(Some(AgentError::Other("rate limited".into()))),
        },
    );

    assert_eq!(world.listed(), [child.id()]);
    let store = world.store.borrow();
    let copy = self::child(store.state(), child.id())
        .unwrap()
        .session()
        .expect("loaded");
    assert_eq!(copy.delegation().unwrap().label, "general label");
    assert_eq!(streamed_text(copy), "combing the repository");
    assert_eq!(
        copy.live().error().map(|error| error.to_string()),
        Some("rate limited".into())
    );
    assert!(
        self::child(store.state(), child.id())
            .unwrap()
            .outcome()
            .is_none()
    );
}

#[test]
fn children_are_listed_in_the_order_they_started() {
    let world = World::new();
    let (first, second) = (world.child("first-agent"), world.child("second-agent"));

    world.start(&second);
    world.start(&first);

    assert_eq!(world.listed(), [second.id(), first.id()]);
}

#[test]
fn a_child_finished_before_join_keeps_its_last_breakdown_even_if_the_log_already_settled_it() {
    use miso_core::types::{ContextBreakdown, ContextFill};

    let world = World::new();
    let child = child_with_outcome(&world.root, "general", Some(completed()));
    let mut finished = child.clone();
    finished
        .live_mut()
        .set_context_breakdown(Arc::new(ContextBreakdown {
            model: "openai/gpt-test".parse().unwrap(),
            fill: ContextFill {
                used: 19,
                window: None,
            },
            items: Vec::new(),
        }));
    world.start(&child);
    world.end(&finished, completed());
    let store = world.store.borrow();
    let copy = self::child(store.state(), child.id())
        .unwrap()
        .session()
        .expect("loaded");
    assert_eq!(
        copy.live().context_breakdown(),
        finished.live().context_breakdown()
    );
}

#[test]
fn a_childs_end_keeps_the_settled_child_listed_with_its_outcome() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);

    world.end(&child, completed());

    assert_eq!(world.listed(), [child.id()]);
    let store = world.store.borrow();
    let view = self::child(store.state(), child.id()).expect("still listed");
    assert!(matches!(view.outcome(), Some(RunOutcome::Completed { .. })));
    drop(store);
    world.root_update(Update::Committed {
        lines: vec![line(1, todos(&["later"]))],
    });
    assert_eq!(world.listed(), [child.id()]);
}

#[test]
fn a_child_that_failed_ends_with_its_failure() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);

    world.end(
        &child,
        RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: "partial".into(),
        },
    );

    let store = world.store.borrow();
    let view = self::child(store.state(), child.id()).unwrap();
    assert!(matches!(view.outcome(), Some(RunOutcome::Failed { .. })));
}

#[test]
fn a_child_update_that_changes_nothing_publishes_nothing() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);
    world.receive(
        child.id(),
        Update::Live {
            after_seq: 1,
            change: LiveChange::Mode("plan".into()),
        },
    );
    let (root, slice) = (
        world.root_copy(),
        children_slice(world.store.borrow().state()),
    );

    // The line already folded, the same mode again, and a feed that closes.
    world.receive(
        child.id(),
        Update::Committed {
            lines: vec![created(&child)],
        },
    );
    world.receive(
        child.id(),
        Update::Live {
            after_seq: 1,
            change: LiveChange::Mode("plan".into()),
        },
    );
    world.receive(child.id(), Update::Closed);

    assert!(root.same(&world.root_copy()));
    assert!(std::sync::Arc::ptr_eq(
        &slice,
        &children_slice(world.store.borrow().state())
    ));
}

#[test]
fn a_child_update_leaves_the_roots_own_state_as_it_was() {
    let world = World::new();
    world.root_update(Update::Committed {
        lines: vec![line(1, todos(&["root work"]))],
    });
    let before = world.root_copy();
    let child = world.child("general");

    world.start(&child);

    let after = world.root_copy();
    assert!(!before.same(&after), "the child is listed");
    assert!(miso_core::identity::same_vec(before.todos(), after.todos()));
    assert_eq!(todo_texts(&after), ["root work"]);
    assert!(miso_core::identity::same_vec(before.turns(), after.turns()));
}

#[test]
fn a_subagent_the_attach_listed_without_its_session_is_asked_for_and_its_reply_folded() {
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    // The attach lists the Subagent and carries no Session for it: the store must ask.
    let world = World::over(root.clone(), Vec::new());
    world.receive(
        root.id(),
        Update::Live {
            after_seq: 0,
            change: LiveChange::ChildStarted {
                session_id: child.id(),
                delegation: child.delegation().expect("a child").clone(),
            },
        },
    );
    let listed_attach = Snapshot {
        seq: 0,
        session: root.clone(),
        live: Vec::new(),
        context_breakdown: None,
        subagents: vec![ListedSubagent::of(&child).expect("a Subagent")],
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    };
    world.root_update(Update::Lagged);
    let attach = world
        .wire
        .sent()
        .into_iter()
        .rfind(|message| matches!(message.call, ClientCall::Attach(_)))
        .expect("an attach")
        .id;
    // This fake Daemon holds the Subagent's Session before the ask is answered.
    world.wire.holding_subagent(snapshot_of(&child, Vec::new()));
    world.wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(listed_attach)),
    ));
    world.frame();
    world.frame();

    let asked = world.wire.sent();
    assert!(
        asked.iter().any(|message| matches!(
            &message.call,
            ClientCall::Subagent(params) if params.subagent_id == child.id()
        )),
        "the store asks for the Subagent it was listed: {asked:?}"
    );
    let store = world.store.borrow();
    let folded = self::child(store.state(), child.id()).expect("the loaded Subagent is listed");
    assert_eq!(folded.id(), child.id());
    assert_eq!(
        folded
            .session()
            .and_then(Session::delegation)
            .map(|d| d.label.clone()),
        Some("general label".into())
    );
}

/// A store attached to a root that lists `listed` as running, with no Session for it: it has
/// asked for it, and the fake Daemon answers with `answer`. `first` arrives ahead of that answer.
fn asking(root: &Session, listed: &Session, answer: &Session, first: Vec<Inbound>) -> World {
    let wire = FakeConnection::default();
    wire.holding_subagent(snapshot_of(answer, Vec::new()));
    for inbound in first {
        wire.arrive(inbound);
    }
    let attach = Snapshot {
        subagents: vec![ListedSubagent::of(listed).expect("a Subagent")],
        ..snapshot(root.clone())
    };
    let store = AgentStore::remote(Box::new(wire.clone()), open(), attach);
    let world = World {
        store: Shared::new(store),
        wire,
        root: root.clone(),
    };
    world.frame();
    world
}

/// The outcome of the copy the store holds of `id`.
fn held_outcome(world: &World, id: Uuid) -> Option<RunOutcome> {
    let store = world.store.borrow();
    let held = self::child(store.state(), id).expect("the Subagent is listed");
    held.session()
        .expect("loaded")
        .delegation()
        .expect("a child")
        .outcome()
        .cloned()
}

#[test]
fn an_end_that_arrives_before_the_subagents_reply_settles_its_unsettled_copy() {
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    let ended = updated(
        root.id(),
        Update::Live {
            after_seq: 0,
            change: LiveChange::ChildEnded {
                session_id: child.id(),
                context_breakdown: None,
                outcome: completed(),
            },
        },
    );

    let world = asking(&root, &child, &child, vec![ended]);

    assert_eq!(held_outcome(&world, child.id()), Some(completed()));
}

#[test]
fn an_end_older_than_the_copys_assignment_leaves_it_running() {
    let root = Session::default();
    let first = child_with_outcome(&root, "general", None);
    let mut draft = SessionDraft::new(child_with_outcome(&root, "general", Some(completed())));
    draft
        .apply_decider(|session| session.open_assignment())
        .expect("the next Assignment opens");
    let mut next = draft.into_parts().0;
    next.set_id_for_test(first.id());
    // The list names Assignment 0, and the reply is already on Assignment 1.
    let world = asking(&root, &first, &next, Vec::new());

    world.end(&first, completed());

    assert_eq!(held_outcome(&world, first.id()), None);
}

#[test]
fn a_feed_the_root_never_announced_is_not_listed() {
    let world = World::new();
    let stranger = world.child("general");

    world.receive(
        stranger.id(),
        Update::Committed {
            lines: vec![created(&stranger)],
        },
    );

    assert!(world.listed().is_empty());
    assert!(world.wire.sent().is_empty());
}

#[test]
fn child_lines_that_do_not_fold_attach_the_root_again() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);

    world.receive(
        child.id(),
        Update::Committed {
            lines: vec![line(
                2,
                SessionEvent::TurnRemoved {
                    turn_id: Uuid::new_v4(),
                },
            )],
        },
    );

    let calls = world.wire.sent();
    assert!(matches!(
        calls.as_slice(),
        [ClientMessage {
            call: ClientCall::Attach(AttachParams { session_id, .. }),
            ..
        }] if *session_id == world.root.id()
    ));
}

fn snapshot_of(child: &Session, live: Vec<LiveChange>) -> ChildSnapshot {
    ChildSnapshot {
        session_id: child.id(),
        seq: 1,
        session: over_the_wire(child),
        live,
        provider_pause: None,
        context_breakdown: None,
    }
}

#[test]
fn a_reconnect_snapshot_restores_main_and_settled_child_context_then_clears_old_details() {
    use miso_core::types::{ContextBreakdown, ContextFill, ContextItem, ContextKind};

    let world = World::new();
    let child = child_with_outcome(&world.root, "general", Some(completed()));
    let report = |used| {
        LiveChange::ContextBreakdown(Some(Arc::new(ContextBreakdown {
            model: "openai/gpt-test".parse().unwrap(),
            fill: ContextFill { used, window: None },
            items: vec![ContextItem {
                kind: ContextKind::Other,
                tokens: used,
            }],
        })))
    };
    // A finished Subagent is asked for again only while it is viewed.
    world.store.borrow_mut().view_subagent(Some(child.id()));
    let main = world.root.apply_live(&report(31));
    let finished = child.apply_live(&report(19));
    for (root, copy) in [(&main, &finished), (&world.root, &child)] {
        world.root_update(Update::Lagged);
        let attach = world.wire.sent().last().unwrap().id;
        let listed = ChildSnapshot::of(child.id(), 3, over_the_wire(&child), copy.live());
        let snapshot = Snapshot::of(
            5,
            root.clone(),
            vec![ListedSubagent::of(copy).expect("a Subagent")],
        );
        let wire = serde_json::to_value(snapshot).unwrap();
        world.wire.holding_subagent(listed_json(&listed));
        world.wire.arrive(answer(
            attach,
            ServerResult::Snapshot(serde_json::from_value(wire).unwrap()),
        ));
        world.frame();
        world.frame();
        assert_eq!(
            world.root_copy().live().context_breakdown(),
            root.live().context_breakdown()
        );
        let store = world.store.borrow();
        let restored = self::child(store.state(), child.id())
            .unwrap()
            .session()
            .expect("loaded");
        assert_eq!(
            restored.live().context_breakdown(),
            copy.live().context_breakdown()
        );
    }
}

/// `snapshot` as it crosses the wire.
fn listed_json(snapshot: &ChildSnapshot) -> ChildSnapshot {
    serde_json::from_value(serde_json::to_value(snapshot).unwrap()).unwrap()
}

#[test]
fn a_snapshot_with_children_replaces_the_copies() {
    let root = Session::default();
    let old = child_with_outcome(&root, "old-agent", None);
    let world = World::over(root.clone(), vec![snapshot_of(&old, Vec::new())]);
    assert_eq!(world.listed(), [old.id()]);

    let (kept, added) = (
        child_with_outcome(&root, "kept-agent", None),
        child_with_outcome(&root, "added-agent", None),
    );
    world.receive(root.id(), Update::Lagged);
    let attach = world.wire.sent()[0].id;
    let (kept_copy, added_copy) = (
        snapshot_of(
            &kept,
            vec![LiveChange::Error(Some(AgentError::Other("broken".into())))],
        ),
        snapshot_of(&added, Vec::new()),
    );
    world.wire.holding_subagent(kept_copy.clone());
    world.wire.holding_subagent(added_copy.clone());
    world.wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(Snapshot {
            seq: 5,
            session: root.clone(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: vec![
                ListedSubagent::of(&kept).expect("a Subagent"),
                ListedSubagent::of(&added).expect("a Subagent"),
            ],
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        })),
    ));
    world.frame();
    world.frame();

    assert_eq!(world.held(), [kept.id(), added.id()]);
    {
        let store = world.store.borrow();
        let copy = self::child(store.state(), kept.id())
            .unwrap()
            .session()
            .expect("loaded");
        assert_eq!(
            copy.live().error().map(|error| error.to_string()),
            Some("broken".into())
        );
    }
    // The copies follow their feeds on from the Snapshot's line.
    world.receive(
        added.id(),
        Update::Committed {
            lines: vec![created(&added), line(2, todos(&["more"]))],
        },
    );
    {
        let store = world.store.borrow();
        let view = self::child(store.state(), added.id()).expect("listed");
        assert_eq!(todo_texts(view.session().expect("loaded")), ["more"]);
    }
    // What the replaced copy sent is no longer followed.
    world.receive(
        old.id(),
        Update::Committed {
            lines: vec![line(2, todos(&["stale"]))],
        },
    );
    assert_eq!(world.held(), [kept.id(), added.id()]);
}

#[test]
fn a_store_that_attaches_during_a_wait_sees_it_until_a_snapshot_has_none() {
    let pause = ProviderPause {
        reason: PauseReason::RateLimited,
        retry_at: chrono::Utc::now(),
    };
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    let waiting = ChildSnapshot {
        provider_pause: Some(pause),
        ..snapshot_of(&child, Vec::new())
    };
    let world = World::over(Session::default(), Vec::new());
    let waits = || {
        let store = world.store.borrow();
        let child = self::child(store.state(), child.id()).expect("listed");
        (
            store.root().expect("pinned").live().provider_pause(),
            child.session().expect("loaded").live().provider_pause(),
        )
    };
    let attach_to = |loaded: ChildSnapshot, provider_pause| {
        world.receive(world.root.id(), Update::Lagged);
        let attach = world.wire.sent().last().expect("an attach").id;
        world.wire.holding_subagent(loaded.clone());
        let result = ServerResult::Snapshot(Box::new(Snapshot {
            provider_pause,
            subagents: vec![ListedSubagent::of(&child).expect("a Subagent")],
            ..snapshot(world.root.clone())
        }));
        world.wire.arrive(answer(attach, result));
        world.frame();
        world.frame();
    };

    attach_to(waiting, Some(pause));
    assert_eq!(waits(), (Some(pause), Some(pause)));

    attach_to(snapshot_of(&child, Vec::new()), None);
    assert_eq!(waits(), (None, None));
}

mod restarted;

use super::super::Unwritten;

/// A Daemon that has sent something more every time it is read, for its first 100 reads.
struct NeverQuiet(Arc<std::sync::atomic::AtomicUsize>);

impl DaemonConnection for NeverQuiet {
    fn send(&self, _: &ClientMessage) -> Result<(), Unwritten> {
        Ok(())
    }

    fn drain(&self) -> Vec<Inbound> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 100 {
            return Vec::new();
        }
        vec![updated(Uuid::new_v4(), Update::Closed)]
    }

    fn reconnect(&self, _: &OpenParams) -> io::Result<(Snapshot, Option<semver::Version>)> {
        Err(io::ErrorKind::NotConnected.into())
    }

    fn wake(&self, open: &OpenParams) -> io::Result<(Snapshot, Option<semver::Version>)> {
        self.reconnect(open)
    }
}

#[test]
fn a_frames_drain_ends_while_the_daemon_keeps_sending() {
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attached = snapshot(Session::default());
    let mut store = AgentStore::remote(Box::new(NeverQuiet(reads.clone())), open(), attached);

    store.drain_inbound();

    assert!(reads.load(std::sync::atomic::Ordering::SeqCst) <= 2);
}
