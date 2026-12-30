//! The remote store's children: each child the root runs is its own Session feed, folded
//! into a copy of its own, and the copies are listed in the root copy's live state. The children
//! slice, the Agent Rows and the Transcript then read them there.
//!
//! The root announces a child (`ChildStarted`) before the child's lines arrive, and ends it
//! (`ChildEnded`) after the child's last update: the copy stays listed, settled with the outcome.
//! A child's earlier Live Changes are not replayed to a follower that joined late (decisions.md,
//! B15), except a Provider Pause that is still on; its Snapshot carries what it had.

use super::{Recovery, Remote};
use miso_client::{ChildSnapshot, Update};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::event::{ApplyError, SessionDraft};
use miso_core::types::{LiveChange, RunOutcome, Session};
use std::collections::HashMap;
use uuid::Uuid;

/// The children a store follows, each with the last log line folded into its copy.
pub(super) type Followed = HashMap<Uuid, Seq>;

/// Lists every child of a Snapshot in `session`, and returns the children to follow. A child
/// that is not a delegated Session of its own id is skipped, as the children slice would drop it.
pub(super) fn install(session: &mut Session, children: Vec<ChildSnapshot>) -> Followed {
    let mut followed = Followed::new();
    for ChildSnapshot {
        session_id,
        seq,
        session: mut child,
        live,
        provider_pause,
        context_breakdown,
    } in children
    {
        for change in &live {
            child = child.apply_live(change);
        }
        child = child.apply_live(&LiveChange::ProviderPause(provider_pause));
        child.live_mut().set_context_breakdown(context_breakdown);
        if child.id() != session_id || child.delegation().is_none() {
            tracing::warn!(%session_id, "a snapshot listed a child that is not a delegated session");
            continue;
        }
        session.live_mut().put_child(child);
        followed.insert(session_id, seq);
    }
    followed
}

impl Remote {
    /// The root announced or ended a child.
    pub(super) fn root_announced(&mut self, change: &LiveChange) {
        match change {
            LiveChange::ChildStarted { session_id, .. } => {
                // Its lines follow; the copy is listed once its `Created` line has folded.
                self.children.entry(*session_id).or_insert(0);
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
            } => self.settle_child(*session_id, outcome),
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::TurnOutput(_)
            | LiveChange::ProviderPause(_)
            | LiveChange::ContextBreakdown(_)
            | LiveChange::Mcp(_)
            | LiveChange::ProjectServers(_) => {}
        }
    }

    /// An update of the feed of Session `id`, which is not the root's: a child's if one was
    /// announced, else a feed this store does not follow.
    pub(super) fn child_update(&mut self, id: Uuid, update: Update) {
        if self.recovery != Recovery::Following {
            return;
        }
        let Some(&seq) = self.children.get(&id) else {
            return;
        };
        let folded = match update {
            Update::Committed { lines } => self.fold_child_lines(id, seq, &lines),
            Update::Delta { delta, .. } => self
                .child(id)
                .map(|child| child.stream(&delta))
                .transpose()
                .map(|next| self.list(next)),
            Update::Live { change, .. } => {
                let next = self.child(id).map(|child| child.apply_live(&change));
                self.list(next);
                Ok(())
            }
            // A child's feed ending is told by the root's `ChildEnded`; a lag names the root.
            Update::Closed | Update::Lagged => Ok(()),
        };
        if let Err(error) = folded {
            tracing::warn!(%error, %id, "a child's update did not fold; attaching again");
            self.attach();
        }
    }

    /// Folds the lines of child `id` newer than `seq` into its copy, validated once for the batch.
    fn fold_child_lines(
        &mut self,
        id: Uuid,
        seq: Seq,
        lines: &[LogLine],
    ) -> Result<(), ApplyError> {
        // Its first lines build the copy, which `Created` fills in whole.
        let mut next = self.child(id).cloned().unwrap_or_default();
        let mut last = seq;
        for line in lines.iter().filter(|line| line.seq > seq) {
            next = next.fold(&line.event)?;
            last = line.seq;
        }
        if last == seq {
            return Ok(());
        }
        next.validate_folded()?;
        self.children.insert(id, last);
        self.list(Some(next));
        Ok(())
    }

    /// Settles the listed copy of child `id` with `outcome`. A child that already settled in its
    /// own log keeps its outcome, and a child that was never listed has nothing to settle.
    fn settle_child(&mut self, id: Uuid, outcome: &RunOutcome) {
        self.children.remove(&id);
        let Some(child) = self.child(id).cloned() else {
            return;
        };
        let mut draft = SessionDraft::new(child);
        if draft
            .apply_decider(|child| child.settle_delegation(outcome.clone()))
            .is_ok()
        {
            self.list(Some(draft.into_parts().0));
        }
    }

    /// The listed copy of child `id`.
    fn child(&self, id: Uuid) -> Option<&Session> {
        self.session()
            .live()
            .children()
            .iter()
            .find(|(listed, _)| *listed == id)
            .map(|(_, child)| child)
    }

    /// Lists `child` in the root copy, in place if it is listed. A copy that is not a delegated
    /// Session (a feed that began with something other than its `Created` line) is not listed.
    fn list(&mut self, child: Option<Session>) {
        let Some(child) = child.filter(|child| child.delegation().is_some()) else {
            return;
        };
        let mut next = self.session().clone();
        next.live_mut().put_child(child);
        self.set_session(next);
    }
}
