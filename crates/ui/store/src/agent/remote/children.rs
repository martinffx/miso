//! The remote store's children: each child the root runs is its own Session feed, folded into a
//! Window of its own, and published beside the root (`Copies`).
//!
//! Which children there are, and which Windows the store asks for, is `subagents.rs`.
//!
//! The root announces a child (`ChildStarted`) before the child's lines arrive, and ends it
//! (`ChildEnded`) after the child's last update: its Window stays, settled with the outcome.
//! A child's earlier Live Changes are not replayed to a follower that joined late (decisions.md,
//! B15), except its current Provider Pause and Context Breakdown.

use super::subagents::{Fetch, Subagent};
use super::windows::{Pull, Target};
use super::{Recovery, Remote};
use miso_client::{ListedState, ListedSubagent, Update, Window};
use miso_core::session_log::SessionUpdate;
use miso_core::types::{ContextBreakdown, DelegationMetadata, LiveChange, RunOutcome};
use std::sync::Arc;
use uuid::Uuid;

impl Remote {
    /// The root announced or ended a child.
    pub(super) fn root_announced(&mut self, change: &LiveChange) {
        match change {
            LiveChange::ChildStarted {
                session_id,
                delegation,
            } => {
                self.list_as_running(*session_id, delegation);
                self.following.insert(*session_id);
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
        if self.recovery == Recovery::Assembling {
            self.assembling(id, update);
            return;
        }
        if self.recovery != Recovery::Following {
            return;
        }
        // A child's feed ending is told by the root's `ChildEnded`; a lag names the root.
        let Ok(update) = SessionUpdate::try_from(update) else {
            return;
        };
        let now = self.now;
        // One whose Window is on the way takes it there alone: one still held may have missed a
        // gap, and stays as it was until the load replaces it.
        if let Some(Pull {
            into: Target::Replacing(window),
            ..
        }) = self.pulls.get_mut(&id)
        {
            if let Some(window) = window
                && let Err(error) = window.apply(&update, now)
            {
                tracing::warn!(%error, %id, "a child's update did not fold; attaching again");
                self.attach();
            }
            return;
        }
        if !self.following.contains(&id) {
            return;
        }
        let folded = match (self.windows.get_mut(&id), &update) {
            (Some(window), _) => window.apply(&update, now).map(|changed| {
                if changed {
                    self.publish_copy(id);
                    self.pull(id);
                }
            }),
            // The Daemon sends a Subagent that starts its whole log, whose first lines build its
            // Window; one it sends less of is asked for.
            (None, SessionUpdate::Committed(lines)) => {
                Window::from_created(lines, now).map(|window| match window {
                    Some(window) if window.delegation().is_some() => {
                        self.windows.insert(id, window);
                        self.publish_copy(id);
                    }
                    _ => {
                        self.ask_opening(id);
                    }
                })
            }
            (None, SessionUpdate::Delta { .. } | SessionUpdate::Live { .. }) => Ok(()),
        };
        if let Err(error) = folded {
            tracing::warn!(%error, %id, "a child's update did not fold; attaching again");
            self.attach();
        }
    }

    /// Holds `window` as the Window of Subagent `id`, and follows it. A Subagent the root has
    /// already ended whose own log has not settled is settled with the root's outcome, so it shows
    /// how it ended.
    pub(super) fn install_subagent(&mut self, id: Uuid, window: Window) {
        if window.id() != id || window.delegation().is_none() {
            self.load_failed(id, "the daemon sent another Session");
            return;
        }
        self.windows.insert(id, window);
        self.following.insert(id);
        self.settle_by_root(id);
        self.publish_copy(id);
        self.update_subagent(id, |entry| entry.fetch = Fetch::Idle);
        self.open_up(id);
    }

    /// Settles the Window of child `id` with the root's outcome, when the root has ended the
    /// Assignment it still holds open, or a later one. One that settled in its own log keeps its
    /// outcome.
    pub(super) fn settle_by_root(&mut self, id: Uuid) {
        let Some(entry) = self.subagent(id) else {
            return;
        };
        let (number, ListedState::Ended { outcome }) =
            (entry.listed.assignment_number, &entry.listed.state)
        else {
            return;
        };
        let outcome = outcome.clone();
        if let Some(window) = self.windows.get_mut(&id)
            && window.delegation().is_some_and(|delegation| {
                !delegation.is_settled() && number >= delegation.assignment_number()
            })
        {
            window.settle(outcome);
        }
    }

    /// Settles the Window of child `id` with `outcome`, which ended Assignment `ended`. A child
    /// that already settled in its own log keeps its outcome, and one with no Window has nothing
    /// to settle.
    fn settle_child(
        &mut self,
        id: Uuid,
        outcome: &RunOutcome,
        ended: Option<u32>,
        report: Option<&(u32, Arc<ContextBreakdown>)>,
    ) {
        // A snapshot can be ahead of the end. A failed write can leave the log behind it.
        if let Some(number) = ended
            && let Some(folded) = self.child(id).and_then(Window::delegation)
        {
            if folded.assignment_number() > number {
                return;
            }
            if report.is_some() && folded.assignment_number() < number {
                self.following.remove(&id);
                return;
            }
        }
        self.following.remove(&id);
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        // A finished child's log can already hold its outcome but lacks the live report.
        let settled = window.settle(outcome.clone());
        if let Some((_, details)) = report
            && window.live().context_breakdown().is_none()
        {
            window.apply_live(&LiveChange::ContextBreakdown(Some(details.clone())));
        } else if !settled {
            return;
        }
        self.publish_copy(id);
    }

    /// The Window held of child `id`.
    pub(super) fn child(&self, id: Uuid) -> Option<&Window> {
        self.windows.get(&id)
    }

    /// Publishes the latest of child `id`'s Window.
    pub(super) fn publish_copy(&mut self, id: Uuid) {
        if let Some(window) = self.windows.get(&id) {
            self.copies.put(window.excerpt());
        }
    }
}
