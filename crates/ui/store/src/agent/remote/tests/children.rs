//! The children of a remote store: each child's feed folds into its own copy, listed for the
//! children slice's selectors (the Agent Rows, the inspector and the `/agents` picker read
//! them; `run/tests/remote_transport.rs` draws them).

use super::*;
use crate::Shared;
use crate::agent::{child, children_in_launch_order, children_slice};
use crate::test_support::child_with_outcome;
use miso_client::ListedSubagent;
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::session_log::Seq;
use miso_core::types::RunOutcome;

/// A Subagent as the fake Daemon holds it: its last line and its Session.
type HeldChild = (Seq, Session);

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

    fn over(root: Session, children: Vec<HeldChild>) -> Self {
        let wire = FakeConnection::default();
        let listed = children
            .iter()
            .map(|(_, child)| ListedSubagent::of(child).expect("a Subagent"))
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
        for (seq, child) in children {
            wire.holding_subagent(seq, child);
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
        crate::test_support::drain_load(&mut store);
        store.pin_root();
        store.observe_children();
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

    fn root_copy(&self) -> Excerpt {
        self.store.borrow().root().expect("pinned").clone()
    }

    /// The children the store holds a copy of, in order: what a Snapshot replaces.
    fn held(&self) -> Vec<Uuid> {
        let store = self.store.borrow();
        store.copies().iter().map(Excerpt::id).collect()
    }

    /// The copy the store holds of child `id`.
    fn copy(&self, id: Uuid) -> Excerpt {
        self.store.borrow().copies().get(id).expect("held").clone()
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
fn streamed_text(session: &Excerpt) -> String {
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
fn an_update_to_one_subagent_does_not_change_the_root() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);
    let root = world.root_copy();
    let slice = children_slice(world.store.borrow().state());

    for update in streamed("combing the repository") {
        world.receive(child.id(), update);
    }

    assert!(world.root_copy().same(&root));
    assert!(!Arc::ptr_eq(
        &slice,
        &children_slice(world.store.borrow().state())
    ));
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
    assert_eq!(world.held(), [child.id()]);
    assert!(before.same(&after));
    assert_eq!(todo_texts(&after), ["root work"]);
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
    world.wire.holding_subagent(1, over_the_wire(&child));
    world.wire.arrive(answer(
        attach,
        ServerResult::Snapshot(Box::new(listed_attach)),
    ));
    world.frame();
    world.frame();

    let asked = asked_subagents(&world.wire);
    assert!(
        asked.contains(&child.id()),
        "the store asks for the Subagent it was listed: {asked:?}"
    );
    let store = world.store.borrow();
    let folded = self::child(store.state(), child.id()).expect("the loaded Subagent is listed");
    assert_eq!(folded.id(), child.id());
    assert_eq!(
        folded
            .session()
            .and_then(Excerpt::delegation)
            .map(|d| d.label.clone()),
        Some("general label".into())
    );
}

/// A store attached to a root that lists `listed` as running, with no Session for it: it has
/// asked for it, and the fake Daemon answers with `answer`. `first` arrives ahead of that answer.
fn asking(root: &Session, listed: &Session, answer: &Session, first: Vec<Inbound>) -> World {
    let wire = FakeConnection::default();
    wire.holding_subagent(1, over_the_wire(answer));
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
            lines: unfoldable(2),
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

fn snapshot_of(child: &Session, live: Vec<LiveChange>) -> HeldChild {
    let child = live.iter().fold(over_the_wire(child), |child, change| {
        child.apply_live(change)
    });
    (1, child)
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
        let held = copy.live().context_breakdown().map_or_else(
            || over_the_wire(&child),
            |details| {
                over_the_wire(&child)
                    .apply_live(&LiveChange::ContextBreakdown(Some(details.clone())))
            },
        );
        let snapshot = Snapshot::of(
            5,
            root.clone(),
            vec![ListedSubagent::of(copy).expect("a Subagent")],
        );
        let wire = serde_json::to_value(snapshot).unwrap();
        world.wire.holding_subagent(3, held);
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
    world
        .wire
        .holding_subagent(kept_copy.0, kept_copy.1.clone());
    world
        .wire
        .holding_subagent(added_copy.0, added_copy.1.clone());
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
    let waiting = snapshot_of(&child, vec![LiveChange::ProviderPause(Some(pause))]);
    let world = World::over(Session::default(), Vec::new());
    let waits = || {
        let store = world.store.borrow();
        let child = self::child(store.state(), child.id()).expect("listed");
        (
            store.root().expect("pinned").live().provider_pause(),
            child.session().expect("loaded").live().provider_pause(),
        )
    };
    let attach_to = |loaded: HeldChild, provider_pause| {
        world.receive(world.root.id(), Update::Lagged);
        let attach = world.wire.sent().last().expect("an attach").id;
        world.wire.holding_subagent(loaded.0, loaded.1.clone());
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

/// A store that held a running Subagent, lagged, and has taken the first reply of several for the
/// Subagent's Session, which gained turns in the gap.
struct Reloading {
    world: World,
    old: Session,
    new: Session,
}

impl Reloading {
    fn new() -> Self {
        let root = Session::default();
        let old = child_with_outcome(&root, "general", None);
        let world = World::over(root.clone(), vec![(1, old.clone())]);
        // Each turn is near the size of a reply, so each comes in a reply of its own. They are of
        // one run, so all of it is the live end.
        let turns: Vec<_> = (0..3)
            .map(|_| {
                use miso_core::types::{AssistantTurn, Item, ToolItem, ToolItemStatus, TurnStatus};
                let input = format!("{{\"c\":\"{}\"}}", "x".repeat(700 * 1024));
                let item = ToolItem::fixture(
                    "shell",
                    &input,
                    ToolItemStatus::Completed,
                    Some(miso_core::tool::ToolResult::from_execution(
                        Ok("done".into()),
                        true,
                    )),
                );
                miso_core::types::Turn::Assistant(AssistantTurn::for_test(
                    TurnStatus::Finalized,
                    Utc::now(),
                    vec![Item::Tool(item)],
                ))
            })
            .collect();
        let mut new = Session::delegated_from(
            Session::with_turns_for_test(turns),
            old.delegation().expect("a child").clone(),
        );
        new.set_id_for_test(old.id());
        miso_core::types::apply_start_assistant_turn(&mut new).unwrap();

        world.wire.withholding_subagents();
        world.root_update(Update::Lagged);
        let attach = world.wire.sent().last().expect("an attach").id;
        world.wire.arrive(answer(
            attach,
            ServerResult::Snapshot(Box::new(Snapshot {
                subagents: vec![ListedSubagent::of(&old).expect("a Subagent")],
                ..snapshot(root)
            })),
        ));
        world.frame();
        let reloading = Self { world, old, new };
        assert!(reloading.reply(), "more replies are to come");
        reloading
    }

    /// Answers the latest `turns` call for the Subagent, and says whether the store asked for
    /// more.
    fn reply(&self) -> bool {
        let asked = || {
            let sent = self.world.wire.sent();
            sent.into_iter()
                .rev()
                .find_map(|message| match message.call {
                    ClientCall::Turns(params) if params.session_id == self.new.id() => {
                        Some((message.id, params))
                    }
                    _ => None,
                })
                .expect("the Subagent is asked for")
        };
        let (id, params) = asked();
        self.world
            .wire
            .arrive(Inbound::Message(miso_client::turns_reply(
                id, &params, 2, &self.new,
            )));
        self.world.frame();
        asked().0 != id
    }

    fn attaches(&self) -> usize {
        let sent = self.world.wire.sent();
        sent.iter()
            .filter(|message| matches!(message.call, ClientCall::Attach(_)))
            .count()
    }

    fn turn_ids(session: &Excerpt) -> Vec<TurnId> {
        session.turns().iter().map(|turn| turn.id()).collect()
    }
}

#[test]
fn an_update_streamed_while_a_subagent_reloads_does_not_attach_again() {
    let reloading = Reloading::new();
    let id = reloading.new.id();

    reloading.world.receive(
        id,
        Update::Delta {
            after_seq: 2,
            delta: LiveDelta::TextChunk {
                item_id: Uuid::new_v4(),
                text: "still going".into(),
            },
        },
    );
    assert!(
        reloading.world.copy(id).turns() == reloading.old.turns(),
        "the old copy stays until the load completes"
    );
    let mut replies = 1;
    while reloading.reply() {
        replies += 1;
    }

    assert!(replies >= 2, "three or more replies in all");
    assert_eq!(reloading.attaches(), 1);
    let copy = reloading.world.copy(id);
    assert_eq!(
        Reloading::turn_ids(&copy),
        Reloading::turn_ids(&(&reloading.new).into())
    );
    assert_eq!(streamed_text(&copy), "still going");
}

#[test]
fn an_end_that_arrives_while_a_subagent_reloads_settles_it() {
    let reloading = Reloading::new();
    let id = reloading.new.id();

    reloading.world.end(&reloading.old, completed());
    assert_eq!(held_outcome(&reloading.world, id), Some(completed()));
    while reloading.reply() {}

    assert_eq!(reloading.attaches(), 1);
    assert_eq!(held_outcome(&reloading.world, id), Some(completed()));
    assert_eq!(
        Reloading::turn_ids(&reloading.world.copy(id)),
        Reloading::turn_ids(&(&reloading.new).into())
    );
}
