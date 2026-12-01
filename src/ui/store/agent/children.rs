//! The Agent Store's children slice: the child (delegated) sessions the root lists, with the
//! history the Session no longer states: the order they launched in and the results the root
//! delivered. A gated step updates it when the children or the root's turns moved; the new-Session
//! step clears it.

use super::{AgentState, AgentStore};
use crate::agent::types::{RunOutcome, Session, Turn};
use crate::identity::Same;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// One child (delegated) session, as the UI has seen it.
#[derive(Debug, Clone)]
pub(crate) struct ChildView {
    /// The child's latest Session as the root lists it. Its live state carries the tool progress
    /// and the error shown for the child.
    session: Session,
    /// Assigned once, the first time this child is seen, so agents display in launch order
    /// rather than by their (effectively random) UUID.
    launch_seq: u64,
    /// The outcome the root recorded in its `DelegatedResult` attribution for this child. It
    /// takes precedence over the outcome in the child's own Session, so a later root compaction
    /// that removes the turn does not lose it.
    delivered_outcome: Option<RunOutcome>,
}

impl ChildView {
    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// The outcome to display: the root's delivered attribution if recorded, otherwise whatever
    /// the child's own latest Session shows.
    pub(crate) fn outcome(&self) -> Option<&RunOutcome> {
        self.delivered_outcome
            .as_ref()
            .or_else(|| self.session.delegation().and_then(|d| d.outcome()))
    }
}

/// Every child known to the UI, keyed by session id. It is shared and changed copy-on-write, so
/// an unchanged slice keeps its `Arc` and a reader detects a change by pointer.
#[derive(Debug, Clone, Default)]
pub(super) struct Children {
    data: Arc<ChildrenSlice>,
}

/// What the children slice holds; `children_slice` hands it out for change detection.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChildrenSlice {
    views: HashMap<Uuid, ChildView>,
    /// Keeps counting up for the life of the Session, so every child that ever launched gets a
    /// distinct sequence number.
    next_launch_seq: u64,
    /// Children whose result the root has delivered, or that were first seen already settled. A
    /// delivered child drops out of the agent blocks but stays known (picker, inspector).
    delivered: imbl::HashSet<Uuid>,
}

impl std::ops::Deref for Children {
    type Target = ChildrenSlice;

    fn deref(&self) -> &ChildrenSlice {
        &self.data
    }
}

impl Children {
    /// Reads the children nested in the root Session. A known child whose Session is unchanged
    /// keeps its place.
    fn sync(&mut self, listed: &imbl::Vector<(Uuid, Session)>) {
        for (owner, session) in listed {
            // Only a delegated session is a child's: one without delegation metadata, or listed
            // under another id, is dropped here rather than trusted by every reader.
            if session.delegation().is_none() || session.id() != *owner {
                continue;
            }
            let existing = self.data.views.get(owner);
            if existing.is_some_and(|view| view.session.same(session)) {
                continue;
            }
            let known_is_new = existing.is_none();
            let known = existing.map(|view| (view.launch_seq, view.delivered_outcome.clone()));
            let data = Arc::make_mut(&mut self.data);
            let (launch_seq, delivered_outcome) = known.unwrap_or_else(|| {
                let sequence = data.next_launch_seq;
                data.next_launch_seq += 1;
                (sequence, None)
            });
            // A brand-new child whose very first Session already carries an outcome (no prior
            // running observation) was never shown in the live viewport: it counts as delivered.
            if known_is_new && session.delegation().is_some_and(|d| d.is_settled()) {
                data.delivered.insert(*owner);
            }
            data.views.insert(
                *owner,
                ChildView {
                    session: session.clone(),
                    launch_seq,
                    delivered_outcome,
                },
            );
        }
    }

    /// Marks delivered each child the root's `DelegatedResult` turns name (possibly straight from
    /// running, when the root's turn is seen before the child's settling version) and keeps the
    /// child's outcome even if a later compaction removes the turn.
    fn record_delivered_results(&mut self, root: &Session) {
        for turn in root.turns() {
            if let Turn::DelegatedResult(delegated) = &**turn {
                let result = delegated.attribution();
                let id = result.child_session_id;
                let Some(view) = self.data.views.get(&id) else {
                    continue;
                };
                let newly_delivered = !self.data.delivered.contains(&id);
                let outcome_moved = view.delivered_outcome.as_ref() != Some(&result.outcome);
                if !newly_delivered && !outcome_moved {
                    continue;
                }
                // Copy-on-write only when something moved, so an unchanged pass keeps the `Arc`.
                let data = Arc::make_mut(&mut self.data);
                data.delivered.insert(id);
                if outcome_moved && let Some(view) = data.views.get_mut(&id) {
                    view.delivered_outcome = Some(result.outcome.clone());
                }
            }
        }
    }
}

/// Selector: the Agent has launched at least one child this Session.
pub(crate) fn has_children(state: &AgentState) -> bool {
    !state.children.views.is_empty()
}

/// Selector: the children slice. Compare two with `Arc::ptr_eq`: the same `Arc` means the same
/// children.
pub(crate) fn children_slice(state: &AgentState) -> Arc<ChildrenSlice> {
    Arc::clone(&state.children.data)
}

/// Selector: the child `id`, if the UI knows it.
pub(crate) fn child(state: &AgentState, id: Uuid) -> Option<&ChildView> {
    state.children.views.get(&id)
}

/// Selector: the children ordered by launch, with the session id breaking ties.
pub(crate) fn children_in_launch_order(state: &AgentState) -> Vec<&ChildView> {
    let mut views: Vec<&ChildView> = state.children.views.values().collect();
    views.sort_by_key(|view| (view.launch_seq, view.session.id()));
    views
}

/// Selector: the children whose result already landed in the root's turns, or that were first
/// seen already settled.
pub(crate) fn delivered(state: &AgentState) -> imbl::HashSet<Uuid> {
    state.children.delivered.clone()
}

/// Selector: the label of child `id`'s delegation, which names the Waiting Session on the prompt
/// chip.
pub(crate) fn session_label(state: &AgentState, id: Uuid) -> Option<&str> {
    child(state, id)
        .and_then(|view| view.session.delegation())
        .map(|metadata| metadata.label.as_str())
}

impl AgentStore {
    /// Reads the children the pinned root lists.
    pub(crate) fn observe_children(&mut self) {
        let AgentState { root, children, .. } = &mut self.state;
        if let Some(root) = root {
            children.sync(root.live().children());
        }
    }

    /// Reconciles the children against the `DelegatedResult` turns of the pinned root.
    pub(crate) fn record_delivered_results(&mut self) {
        let AgentState { root, children, .. } = &mut self.state;
        if let Some(root) = root {
            children.record_delivered_results(root);
        }
    }

    /// Forgets every child, as a new Session starts; launch order starts again from zero.
    pub(crate) fn clear_children(&mut self) {
        if has_children(&self.state) {
            self.state.children = Children::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use crate::ui::store::test_support::{
        LiveFixture, child_with_outcome, deliver, publish_child, running_tool_turn, with_outcome,
    };
    use crate::ui::views::tool_progress_output;

    fn store() -> (AgentStore, LiveFixture) {
        let fixture = LiveFixture::new();
        let (tx, _rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        (store, fixture)
    }

    fn completed() -> Option<RunOutcome> {
        Some(RunOutcome::Completed {
            response: "done".into(),
        })
    }

    fn launched(store: &AgentStore) -> Vec<Uuid> {
        children_in_launch_order(store.state())
            .iter()
            .map(|view| view.session().id())
            .collect()
    }

    #[test]
    fn a_first_snapshot_is_a_change_and_an_unchanged_listing_is_not() {
        let (mut store, mut fixture) = store();
        let child = child_with_outcome(fixture.live.session(), "general", None);

        assert!(publish_child(&mut fixture, &mut store, child));
        assert!(has_children(store.state()));
        let before = children_slice(store.state());
        store.observe_children();
        assert!(
            Arc::ptr_eq(&before, &children_slice(store.state())),
            "an unchanged Session runs no update"
        );
    }

    #[test]
    fn an_unchanged_sync_keeps_the_same_arc_and_a_change_replaces_it() {
        let (mut store, mut fixture) = store();
        let child = child_with_outcome(fixture.live.session(), "general", None);
        publish_child(&mut fixture, &mut store, child.clone());
        let before = children_slice(store.state());

        store.observe_children();
        store.record_delivered_results();
        assert!(Arc::ptr_eq(&before, &children_slice(store.state())));

        let second = child_with_outcome(fixture.live.session(), "second", None);
        assert!(publish_child(&mut fixture, &mut store, second));
        assert!(!Arc::ptr_eq(&before, &children_slice(store.state())));
    }

    #[test]
    fn a_session_without_delegation_or_listed_under_another_id_is_ignored() {
        let (mut store, mut fixture) = store();
        let not_a_child = crate::agent::types::Session::new();
        assert!(!publish_child(&mut fixture, &mut store, not_a_child));
        assert!(!has_children(store.state()));

        let mut children = Children::default();
        let child = child_with_outcome(fixture.live.session(), "general", None);
        let listed: imbl::Vector<_> = [(Uuid::new_v4(), child)].into_iter().collect();
        children.sync(&listed);
        children.sync(&imbl::Vector::new());
        assert!(children.views.is_empty());
    }

    #[test]
    fn launch_order_is_stable_across_publishes() {
        let (mut store, mut fixture) = store();
        let first = child_with_outcome(fixture.live.session(), "first-agent", None);
        let second = child_with_outcome(fixture.live.session(), "second-agent", None);
        // Published out of id order: the order is the order the children were first seen in.
        publish_child(&mut fixture, &mut store, second.clone());
        publish_child(&mut fixture, &mut store, first.clone());
        assert_eq!(launched(&store), vec![second.id(), first.id()]);

        // Re-publishing, and a newer version of the first child seen, reassign nothing.
        publish_child(&mut fixture, &mut store, second.clone());
        let mut newer = first.clone();
        newer.live_mut().set_error(AgentError::Other("boom".into()));
        assert!(publish_child(&mut fixture, &mut store, newer));
        assert_eq!(launched(&store), vec![second.id(), first.id()]);
    }

    #[test]
    fn a_stale_snapshot_after_settlement_is_ignored() {
        let (mut store, mut fixture) = store();
        let settled = child_with_outcome(fixture.live.session(), "general", completed());
        let stale = with_outcome(&settled, None);
        publish_child(&mut fixture, &mut store, settled);

        assert!(!publish_child(&mut fixture, &mut store, stale));
    }

    #[test]
    fn an_error_in_a_childs_session_updates_it_without_settling() {
        let (mut store, mut fixture) = store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let id = child.id();
        publish_child(&mut fixture, &mut store, child.clone());

        child.live_mut().set_error(AgentError::Other("boom".into()));
        assert!(publish_child(&mut fixture, &mut store, child));

        let view = self::child(store.state(), id).unwrap();
        assert!(view.outcome().is_none(), "an error does not settle a child");
        assert!(view.session().live().error().is_some());
    }

    #[test]
    fn the_next_version_of_a_child_without_the_error_clears_it() {
        let (mut store, mut fixture) = store();
        let child = child_with_outcome(fixture.live.session(), "general", None);
        let id = child.id();
        let mut failed = child.clone();
        failed
            .live_mut()
            .set_error(AgentError::Other("boom".into()));
        publish_child(&mut fixture, &mut store, failed);
        assert!(
            self::child(store.state(), id)
                .unwrap()
                .session()
                .live()
                .error()
                .is_some()
        );

        assert!(publish_child(&mut fixture, &mut store, child));

        assert!(
            self::child(store.state(), id)
                .unwrap()
                .session()
                .live()
                .error()
                .is_none()
        );
    }

    fn progress(text: &str) -> crate::tool::context::ToolProgress {
        crate::tool::context::ToolProgress {
            text: text.into(),
            data: None,
        }
    }

    #[test]
    fn tool_progress_for_a_running_tool_updates_the_child_without_settling() {
        let (mut store, mut fixture) = store();
        let item_id = Uuid::new_v4();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child.turns_mut_for_test().push(running_tool_turn(item_id));
        let id = child.id();
        publish_child(&mut fixture, &mut store, child.clone());

        child
            .live_mut()
            .set_tool_progress(item_id, progress("output"));
        assert!(publish_child(&mut fixture, &mut store, child));

        let view = self::child(store.state(), id).unwrap();
        assert!(view.outcome().is_none());
        assert!(tool_progress_output(view.session()).contains_key(&item_id));
    }

    #[test]
    fn tool_progress_for_a_tool_that_is_not_running_is_ignored() {
        let (mut store, mut fixture) = store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child
            .live_mut()
            .set_tool_progress(Uuid::new_v4(), progress("output"));
        let id = child.id();

        publish_child(&mut fixture, &mut store, child);

        let view = self::child(store.state(), id).unwrap();
        assert!(tool_progress_output(view.session()).is_empty());
    }

    #[test]
    fn delivery_marks_the_child_and_survives_a_repeated_settled_snapshot() {
        let (mut store, mut fixture) = store();
        let running = child_with_outcome(fixture.live.session(), "general", None);
        publish_child(&mut fixture, &mut store, running.clone());
        assert!(delivered(store.state()).is_empty());

        let settled = with_outcome(&running, completed());
        publish_child(&mut fixture, &mut store, settled.clone());
        assert!(
            delivered(store.state()).is_empty(),
            "settled, not delivered"
        );

        assert!(deliver(&mut fixture, &mut store, &settled));
        assert!(delivered(store.state()).contains(&running.id()));

        let mut resent = settled;
        resent
            .live_mut()
            .set_error(AgentError::Other("later".into()));
        assert!(publish_child(&mut fixture, &mut store, resent));
        assert!(delivered(store.state()).contains(&running.id()));
    }

    #[test]
    fn delivery_can_jump_straight_from_running_when_the_root_is_seen_first() {
        let (mut store, mut fixture) = store();
        let running = child_with_outcome(fixture.live.session(), "general", None);
        publish_child(&mut fixture, &mut store, running.clone());

        assert!(deliver(
            &mut fixture,
            &mut store,
            &with_outcome(&running, completed())
        ));

        assert!(delivered(store.state()).contains(&running.id()));
    }

    #[test]
    fn a_child_first_seen_already_settled_counts_as_delivered() {
        let (mut store, mut fixture) = store();
        let settled = child_with_outcome(fixture.live.session(), "general", completed());

        assert!(publish_child(&mut fixture, &mut store, settled.clone()));

        assert!(delivered(store.state()).contains(&settled.id()));
    }

    #[test]
    fn a_delivered_result_survives_root_compaction() {
        let (mut store, mut fixture) = store();
        let running = child_with_outcome(fixture.live.session(), "general", None);
        let id = running.id();
        publish_child(&mut fixture, &mut store, running.clone());
        let failed = with_outcome(
            &running,
            Some(RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: "partial".into(),
            }),
        );
        deliver(&mut fixture, &mut store, &failed);

        // The root drops the DelegatedResult turn (compaction), and the child's own listed
        // Session still says it is running.
        fixture
            .live
            .edit_for_test(|root| root.turns_mut_for_test().clear());
        store.pin_root();
        store.record_delivered_results();

        assert!(delivered(store.state()).contains(&id));
        let outcome = self::child(store.state(), id).unwrap().outcome();
        assert!(matches!(outcome, Some(RunOutcome::Failed { .. })));
    }

    #[test]
    fn a_new_session_clears_the_children_and_restarts_launch_order() {
        let (mut store, mut fixture) = store();
        let first = child_with_outcome(fixture.live.session(), "first-agent", None);
        publish_child(&mut fixture, &mut store, first.clone());
        assert!(has_children(store.state()));
        store.clear_children();

        assert!(!has_children(store.state()));
        assert!(delivered(store.state()).is_empty());
        store.clear_children();
        assert!(!has_children(store.state()), "nothing left to clear");
    }

    #[test]
    fn the_label_names_the_childs_delegation() {
        let (mut store, mut fixture) = store();
        let child = child_with_outcome(fixture.live.session(), "general", None);
        assert_eq!(session_label(store.state(), child.id()), None);

        publish_child(&mut fixture, &mut store, child.clone());

        assert_eq!(
            session_label(store.state(), child.id()),
            Some("general label")
        );
    }
}
