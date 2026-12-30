//! The children of a remote store: each child's feed folds into its own copy, listed for the
//! children slice's selectors (the Agent Rows, the inspector and the `/agents` picker read
//! them; `run/tests/remote_transport.rs` draws them).

use super::*;
use crate::Shared;
use crate::agent::{child, children_in_launch_order, children_slice};
use crate::test_support::child_with_outcome;
use miso_client::ChildSnapshot;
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
        let store = AgentStore::remote(
            Box::new(wire.clone()),
            open(),
            Snapshot {
                seq: 0,
                session: root.clone(),
                live: Vec::new(),
                context_breakdown: None,
                children,
                mcp: None,
                project_servers: None,
                sandbox: None,
                provider_pause: None,
            },
        );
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
            .map(|view| view.session().id())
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
    let copy = self::child(store.state(), child.id()).unwrap().session();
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
fn a_queued_end_cannot_settle_the_newer_assignment_in_a_child_snapshot() {
    use miso_core::types::{ContextBreakdown, ContextFill};
    let root = Session::default();
    let first = child_with_outcome(&root, "general", None);
    let mut lines = restarted::two_assignment_lines(&first);
    let running = lines
        .iter()
        .fold(Session::default(), |s, line| s.fold(&line.event).unwrap());
    let world = World::over(
        root,
        vec![ChildSnapshot {
            seq: 5,
            ..snapshot_of(&running, vec![])
        }],
    );
    let report = |model: &str| {
        LiveChange::ContextBreakdown(Some(Arc::new(ContextBreakdown {
            model: model.parse().unwrap(),
            fill: ContextFill {
                used: 1,
                window: None,
            },
            items: Vec::new(),
        })))
    };
    world.end(&first.apply_live(&report("openai/first")), completed());
    restarted::restarted_child_is_running_with_every_line_folded_once(&world, &first);
    assert!(
        world
            .root_copy()
            .live()
            .child(first.id())
            .unwrap()
            .live()
            .context_breakdown()
            .is_none()
    );
    world.root_update(Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: first.id(),
            delegation: running.delegation().unwrap().clone(),
        },
    });
    lines.push(line(
        6,
        SessionEvent::SessionSet(SessionField::DelegationOutcome(completed())),
    ));
    world.receive(first.id(), Update::Committed { lines });
    let final_copy = running.apply_live(&report("openai/last"));
    world.end(&final_copy, completed());
    let root = world.root_copy();
    let listed = root.live().child(first.id()).unwrap();
    assert_eq!(
        listed.live().context_breakdown(),
        final_copy.live().context_breakdown()
    );
    assert_eq!(listed.delegation().unwrap().outcome(), Some(&completed()));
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
    let copy = self::child(store.state(), child.id()).unwrap().session();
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
    let main = world.root.apply_live(&report(31));
    let finished = child.apply_live(&report(19));
    for (root, copy) in [(&main, &finished), (&world.root, &child)] {
        world.root_update(Update::Lagged);
        let attach = world.wire.sent().last().unwrap().id;
        let listed = ChildSnapshot::of(child.id(), 3, over_the_wire(&child), copy.live());
        let snapshot = Snapshot::of(5, root.clone(), vec![listed]);
        let wire = serde_json::to_value(snapshot).unwrap();
        world.wire.arrive(answer(
            attach,
            ServerResult::Snapshot(serde_json::from_value(wire).unwrap()),
        ));
        world.frame();
        assert_eq!(
            world.root_copy().live().context_breakdown(),
            root.live().context_breakdown()
        );
        let store = world.store.borrow();
        let restored = self::child(store.state(), child.id()).unwrap().session();
        assert_eq!(
            restored.live().context_breakdown(),
            copy.live().context_breakdown()
        );
    }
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
    world.wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(Snapshot {
            seq: 5,
            session: root.clone(),
            live: Vec::new(),
            context_breakdown: None,
            children: vec![
                snapshot_of(
                    &kept,
                    vec![LiveChange::Error(Some(AgentError::Other("broken".into())))],
                ),
                snapshot_of(&added, Vec::new()),
            ],
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        })),
    ));
    world.frame();

    assert_eq!(world.held(), [kept.id(), added.id()]);
    {
        let store = world.store.borrow();
        let copy = self::child(store.state(), kept.id()).unwrap().session();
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
        assert_eq!(todo_texts(view.session()), ["more"]);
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
            child.session().live().provider_pause(),
        )
    };
    let attach_to = |children, provider_pause| {
        world.receive(world.root.id(), Update::Lagged);
        let attach = world.wire.sent().last().expect("an attach").id;
        let result = ServerResult::Snapshot(Box::new(Snapshot {
            provider_pause,
            children,
            ..snapshot(world.root.clone())
        }));
        world.wire.arrive(answer(attach, result));
        world.frame();
    };

    attach_to(vec![waiting], Some(pause));
    assert_eq!(waits(), (Some(pause), Some(pause)));

    attach_to(vec![snapshot_of(&child, Vec::new())], None);
    assert_eq!(waits(), (None, None));
}

mod restarted;
