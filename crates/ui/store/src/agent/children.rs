//! The Agent Store's children slice: the child (delegated) sessions the root lists, loaded or
//! not, with the history the Session no longer states: the order they launched in and the results
//! the root delivered. A gated step updates it when the children, their listing or the root's
//! turns moved; the new-Session step clears it.

use super::remote::{Fetch, Subagent};
use super::{AgentState, AgentStore, Copies};
use miso_client::{ListedState, ListedSubagent};
use miso_core::identity::Same;
use miso_core::types::{AgentColor, RunOutcome, Session, SessionUsage, Turn};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// How much of a child's Session the store holds.
#[derive(Debug, Clone)]
pub enum History {
    /// Only listed: nothing has asked for it.
    Listed,
    /// Asked for, or joined when it started, and not here yet.
    Loading,
    /// The child's latest Session. Its live state carries the tool progress and the error shown
    /// for the child.
    Loaded(Box<Session>),
    /// The Daemon would not load it, with its reason. Viewing it again asks again.
    Failed(Arc<str>),
}

impl Same for History {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Listed, Self::Listed) | (Self::Loading, Self::Loading) => true,
            (Self::Loaded(a), Self::Loaded(b)) => a.same(b),
            (Self::Failed(a), Self::Failed(b)) => a == b,
            _ => false,
        }
    }
}

/// What is known of a child with or without its Session: its name, and where its latest
/// Assignment stands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct About {
    definition: String,
    label: String,
    color: Option<AgentColor>,
    assignment_number: u32,
    outcome: Option<RunOutcome>,
}

impl About {
    fn of_listed(listed: &ListedSubagent) -> Self {
        Self {
            definition: listed.definition.clone(),
            label: listed.label.clone(),
            color: listed.color,
            assignment_number: listed.assignment_number,
            outcome: match &listed.state {
                ListedState::Running { .. } => None,
                ListedState::Ended { outcome } => Some(outcome.clone()),
            },
        }
    }

    fn of_session(session: &Session) -> Option<Self> {
        let delegation = session.delegation()?;
        Some(Self {
            definition: delegation.definition.clone(),
            label: delegation.label.clone(),
            color: delegation.color,
            assignment_number: delegation.assignment_number(),
            outcome: delegation.outcome().cloned(),
        })
    }
}

/// One child (delegated) session, as the UI has seen it.
#[derive(Debug, Clone)]
pub struct ChildView {
    id: Uuid,
    about: About,
    history: History,
    /// Assigned once, the first time this child is seen, so agents display in launch order
    /// rather than by their (effectively random) UUID.
    launch_seq: u64,
    /// The latest outcome the root recorded in a `DelegatedResult` attribution for this child,
    /// with the number of the Assignment it ends. It takes precedence over the outcome known of
    /// the child for that Assignment, so a later root compaction that removes the turn does not
    /// lose it. A newer Assignment of the child takes precedence over it.
    delivered: Option<(u32, RunOutcome)>,
}

impl ChildView {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn definition(&self) -> &str {
        &self.about.definition
    }

    pub fn label(&self) -> &str {
        &self.about.label
    }

    pub fn color(&self) -> Option<AgentColor> {
        self.about.color
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// The child's Session, once loaded.
    pub fn session(&self) -> Option<&Session> {
        match &self.history {
            History::Loaded(session) => Some(session),
            History::Listed | History::Loading | History::Failed(_) => None,
        }
    }

    /// The outcome to display: the root's delivered attribution if recorded for the child's
    /// current Assignment, otherwise what its Session or its listing shows. An open newer
    /// Assignment therefore shows none, whatever was delivered for an earlier one.
    pub fn outcome(&self) -> Option<&RunOutcome> {
        match &self.delivered {
            Some((number, outcome)) if self.about.assignment_number <= *number => Some(outcome),
            _ => self.about.outcome.as_ref(),
        }
    }
}

/// Every child known to the UI, keyed by session id. It is shared and changed copy-on-write, so
/// an unchanged slice keeps its `Arc` and a reader detects a change by pointer.
#[derive(Debug, Clone, Default)]
pub(super) struct Children {
    data: Arc<ChildrenSlice>,
    /// The listing last read, to tell when it moved.
    listing: Arc<Vec<Subagent>>,
}

/// What the children slice holds; `children_slice` hands it out for change detection.
#[derive(Debug, Clone, Default)]
pub struct ChildrenSlice {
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
    /// Reads the children the root lists: every Subagent of `listing`, with its copy when one is
    /// held. A known child that is unchanged keeps its place, and one the root no longer lists is
    /// dropped: nothing could update it.
    fn sync(&mut self, listing: &Arc<Vec<Subagent>>, copies: &Copies) {
        self.listing = Arc::clone(listing);
        let mut found: Vec<(Uuid, About, History)> = Vec::new();
        for entry in listing.iter() {
            let id = entry.listed.session_id;
            let listed = About::of_listed(&entry.listed);
            let copy = copies.get(id);
            // A copy behind the listing has not yet had the lines of the next Assignment.
            let about = copy
                .and_then(About::of_session)
                .filter(|about| about.assignment_number >= listed.assignment_number)
                .unwrap_or(listed);
            let history = match (copy, &entry.fetch) {
                (_, Fetch::Failed(reason)) => History::Failed(Arc::clone(reason)),
                (Some(session), _) => History::Loaded(Box::new(session.clone())),
                (None, Fetch::Asking(_) | Fetch::Joining) => History::Loading,
                (None, Fetch::Idle) => History::Listed,
            };
            found.push((id, about, history));
        }
        let unlisted: Vec<Uuid> = self
            .data
            .views
            .keys()
            .filter(|id| found.iter().all(|(known, ..)| known != *id))
            .copied()
            .collect();
        // Copy-on-write only when one goes, so an unchanged listing keeps the `Arc`.
        if !unlisted.is_empty() {
            let data = Arc::make_mut(&mut self.data);
            data.views.retain(|id, _| !unlisted.contains(id));
        }
        for (id, about, history) in found {
            let existing = self.data.views.get(&id);
            if existing.is_some_and(|view| view.about == about && view.history.same(&history)) {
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
                id,
                ChildView {
                    id,
                    about,
                    history,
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
pub fn any_child(state: &AgentState, test: impl Fn(&ChildView) -> bool) -> bool {
    state.children.views.values().any(test)
}

/// Selector: the children slice. Compare two with `Arc::ptr_eq`: the same `Arc` means the same
/// children.
pub fn children_slice(state: &AgentState) -> Arc<ChildrenSlice> {
    Arc::clone(&state.children.data)
}

/// Selector: the child `id`, if the UI knows it.
pub fn child(state: &AgentState, id: Uuid) -> Option<&ChildView> {
    state.children.views.get(&id)
}

/// Selector: the children ordered by launch, with the session id breaking ties.
pub fn children_in_launch_order(state: &AgentState) -> Vec<&ChildView> {
    let mut views: Vec<&ChildView> = state.children.views.values().collect();
    views.sort_by_key(|view| (view.launch_seq, view.id));
    views
}

/// Selector: the label of child `id`'s delegation, which names the Waiting Session on the prompt
/// chip.
pub fn session_label(state: &AgentState, id: Uuid) -> Option<&str> {
    child(state, id).map(ChildView::label)
}

impl AgentStore {
    /// Reads the children the pinned root lists.
    pub fn observe_children(&mut self) {
        let AgentState {
            root,
            copies,
            children,
            subagents,
            ..
        } = &mut self.state;
        if root.is_some() {
            children.sync(subagents, copies);
        }
    }

    /// Reads the children again when the listing moved, which no root slice shows: a Subagent
    /// with no copy started, ended, or its load got further.
    pub fn observe_listing(&mut self) {
        if !Arc::ptr_eq(&self.state.subagents, &self.state.children.listing) {
            self.observe_children();
            self.record_delivered_results();
        }
    }

    /// `id` is the Viewed Agent: its Session is asked for if the store does not hold it.
    pub fn view_subagent(&mut self, id: Option<Uuid>) {
        self.remote.view_subagent(id);
    }

    /// `id` is the Subagent chosen in the Context tab: its Session is asked for the same way.
    pub fn choose_subagent(&mut self, id: Option<Uuid>) {
        self.remote.choose_subagent(id);
    }

    /// The root's Session Usage plus what each running Subagent has spent in its open
    /// Assignment: from its copy, or from the listing until its Session loads. A settled
    /// Assignment is already in the root's total.
    pub fn usage_with_running_subagents(&self) -> SessionUsage {
        let Some(root) = &self.state.root else {
            return SessionUsage::default();
        };
        let mut total = root.usage().clone();
        for entry in self.state.subagents.iter() {
            let running = match self.state.copies.get(entry.listed.session_id) {
                Some(copy) => copy.open_assignment_usage(),
                None => match &entry.listed.state {
                    ListedState::Running { usage } => Some(usage.clone()),
                    ListedState::Ended { .. } => None,
                },
            };
            if let Some(usage) = running {
                total.absorb(usage);
            }
        }
        total
    }

    /// Reconciles the children against the `DelegatedResult` turns of the pinned root.
    pub fn record_delivered_results(&mut self) {
        let AgentState { root, children, .. } = &mut self.state;
        if let Some(root) = root {
            children.record_delivered_results(root);
        }
    }

    /// Forgets every child, as a new Session starts; launch order starts again from zero.
    pub fn clear_children(&mut self) {
        if has_children(&self.state) {
            self.state.children = Children::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        LiveFixture, child_with_outcome, deliver, publish_child, with_outcome,
    };
    use miso_core::protocol::AgentError;
    use miso_core::provider::types::TokenCounts;
    use miso_core::types::{
        CallCost, CallUsage, ContextFill, apply_certain_decider, apply_decider,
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
            .map(|view| view.id())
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
    fn a_session_without_delegation_is_not_held() {
        let (mut store, mut fixture) = store();
        let not_a_child = miso_core::types::Session::new();

        assert!(!publish_child(&mut fixture, &mut store, not_a_child));
        assert!(!has_children(store.state()));
        assert!(store.copies().iter().next().is_none());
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
        assert!(view.session().unwrap().live().error().is_some());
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
                .unwrap()
                .live()
                .error()
                .is_some()
        );

        assert!(publish_child(&mut fixture, &mut store, child));

        assert!(
            self::child(store.state(), id)
                .unwrap()
                .session()
                .unwrap()
                .live()
                .error()
                .is_none()
        );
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

        // A finished Subagent's Session is only sent again while it is viewed.
        store.view_subagent(Some(id));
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
        miso_core::types::apply_decider(&mut child, |s| s.open_assignment()).unwrap();
        child
    }

    /// Reads into `children` a root that lists `sessions`, each with its copy.
    fn sync(children: &mut Children, sessions: &[&Session]) {
        let listing = sessions
            .iter()
            .map(|session| Subagent {
                listed: ListedSubagent::of(session).expect("a Subagent"),
                fetch: Fetch::Idle,
            })
            .collect();
        let mut copies = Copies::default();
        for session in sessions {
            copies.put((*session).clone());
        }
        children.sync(&Arc::new(listing), &copies);
    }

    fn root_delivering(settled: &[&Session]) -> Session {
        let mut root = Session::new();
        for child in settled {
            miso_core::types::apply_certain_decider(&mut root, |s| s.import_child_result(child));
        }
        root
    }

    #[test]
    fn a_delivered_outcome_does_not_override_a_newer_open_assignment() {
        let parent = Session::new();
        let first = child_with_outcome(&parent, "general", completed());
        let second = reopened(&first);
        let mut children = Children::default();
        sync(&mut children, &[&first]);
        children.record_delivered_results(&root_delivering(&[&first]));
        assert!(matches!(
            children.views[&first.id()].outcome(),
            Some(RunOutcome::Completed { .. })
        ));

        sync(&mut children, &[&second]);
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
        miso_core::types::apply_decider(&mut second, |s| {
            s.settle_delegation(RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: String::new(),
            })
        })
        .unwrap();
        let mut children = Children::default();
        sync(&mut children, &[&first]);
        children.record_delivered_results(&root_delivering(&[&first]));

        sync(&mut children, &[&second]);
        assert!(
            matches!(
                children.views[&first.id()].outcome(),
                Some(RunOutcome::Failed { .. })
            ),
            "the newer Assignment's own outcome beats the earlier delivery"
        );

        let mut both = root_delivering(&[&first]);
        miso_core::types::apply_certain_decider(&mut both, |s| s.import_child_result(&second));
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
        sync(&mut children, &[&first, &second, &third]);

        sync(&mut children, &[&third, &first]);

        let state = AgentState {
            children: children.clone(),
            ..AgentState::default()
        };
        let ids: Vec<Uuid> = children_in_launch_order(&state)
            .iter()
            .map(|view| view.id())
            .collect();
        assert_eq!(ids, [first.id(), third.id()]);
        let before = Arc::clone(&children.data);
        sync(&mut children, &[&third, &first]);
        assert!(Arc::ptr_eq(&before, &children.data));
    }

    #[test]
    fn a_child_that_returns_reads_its_delivered_outcome_again() {
        let parent = Session::new();
        let running = child_with_outcome(&parent, "general", None);
        let mut root = parent.clone();
        let settled = with_outcome(&running, completed());
        miso_core::types::apply_certain_decider(&mut root, |s| s.import_child_result(&settled));
        let mut children = Children::default();
        sync(&mut children, &[&running]);
        children.record_delivered_results(&root);
        sync(&mut children, &[]);

        sync(&mut children, &[&running]);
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

    #[test]
    fn usage_shows_only_the_current_assignments_delta_while_a_child_runs() {
        let (mut store, mut fixture) = store();
        let mut root = fixture.live.session().clone();
        let mut child = child_with_outcome(&root, "general", None);
        let model = "openai/a".parse().unwrap();
        for (input, total) in [(100, 100), (50, 150)] {
            apply_certain_decider(&mut child, |s| {
                s.record_usage(
                    &model,
                    CallUsage {
                        tokens: TokenCounts {
                            input,
                            output: 1,
                            ..TokenCounts::default()
                        },
                        cost: CallCost::Unknown,
                        context: ContextFill {
                            used: input,
                            window: None,
                        },
                    },
                )
            });
            publish_child(&mut fixture, &mut store, child.clone());
            let running = store.usage_with_running_subagents();
            assert_eq!(running.tokens.input, total);
            assert_eq!(running.by_model[0].tokens.input, total);

            apply_decider(&mut child, |s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap();
            apply_certain_decider(&mut root, |s| s.import_child_result(&child));
            fixture.publish(&root);
            publish_child(&mut fixture, &mut store, child.clone());
            assert_eq!(store.usage_with_running_subagents(), running);
            apply_decider(&mut child, Session::open_assignment).unwrap();
        }
    }
}
