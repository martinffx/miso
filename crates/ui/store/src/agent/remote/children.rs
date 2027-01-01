//! The remote store's children: each child the root runs is its own Session feed, folded
//! into a copy of its own, and the copies are listed in the root copy's live state. The children
//! slice, the Agent Rows and the Transcript then read them there.
//!
//! Which children there are, and which copies the store asks for, is `subagents.rs`.
//!
//! The root announces a child (`ChildStarted`) before the child's lines arrive, and ends it
//! (`ChildEnded`) after the child's last update: the copy stays listed, settled with the outcome.
//! A child's earlier Live Changes are not replayed to a follower that joined late (decisions.md,
//! B15), except its current Provider Pause and Context Breakdown.

use super::subagents::{Fetch, Subagent};
use super::{Recovery, Remote};
use miso_client::{ChildSnapshot, ListedState, ListedSubagent, Update};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::event::{ApplyError, SessionDraft};
use miso_core::types::{ContextBreakdown, DelegationMetadata, LiveChange, RunOutcome, Session};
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
    pub(super) fn seq(&self) -> Seq {
        match *self {
            Self::Following(seq) | Self::Retired(seq) => seq,
        }
    }
}

/// Lists one Subagent's Session, asked for with `subagent`, in `session` as that Subagent's own
/// copy, and returns the line it is followed from. A Subagent the root has already ended whose own
/// log has not settled is settled with the root's outcome, so the copy shows how it ended. A copy
/// that is not a delegated Session is skipped, as the children slice would drop it.
pub(super) fn install_one(
    session: &mut Session,
    listed: &ListedSubagent,
    child: ChildSnapshot,
) -> Option<Cursor> {
    let ChildSnapshot {
        session_id,
        seq,
        session: mut child,
        live,
        provider_pause,
        context_breakdown,
    } = child;
    for change in &live {
        child = child.apply_live(change);
    }
    child = child.apply_live(&LiveChange::ProviderPause(provider_pause));
    child.live_mut().set_context_breakdown(context_breakdown);
    if child.id() != session_id || child.delegation().is_none() {
        tracing::warn!(%session_id, "a snapshot listed a child that is not a delegated session");
        return None;
    }
    let child = settled_by_root(child, listed);
    session.live_mut().put_child(child);
    Some(Cursor::Following(seq))
}

/// `child` with the root's outcome, when the root has ended the Assignment the copy still holds
/// open, or a later one. A copy that settled in its own log keeps its outcome.
pub(super) fn settled_by_root(child: Session, listed: &ListedSubagent) -> Session {
    let Some(delegation) = child.delegation() else {
        return child;
    };
    if delegation.is_settled() || listed.assignment_number < delegation.assignment_number() {
        return child;
    }
    let ListedState::Ended { outcome } = &listed.state else {
        return child;
    };
    let outcome = outcome.clone();
    let mut draft = SessionDraft::new(child);
    draft.apply_certain_decider(|session| {
        session
            .settle_delegation(outcome)
            .expect("an open Assignment settles")
    });
    draft.into_parts().0
}

impl Remote {
    /// The root announced or ended a child.
    pub(super) fn root_announced(&mut self, change: &LiveChange) {
        match change {
            LiveChange::ChildStarted {
                session_id,
                delegation,
            } => {
                self.list_as_running(*session_id, delegation);
                // Catch-up starts from Created. Replaying old usage would clear live details.
                let seq = self.children.get(session_id).map_or(0, Cursor::seq);
                self.children.insert(*session_id, Cursor::Following(seq));
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
                context_breakdown,
            } => {
                let report = context_breakdown.as_ref();
                let ended = self.list_as_ended(*session_id, outcome, report.map(|r| r.0));
                self.settle_child(*session_id, outcome, ended, report);
            }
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

    /// Lists Subagent `id` as running the Assignment `delegation` opened. The Daemon joins it
    /// without being asked, so one with no copy is loading.
    fn list_as_running(&mut self, id: Uuid, delegation: &DelegationMetadata) {
        let listed = ListedSubagent {
            session_id: id,
            definition: delegation.definition.clone(),
            label: delegation.label.clone(),
            color: delegation.color,
            assignment_number: delegation.assignment_number(),
            state: ListedState::Running {
                usage: Default::default(),
            },
        };
        let joining = self.child(id).is_none();
        if self
            .subagents
            .iter()
            .all(|entry| entry.listed.session_id != id)
        {
            Arc::make_mut(&mut self.subagents).push(Subagent {
                listed: listed.clone(),
                fetch: Fetch::Idle,
            });
        }
        self.update_subagent(id, |entry| {
            entry.listed = listed;
            if joining && !matches!(entry.fetch, Fetch::Asking(_)) {
                entry.fetch = Fetch::Joining;
            }
        });
    }

    /// Records the root's end of Subagent `id` in the list, and returns the Assignment that ended:
    /// the one its report names, else the one listed.
    fn list_as_ended(
        &mut self,
        id: Uuid,
        outcome: &RunOutcome,
        report: Option<u32>,
    ) -> Option<u32> {
        let mut ended = report;
        self.update_subagent(id, |entry| {
            let number = report.unwrap_or(entry.listed.assignment_number);
            ended = Some(number);
            if number == entry.listed.assignment_number {
                entry.listed.state = ListedState::Ended {
                    outcome: outcome.clone(),
                };
            }
        });
        ended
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

    /// Settles the listed copy of child `id` with `outcome`, which ended Assignment `ended`. A child that already settled in its
    /// own log keeps its outcome, and a child that was never listed has nothing to settle.
    fn settle_child(
        &mut self,
        id: Uuid,
        outcome: &RunOutcome,
        ended: Option<u32>,
        report: Option<&(u32, Arc<ContextBreakdown>)>,
    ) {
        let child = self.child(id).cloned();
        // A snapshot can be ahead of the end. A failed write can leave the log behind it.
        if let Some(number) = ended
            && let Some(folded) = child.as_ref().and_then(Session::delegation)
        {
            if folded.assignment_number() > number {
                return;
            }
            if report.is_some() && folded.assignment_number() < number {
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
    pub(super) fn child(&self, id: Uuid) -> Option<&Session> {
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
