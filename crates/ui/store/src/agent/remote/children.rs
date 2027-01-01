//! The remote store's children: each child the root runs is its own Session feed, folded
//! into a copy of its own, and the copies are listed in the root copy's live state. The children
//! slice, the Agent Rows and the Transcript then read them there.
//!
//! The root announces a child (`ChildStarted`) before the child's lines arrive, and ends it
//! (`ChildEnded`) after the child's last update: the copy stays listed, settled with the outcome.
//! A child's earlier Live Changes are not replayed to a follower that joined late (decisions.md,
//! B15), except its current Provider Pause and Context Breakdown.

use super::{Recovery, Remote};
use miso_client::{ChildSnapshot, Update};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::event::{ApplyError, SessionDraft};
use miso_core::types::{ContextBreakdown, LiveChange, RunOutcome, Session};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The last log line folded into each copy survives the gap between Assignments.
pub(super) type Followed = HashMap<Uuid, Cursor>;

pub(super) enum Cursor {
    Following(Seq),
    Retired(Seq),
}

impl Cursor {
    fn seq(&self) -> Seq {
        match *self {
            Self::Following(seq) | Self::Retired(seq) => seq,
        }
    }
}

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
        followed.insert(session_id, Cursor::Following(seq));
    }
    followed
}

impl Remote {
    /// The root announced or ended a child.
    pub(super) fn root_announced(&mut self, change: &LiveChange) {
        match change {
            LiveChange::ChildStarted { session_id, .. } => {
                // Catch-up starts from Created. Replaying old usage would clear live details.
                let seq = self.children.get(session_id).map_or(0, Cursor::seq);
                self.children.insert(*session_id, Cursor::Following(seq));
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
                context_breakdown,
            } => self.settle_child(*session_id, outcome, context_breakdown.as_ref()),
            LiveChange::Mode(_)
            | LiveChange::ExternalPermissions(_)
            | LiveChange::RuntimeCapabilities(_)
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
        let Some(&Cursor::Following(seq)) = self.children.get(&id) else {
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
        self.children.insert(id, Cursor::Following(last));
        self.list(Some(next));
        Ok(())
    }

    /// Settles the listed copy of child `id` with `outcome`. A child that already settled in its
    /// own log keeps its outcome, and a child that was never listed has nothing to settle.
    fn settle_child(
        &mut self,
        id: Uuid,
        outcome: &RunOutcome,
        report: Option<&(u32, Arc<ContextBreakdown>)>,
    ) {
        let child = self.child(id).cloned();
        // A snapshot can be ahead of the end. A failed write can leave the log behind it.
        if let Some((number, _)) = report
            && let Some(folded) = child.as_ref().and_then(Session::delegation)
        {
            if folded.assignment_number() > *number {
                return;
            }
            if folded.assignment_number() < *number {
                self.retire_child(id);
                return;
            }
        }
        self.retire_child(id);
        let Some(child) = child else { return };
        // A finished child's log can already hold its outcome but lacks the live report.
        let mut draft = SessionDraft::new(child);
        let settled = draft
            .apply_decider(|child| child.settle_delegation(outcome.clone()))
            .is_ok();
        if let Some((_, details)) = report
            && draft.session().live().context_breakdown().is_none()
        {
            draft.live_mut().set_context_breakdown(details.clone());
        } else if !settled {
            return;
        }
        self.list(Some(draft.into_parts().0));
    }

    fn retire_child(&mut self, id: Uuid) {
        if let Some(cursor) = self.children.get_mut(&id) {
            *cursor = Cursor::Retired(cursor.seq());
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
