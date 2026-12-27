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
    /// The latest outcome the root recorded in a `DelegatedResult` attribution for this child,
    /// with the number of the Assignment it ends. It takes precedence over the outcome in the
    /// child's own Session for that Assignment, so a later root compaction that removes the turn
    /// does not lose it. A newer Assignment of the child takes precedence over it.
    delivered: Option<(u32, RunOutcome)>,
}

impl ChildView {
    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// The outcome to display: the root's delivered attribution if recorded for the child's
    /// current Assignment, otherwise whatever the child's own latest Session shows. An open
    /// newer Assignment therefore shows none, whatever was delivered for an earlier one.
    pub(crate) fn outcome(&self) -> Option<&RunOutcome> {
        let own = self.session.delegation();
        match &self.delivered {
            Some((number, outcome)) if own.is_none_or(|own| own.assignment_number() <= *number) => {
                Some(outcome)
            }
            _ => own.and_then(|own| own.outcome()),
        }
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
}

impl std::ops::Deref for Children {
    type Target = ChildrenSlice;

    fn deref(&self) -> &ChildrenSlice {
        &self.data
    }
}

impl Children {
    /// Reads the children nested in the root Session. A known child whose Session is unchanged
    /// keeps its place, and one the root no longer lists is dropped: nothing could update it.
    fn sync(&mut self, listed: &imbl::Vector<(Uuid, Session)>) {
        let unlisted: Vec<Uuid> = self
            .data
            .views
            .keys()
            .filter(|id| listed.iter().all(|(owner, _)| owner != *id))
            .copied()
            .collect();
        // Copy-on-write only when one goes, so an unchanged listing keeps the `Arc`.
        if !unlisted.is_empty() {
            let data = Arc::make_mut(&mut self.data);
            data.views.retain(|id, _| !unlisted.contains(id));
        }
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
            let known = existing.map(|view| (view.launch_seq, view.delivered.clone()));
            let data = Arc::make_mut(&mut self.data);
            let (launch_seq, delivered) = known.unwrap_or_else(|| {
                let sequence = data.next_launch_seq;
                data.next_launch_seq += 1;
                (sequence, None)
            });
            data.views.insert(
                *owner,
                ChildView {
                    session: session.clone(),
                    launch_seq,
                    delivered,
                },
            );
        }
    }

    /// Records the delivered outcome of each child the root's `DelegatedResult` turns name
    /// (possibly straight from running, when the root's turn is seen before the child's settling
    /// version), keeping it even if a later compaction removes the turn. A child that delivered
    /// several results keeps its latest Assignment's.
    fn record_delivered_results(&mut self, root: &Session) {
        for turn in root.turns() {
            if let Turn::DelegatedResult(delegated) = &**turn {
                let result = delegated.attribution();
                let id = result.child_session_id;
                let Some(view) = self.data.views.get(&id) else {
                    continue;
                };
                let number = result.assignment_number;
                let moved = match &view.delivered {
                    None => true,
                    Some((held, outcome)) => {
                        number > *held || (number == *held && *outcome != result.outcome)
                    }
                };
                if !moved {
                    continue;
                }
                // Copy-on-write only when something moved, so an unchanged pass keeps the `Arc`.
                let data = Arc::make_mut(&mut self.data);
                if let Some(view) = data.views.get_mut(&id) {
                    view.delivered = Some((number, result.outcome.clone()));
                }
            }
        }
    }
}

/// Selector: the Agent has launched at least one child this Session.
pub(crate) fn has_children(state: &AgentState) -> bool {
    !state.children.views.is_empty()
}

/// Selector: whether any child satisfies `test`, in no particular order and without allocating.
pub(crate) fn any_child(state: &AgentState, test: impl Fn(&ChildView) -> bool) -> bool {
    state.children.views.values().any(test)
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
    use crate::ui::components::tool_progress_output;
    use crate::ui::store::test_support::{
        LiveFixture, child_with_outcome, deliver, publish_child, running_tool_turn, with_outcome,
    };

    fn store() -> (AgentStore, LiveFixture) {
        let fixture = LiveFixture::new();
        let mut store = fixture.store();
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
            started_at: None,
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
        assert!(tool_progress_output(view.session(), None).contains_key(&item_id));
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
        assert!(tool_progress_output(view.session(), None).is_empty());
    }

    #[test]
    fn delivery_records_the_outcome_and_survives_a_repeated_settled_snapshot() {
        let (mut store, mut fixture) = store();
        let running = child_with_outcome(fixture.live.session(), "general", None);
        publish_child(&mut fixture, &mut store, running.clone());
        let id = running.id();
        assert!(self::child(store.state(), id).unwrap().outcome().is_none());

        let settled = with_outcome(&running, completed());
        publish_child(&mut fixture, &mut store, settled.clone());

        assert!(deliver(&mut fixture, &mut store, &settled));
        assert!(self::child(store.state(), id).unwrap().outcome().is_some());

        let mut resent = settled;
        resent
            .live_mut()
            .set_error(AgentError::Other("later".into()));
        assert!(publish_child(&mut fixture, &mut store, resent));
        assert!(self::child(store.state(), id).unwrap().outcome().is_some());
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

        let view = self::child(store.state(), running.id()).unwrap();
        assert!(matches!(view.outcome(), Some(RunOutcome::Completed { .. })));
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
        fixture.edit(|root| root.turns_mut_for_test().clear());
        store.drain_inbound();
        store.pin_root();
        store.record_delivered_results();

        let outcome = self::child(store.state(), id).unwrap().outcome();
        assert!(matches!(outcome, Some(RunOutcome::Failed { .. })));
    }

    /// The child Subagent `settled` settled, then opened its next Assignment.
    fn reopened(settled: &Session) -> Session {
        let mut child = settled.clone();
        crate::agent::types::apply_decider(&mut child, |s| s.open_assignment()).unwrap();
        child
    }

    fn listing(sessions: &[&Session]) -> imbl::Vector<(Uuid, Session)> {
        sessions.iter().map(|s| (s.id(), (*s).clone())).collect()
    }

    fn root_delivering(settled: &[&Session]) -> Session {
        let mut root = Session::new();
        for child in settled {
            crate::agent::types::apply_certain_decider(&mut root, |s| s.import_child_result(child));
        }
        root
    }

    #[test]
    fn a_delivered_outcome_does_not_override_a_newer_open_assignment() {
        let parent = Session::new();
        let first = child_with_outcome(&parent, "general", completed());
        let second = reopened(&first);
        let mut children = Children::default();
        children.sync(&listing(&[&first]));
        children.record_delivered_results(&root_delivering(&[&first]));
        assert!(matches!(
            children.views[&first.id()].outcome(),
            Some(RunOutcome::Completed { .. })
        ));

        children.sync(&listing(&[&second]));
        children.record_delivered_results(&root_delivering(&[&first]));

        assert!(
            children.views[&first.id()].outcome().is_none(),
            "the child is working on Assignment 1"
        );
    }

    #[test]
    fn the_latest_assignment_outcome_shows_once_delivered_or_not() {
        let parent = Session::new();
        let first = child_with_outcome(&parent, "general", completed());
        let mut second = reopened(&first);
        crate::agent::types::apply_decider(&mut second, |s| {
            s.settle_delegation(RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: String::new(),
            })
        })
        .unwrap();
        let mut children = Children::default();
        children.sync(&listing(&[&first]));
        children.record_delivered_results(&root_delivering(&[&first]));

        children.sync(&listing(&[&second]));
        assert!(
            matches!(
                children.views[&first.id()].outcome(),
                Some(RunOutcome::Failed { .. })
            ),
            "the newer Assignment's own outcome beats the earlier delivery"
        );

        let mut both = root_delivering(&[&first]);
        crate::agent::types::apply_certain_decider(&mut both, |s| s.import_child_result(&second));
        children.record_delivered_results(&both);
        assert!(matches!(
            children.views[&first.id()].outcome(),
            Some(RunOutcome::Failed { .. })
        ));
        let before = Arc::clone(&children.data);
        children.record_delivered_results(&both);
        assert!(
            Arc::ptr_eq(&before, &children.data),
            "an unchanged pass keeps the Arc"
        );
    }

    #[test]
    fn a_child_the_root_no_longer_lists_is_dropped_and_the_others_keep_their_order() {
        let parent = Session::new();
        let [first, second, third] = ["first-agent", "second-agent", "third-agent"]
            .map(|name| child_with_outcome(&parent, name, None));
        let mut children = Children::default();
        children.sync(&listing(&[&first, &second, &third]));

        children.sync(&listing(&[&third, &first]));

        let state = AgentState {
            children: children.clone(),
            ..AgentState::default()
        };
        let ids: Vec<Uuid> = children_in_launch_order(&state)
            .iter()
            .map(|view| view.session().id())
            .collect();
        assert_eq!(ids, [first.id(), third.id()]);
        let before = Arc::clone(&children.data);
        children.sync(&listing(&[&third, &first]));
        assert!(Arc::ptr_eq(&before, &children.data));
    }

    #[test]
    fn a_child_that_returns_reads_its_delivered_outcome_again() {
        let parent = Session::new();
        let running = child_with_outcome(&parent, "general", None);
        let mut root = parent.clone();
        let settled = with_outcome(&running, completed());
        crate::agent::types::apply_certain_decider(&mut root, |s| s.import_child_result(&settled));
        let mut children = Children::default();
        children.sync(&listing(&[&running]));
        children.record_delivered_results(&root);
        children.sync(&imbl::Vector::new());

        children.sync(&listing(&[&running]));
        children.record_delivered_results(&root);

        assert!(matches!(
            children.views[&running.id()].outcome(),
            Some(RunOutcome::Completed { .. })
        ));
    }

    #[test]
    fn a_new_session_clears_the_children_and_restarts_launch_order() {
        let (mut store, mut fixture) = store();
        let first = child_with_outcome(fixture.live.session(), "first-agent", None);
        publish_child(&mut fixture, &mut store, first.clone());
        assert!(has_children(store.state()));
        store.clear_children();

        assert!(!has_children(store.state()));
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
