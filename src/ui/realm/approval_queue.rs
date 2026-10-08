//! Which agent (the root session, a child, or — briefly, before any root
//! session has ever been seen — nobody yet) owns the batch of tool calls
//! currently shown to the user for approval, and which other owners' batches
//! are waiting behind it.
//!
//! This module owns only the *state* and the pure decisions derived from
//! it: [`ApprovalQueue::upsert`] folds a new batch into the queue and
//! reports what changed; [`ApprovalQueue::command_for`],
//! [`ApprovalQueue::confirm_command`] and [`ApprovalQueue::interrupt_action`]
//! build the `Command` a decision requires, without sending it. `Model`
//! (`model.rs`) owns every side effect that follows: mounting `tuirealm`
//! app attributes, moving focus, resetting `todo_view`, requesting a
//! redraw, and actually sending a command over the agent channel. In
//! particular, `Reviewing::confirmed` is only ever flipped to `true` by
//! `Model`, and only after `Command::ExecuteApprovedTools` has actually been
//! sent successfully — a confirm that failed to send must not be mistaken
//! for one that went through.

use std::collections::VecDeque;

use crate::agent::protocol::{ApprovalBatch, ApprovalCall, ApprovalDecision, Command};
use crate::agent::shell_permissions::PermissionRule;

use super::types::Id;

/// Where an approval batch came from.
///
/// `Detached` is the one variant that isn't an active session: it is the
/// batch the root loop's own (always-unscoped) `AgentEvent::ApprovalBatch`
/// carries when it wins the race against the UI's first root
/// `SessionSnapshot` — there is no session id yet to attribute it to. It is
/// treated as "no real owner" everywhere an owner matters: a command built
/// for it is sent unscoped (matching production's own unscoped batch), and
/// `Ctrl-C`/`Esc` fall through rather than cancelling or denying anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ApprovalOwner {
    Detached,
    Root(uuid::Uuid),
    Child(uuid::Uuid),
}

/// The rules offered by "don't ask again" for one call, parsed once from its
/// `propose_rules` detail. A missing, malformed or partly invalid value means no offer: the
/// panel never offers a rule the engine would have refused.
fn proposals_for(call: &ApprovalCall) -> Vec<PermissionRule> {
    if call.name != "shell" {
        return Vec::new();
    }
    call.request
        .details
        .get("propose_rules")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .and_then(|text| PermissionRule::try_from(text.to_owned()).ok())
                })
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default()
}

/// An approval batch known to hold at least one call.
///
/// Production never emits an empty one (`ToolCallAssembly::approval_batch`
/// in `loop_task.rs` returns `None` rather than `Some(ApprovalBatch { calls:
/// vec![] })`), and the UI used to filter the same way by hand at every call
/// site; this makes that invariant a type instead of a convention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NonEmptyBatch {
    batch: ApprovalBatch,
    /// One entry per call, in order; empty when that call offers no "don't ask again".
    proposals: Vec<Vec<PermissionRule>>,
}

impl NonEmptyBatch {
    pub(super) fn new(batch: ApprovalBatch) -> Option<Self> {
        if batch.calls.is_empty() {
            return None;
        }
        let proposals = batch.calls.iter().map(proposals_for).collect();
        Some(Self { batch, proposals })
    }

    pub(super) fn calls(&self) -> &[ApprovalCall] {
        &self.batch.calls
    }

    pub(super) fn as_batch(&self) -> &ApprovalBatch {
        &self.batch
    }

    fn proposals(&self) -> &[Vec<PermissionRule>] {
        &self.proposals
    }
}

/// The batch currently shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reviewing {
    owner: ApprovalOwner,
    batch: NonEmptyBatch,
    confirmed: bool,
}

/// What changed as a result of an [`ApprovalQueue::upsert`] call, so `Model`
/// doesn't have to re-derive it from before/after state itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Transition {
    /// The active (shown) owner differs from before this call — covers
    /// idle-to-active, active-to-idle and active-to-a-different-owner.
    /// Drives resetting the `Approval` surface attribute.
    pub(super) owner_changed: bool,
    /// The queue went from idle to active in this call specifically (as
    /// opposed to staying active while its owner changed). Drives resetting
    /// `todo_view` and capturing the focus to return to once the queue
    /// drains back to idle.
    pub(super) became_active: bool,
}

/// What `Ctrl-C`/`Esc` should do about the active batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InterruptAction {
    /// Idle, or the active batch is [`ApprovalOwner::Detached`] — there is
    /// no session to cancel or deny against yet.
    None,
    /// The active batch is the root's own: interrupting stops the run.
    Cancel(Command),
    /// The active batch is a child's: deny every still-`Awaiting` call
    /// instead of cancelling the child. One command per call; execution
    /// still requires the explicit `ExecuteApprovedTools` confirm.
    DenyAwaiting(Vec<Command>),
}

/// Which agents have a batch queued, and in what order: `active` is shown,
/// `waiting` is FIFO behind it. An owner appears at most once across both.
#[derive(Debug, Default)]
pub(super) struct ApprovalQueue {
    active: Option<Reviewing>,
    waiting: VecDeque<(ApprovalOwner, NonEmptyBatch)>,
    /// Where to send focus once the queue drains back to idle. Lives on the
    /// queue rather than on `Reviewing` because it must survive the exact
    /// `upsert` call that removes the last `Reviewing`: whoever calls
    /// [`ApprovalQueue::take_return_focus`] right after that call still
    /// needs to read it, even though `active` is already `None` by then.
    return_focus: Option<Id>,
}

impl ApprovalQueue {
    /// Drops every queued batch and the return focus, e.g. on `/clear`.
    pub(super) fn clear(&mut self) {
        self.active = None;
        self.waiting.clear();
        self.return_focus = None;
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn calls(&self) -> &[ApprovalCall] {
        self.active
            .as_ref()
            .map_or(&[], |reviewing| reviewing.batch.calls())
    }

    pub(super) fn owner(&self) -> Option<ApprovalOwner> {
        self.active.as_ref().map(|reviewing| reviewing.owner)
    }

    /// The rules each call of the shown batch offers for "don't ask again", by call index.
    pub(super) fn proposals(&self) -> &[Vec<PermissionRule>] {
        self.active
            .as_ref()
            .map_or(&[], |reviewing| reviewing.batch.proposals())
    }

    pub(super) fn batch(&self) -> Option<&ApprovalBatch> {
        self.active
            .as_ref()
            .map(|reviewing| reviewing.batch.as_batch())
    }

    pub(super) fn confirmed(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|reviewing| reviewing.confirmed)
    }

    pub(super) fn set_confirmed(&mut self, confirmed: bool) {
        if let Some(active) = self.active.as_mut() {
            active.confirmed = confirmed;
        }
    }

    pub(super) fn set_return_focus(&mut self, id: Option<Id>) {
        self.return_focus = id;
    }

    pub(super) fn take_return_focus(&mut self) -> Option<Id> {
        self.return_focus.take()
    }

    /// Inserts, updates in place, or removes (`batch: None`) `owner`'s
    /// entry, then re-derives which entry is active. Matches production's
    /// former single-`VecDeque`, front-is-current behavior: the front
    /// becomes (or stays) active, everything else waits.
    ///
    /// One case is special: a real owner (`Root`/`Child`) arriving while
    /// `Detached` is active always takes over outright, never deferring to
    /// `waiting`. `Detached` only exists because no root session existed
    /// yet to queue *into* — it was never really "ahead of" anything, so a
    /// real owner's batch simply becomes current, exactly as it did back
    /// when this was a bypass straight to the current-batch field.
    pub(super) fn upsert(
        &mut self,
        owner: ApprovalOwner,
        batch: Option<NonEmptyBatch>,
    ) -> Transition {
        let was_active = self.is_active();
        let previous_owner = self.owner();

        let active_is_stale_detached = owner != ApprovalOwner::Detached
            && self
                .active
                .as_ref()
                .is_some_and(|reviewing| reviewing.owner == ApprovalOwner::Detached);

        if active_is_stale_detached {
            self.active = batch.map(|batch| Reviewing {
                owner,
                batch,
                confirmed: false,
            });
        } else if self
            .active
            .as_ref()
            .is_some_and(|reviewing| reviewing.owner == owner)
        {
            match batch {
                Some(batch) => {
                    let has_awaiting = batch
                        .calls()
                        .iter()
                        .any(|call| call.decision == ApprovalDecision::Awaiting);
                    let active = self.active.as_mut().expect("checked by the guard above");
                    active.batch = batch;
                    if has_awaiting {
                        active.confirmed = false;
                    }
                }
                None => self.promote_next(),
            }
        } else if let Some(index) = self.waiting.iter().position(|(id, _)| *id == owner) {
            match batch {
                Some(batch) => self.waiting[index].1 = batch,
                None => {
                    self.waiting.remove(index);
                }
            }
        } else if let Some(batch) = batch {
            if self.active.is_some() {
                self.waiting.push_back((owner, batch));
            } else {
                self.active = Some(Reviewing {
                    owner,
                    batch,
                    confirmed: false,
                });
            }
        }

        Transition {
            owner_changed: previous_owner != self.owner(),
            became_active: !was_active && self.is_active(),
        }
    }

    /// Drops the active entry and, if anything is waiting, promotes its
    /// front to a fresh `Reviewing` (`confirmed` starts `false`).
    fn promote_next(&mut self) {
        self.active = self.waiting.pop_front().map(|(owner, batch)| Reviewing {
            owner,
            batch,
            confirmed: false,
        });
    }

    /// Wraps `command` for the active owner: unscoped for `Detached` (there
    /// is no session id to scope to — matches production's unscoped root
    /// batch in that race), `SessionCommand` for `Root`/`Child`.
    fn scope(&self, command: Command) -> Command {
        match self.owner() {
            Some(ApprovalOwner::Root(session_id)) | Some(ApprovalOwner::Child(session_id)) => {
                Command::SessionCommand {
                    session_id,
                    command: Box::new(command),
                }
            }
            Some(ApprovalOwner::Detached) | None => command,
        }
    }

    /// The scoped command to move call `index` to `decision`
    /// (`Approved`/`Denied`), or `None` if there is no such call, it has
    /// already been decided, or `decision` is `Awaiting` (not an action).
    pub(super) fn command_for(&self, index: usize, decision: ApprovalDecision) -> Option<Command> {
        let approved = match decision {
            ApprovalDecision::Approved => true,
            ApprovalDecision::Denied => false,
            ApprovalDecision::Awaiting => return None,
        };
        let call = self.calls().get(index)?;
        if call.decision != ApprovalDecision::Awaiting {
            return None;
        }
        Some(self.scope(Command::ToolApproval {
            tool_item_id: call.tool_item_id,
            approved,
        }))
    }

    /// The commands for "approve and don't ask again" on call `index`, in the order they must be
    /// sent: the unscoped rule add (only the root Session stores rules, whichever agent is
    /// being asked), then the ordinary owner-scoped approval, so a child's approval still
    /// reaches the child. `None` when the call offers no rules or is already decided.
    pub(super) fn remember_commands(&self, index: usize) -> Option<Vec<Command>> {
        let call = self.calls().get(index)?;
        if call.decision != ApprovalDecision::Awaiting {
            return None;
        }
        let rules = self.proposals().get(index)?;
        if rules.is_empty() {
            return None;
        }
        Some(vec![
            Command::AddSessionShellRules(rules.clone()),
            self.scope(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                approved: true,
            }),
        ])
    }

    /// The scoped `ExecuteApprovedTools` command, or `None` if it isn't
    /// currently valid to send one: already confirmed, no calls, or some
    /// call is still `Awaiting`.
    pub(super) fn confirm_command(&self) -> Option<Command> {
        let calls = self.calls();
        if self.confirmed()
            || calls.is_empty()
            || calls
                .iter()
                .any(|call| call.decision == ApprovalDecision::Awaiting)
        {
            return None;
        }
        Some(self.scope(Command::ExecuteApprovedTools))
    }

    /// See [`InterruptAction`].
    pub(super) fn interrupt_action(&self) -> InterruptAction {
        let Some(active) = self.active.as_ref() else {
            return InterruptAction::None;
        };
        match active.owner {
            ApprovalOwner::Detached => InterruptAction::None,
            ApprovalOwner::Root(_) => InterruptAction::Cancel(self.scope(Command::Cancel)),
            ApprovalOwner::Child(_) => InterruptAction::DenyAwaiting(
                active
                    .batch
                    .calls()
                    .iter()
                    .filter(|call| call.decision == ApprovalDecision::Awaiting)
                    .map(|call| {
                        self.scope(Command::ToolApproval {
                            tool_item_id: call.tool_item_id,
                            approved: false,
                        })
                    })
                    .collect(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: uuid::Uuid, decision: ApprovalDecision) -> ApprovalCall {
        ApprovalCall {
            tool_item_id: id,
            name: "shell".into(),
            request: crate::tool::ToolApproval {
                title: "t".into(),
                details: serde_json::json!({}),
            },
            decision,
        }
    }

    fn awaiting_batch() -> NonEmptyBatch {
        NonEmptyBatch::new(ApprovalBatch {
            calls: vec![item(uuid::Uuid::new_v4(), ApprovalDecision::Awaiting)],
        })
        .unwrap()
    }

    fn decided_batch() -> NonEmptyBatch {
        NonEmptyBatch::new(ApprovalBatch {
            calls: vec![item(uuid::Uuid::new_v4(), ApprovalDecision::Approved)],
        })
        .unwrap()
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    fn proposing(
        id: uuid::Uuid,
        details: serde_json::Value,
        decision: ApprovalDecision,
    ) -> NonEmptyBatch {
        let mut call = item(id, decision);
        call.request.details = details;
        NonEmptyBatch::new(ApprovalBatch { calls: vec![call] }).unwrap()
    }

    #[test]
    fn remember_sends_add_rules_then_owner_scoped_approval() {
        let call_id = uuid::Uuid::new_v4();
        let batch = proposing(
            call_id,
            serde_json::json!({"command": "cargo publish", "propose_rules": ["cargo publish *"]}),
            ApprovalDecision::Awaiting,
        );

        // A child's approval: the rules go to the root unscoped, the approval to the child.
        let child = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.upsert(ApprovalOwner::Child(child), Some(batch.clone()));
        assert_eq!(
            queue.remember_commands(0),
            Some(vec![
                Command::AddSessionShellRules(vec![rule("cargo publish *")]),
                Command::SessionCommand {
                    session_id: child,
                    command: Box::new(Command::ToolApproval {
                        tool_item_id: call_id,
                        approved: true,
                    }),
                },
            ])
        );

        // The root's own approval is scoped to the root the same way.
        let root = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.upsert(ApprovalOwner::Root(root), Some(batch.clone()));
        let commands = queue.remember_commands(0).unwrap();
        assert!(matches!(commands[0], Command::AddSessionShellRules(_)));
        assert!(matches!(
            &commands[1],
            Command::SessionCommand { session_id, .. } if *session_id == root
        ));

        // Before any root session exists the batch is detached, so both are unscoped.
        let mut queue = ApprovalQueue::default();
        queue.upsert(ApprovalOwner::Detached, Some(batch));
        assert_eq!(
            queue.remember_commands(0).unwrap()[1],
            Command::ToolApproval {
                tool_item_id: call_id,
                approved: true,
            }
        );
    }

    #[test]
    fn remember_is_unavailable_without_usable_proposals_or_once_decided() {
        let owner = ApprovalOwner::Root(uuid::Uuid::new_v4());
        for details in [
            serde_json::json!({}),
            serde_json::json!({"propose_rules": []}),
            serde_json::json!({"propose_rules": "cargo *"}),
            serde_json::json!({"propose_rules": [1]}),
            serde_json::json!({"propose_rules": ["cargo * test"]}),
            serde_json::json!({"propose_rules": ["cargo test *", ""]}),
        ] {
            let mut queue = ApprovalQueue::default();
            queue.upsert(
                owner,
                Some(proposing(
                    uuid::Uuid::new_v4(),
                    details.clone(),
                    ApprovalDecision::Awaiting,
                )),
            );
            assert_eq!(queue.remember_commands(0), None, "{details}");
            assert_eq!(
                queue.proposals(),
                [Vec::<PermissionRule>::new()],
                "{details}"
            );
        }

        let mut queue = ApprovalQueue::default();
        queue.upsert(
            owner,
            Some(proposing(
                uuid::Uuid::new_v4(),
                serde_json::json!({"propose_rules": ["ls *"]}),
                ApprovalDecision::Approved,
            )),
        );
        assert_eq!(queue.remember_commands(0), None, "an already decided call");
        assert_eq!(queue.remember_commands(5), None, "no such call");
    }

    #[test]
    fn proposals_are_parsed_once_per_call_on_receipt() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(proposing(
                uuid::Uuid::new_v4(),
                serde_json::json!({"propose_rules": ["make  build", "just *"]}),
                ApprovalDecision::Awaiting,
            )),
        );
        assert_eq!(
            queue.proposals(),
            [vec![rule("make build"), rule("just *")]]
        );
    }

    #[test]
    fn non_empty_batch_rejects_empty_calls() {
        assert!(NonEmptyBatch::new(ApprovalBatch { calls: Vec::new() }).is_none());
    }

    #[test]
    fn upsert_new_owner_while_idle_becomes_active() {
        let mut queue = ApprovalQueue::default();
        let owner = ApprovalOwner::Root(uuid::Uuid::new_v4());

        let transition = queue.upsert(owner, Some(awaiting_batch()));

        assert_eq!(
            transition,
            Transition {
                owner_changed: true,
                became_active: true,
            }
        );
        assert!(queue.is_active());
        assert_eq!(queue.owner(), Some(owner));
    }

    #[test]
    fn upsert_same_owner_new_batch_while_active_stays_active_without_owner_change() {
        let mut queue = ApprovalQueue::default();
        let owner = ApprovalOwner::Child(uuid::Uuid::new_v4());
        queue.upsert(owner, Some(awaiting_batch()));
        queue.set_confirmed(true);

        let transition = queue.upsert(owner, Some(decided_batch()));

        assert_eq!(
            transition,
            Transition {
                owner_changed: false,
                became_active: false,
            }
        );
        assert_eq!(queue.owner(), Some(owner));
        // No `Awaiting` call remains, so the in-place update must not have
        // reset `confirmed` (only a batch that still has an `Awaiting` call
        // does that).
        assert!(queue.confirmed());
    }

    #[test]
    fn upsert_same_owner_batch_with_awaiting_resets_confirmed() {
        let mut queue = ApprovalQueue::default();
        let owner = ApprovalOwner::Child(uuid::Uuid::new_v4());
        queue.upsert(owner, Some(decided_batch()));
        queue.set_confirmed(true);

        queue.upsert(owner, Some(awaiting_batch()));

        assert!(!queue.confirmed());
    }

    #[test]
    fn upsert_different_owner_while_active_waits_behind_it() {
        let mut queue = ApprovalQueue::default();
        let first = ApprovalOwner::Child(uuid::Uuid::new_v4());
        let second = ApprovalOwner::Root(uuid::Uuid::new_v4());
        queue.upsert(first, Some(awaiting_batch()));

        let transition = queue.upsert(second, Some(awaiting_batch()));

        assert_eq!(
            transition,
            Transition {
                owner_changed: false,
                became_active: false,
            }
        );
        assert_eq!(
            queue.owner(),
            Some(first),
            "the active owner must not change"
        );
    }

    #[test]
    fn upsert_clearing_active_owner_promotes_the_next_waiting_owner() {
        let mut queue = ApprovalQueue::default();
        let first = ApprovalOwner::Child(uuid::Uuid::new_v4());
        let second = ApprovalOwner::Root(uuid::Uuid::new_v4());
        queue.upsert(first, Some(awaiting_batch()));
        queue.upsert(second, Some(awaiting_batch()));
        queue.set_confirmed(true);

        let transition = queue.upsert(first, None);

        assert_eq!(
            transition,
            Transition {
                owner_changed: true,
                became_active: false,
            }
        );
        assert_eq!(queue.owner(), Some(second));
        // A freshly promoted entry starts unconfirmed.
        assert!(!queue.confirmed());
    }

    #[test]
    fn upsert_clearing_the_last_owner_goes_idle() {
        let mut queue = ApprovalQueue::default();
        let owner = ApprovalOwner::Root(uuid::Uuid::new_v4());
        queue.upsert(owner, Some(awaiting_batch()));

        let transition = queue.upsert(owner, None);

        assert_eq!(
            transition,
            Transition {
                owner_changed: true,
                became_active: false,
            }
        );
        assert!(!queue.is_active());
    }

    #[test]
    fn upsert_clearing_a_waiting_owner_does_not_disturb_the_active_one() {
        let mut queue = ApprovalQueue::default();
        let first = ApprovalOwner::Child(uuid::Uuid::new_v4());
        let second = ApprovalOwner::Child(uuid::Uuid::new_v4());
        queue.upsert(first, Some(awaiting_batch()));
        queue.upsert(second, Some(awaiting_batch()));

        let transition = queue.upsert(second, None);

        assert_eq!(
            transition,
            Transition {
                owner_changed: false,
                became_active: false,
            }
        );
        assert_eq!(queue.owner(), Some(first));
    }

    #[test]
    fn upsert_real_owner_takes_over_a_detached_active_entry_outright() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(ApprovalOwner::Detached, Some(awaiting_batch()));
        let root = ApprovalOwner::Root(uuid::Uuid::new_v4());

        let transition = queue.upsert(root, Some(decided_batch()));

        assert_eq!(
            transition,
            Transition {
                owner_changed: true,
                // It was already active (via `Detached`); taking over is
                // not an idle-to-active transition.
                became_active: false,
            }
        );
        assert_eq!(queue.owner(), Some(root));
        assert!(
            queue.waiting.is_empty(),
            "must not be deferred behind Detached"
        );
    }

    #[test]
    fn command_for_awaiting_call_scopes_to_owner() {
        let mut queue = ApprovalQueue::default();
        let session_id = uuid::Uuid::new_v4();
        let call_id = uuid::Uuid::new_v4();
        queue.upsert(
            ApprovalOwner::Child(session_id),
            NonEmptyBatch::new(ApprovalBatch {
                calls: vec![item(call_id, ApprovalDecision::Awaiting)],
            }),
        );

        assert_eq!(
            queue.command_for(0, ApprovalDecision::Approved),
            Some(Command::SessionCommand {
                session_id,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: call_id,
                    approved: true,
                }),
            })
        );
        assert_eq!(
            queue.command_for(0, ApprovalDecision::Denied),
            Some(Command::SessionCommand {
                session_id,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: call_id,
                    approved: false,
                }),
            })
        );
    }

    #[test]
    fn command_for_already_decided_call_is_none() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(decided_batch()),
        );

        assert_eq!(queue.command_for(0, ApprovalDecision::Approved), None);
    }

    #[test]
    fn command_for_awaiting_decision_is_none() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(awaiting_batch()),
        );

        assert_eq!(queue.command_for(0, ApprovalDecision::Awaiting), None);
    }

    #[test]
    fn command_for_missing_index_is_none() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(awaiting_batch()),
        );

        assert_eq!(queue.command_for(5, ApprovalDecision::Approved), None);
    }

    #[test]
    fn confirm_command_scopes_execute_approved_tools_when_fully_decided() {
        let mut queue = ApprovalQueue::default();
        let session_id = uuid::Uuid::new_v4();
        queue.upsert(ApprovalOwner::Child(session_id), Some(decided_batch()));

        assert_eq!(
            queue.confirm_command(),
            Some(Command::SessionCommand {
                session_id,
                command: Box::new(Command::ExecuteApprovedTools),
            })
        );
    }

    #[test]
    fn confirm_command_is_none_while_a_call_is_awaiting() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(awaiting_batch()),
        );

        assert_eq!(queue.confirm_command(), None);
    }

    #[test]
    fn confirm_command_is_none_once_already_confirmed() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(
            ApprovalOwner::Root(uuid::Uuid::new_v4()),
            Some(decided_batch()),
        );
        queue.set_confirmed(true);

        assert_eq!(queue.confirm_command(), None);
    }

    #[test]
    fn confirm_command_is_none_while_idle() {
        assert_eq!(ApprovalQueue::default().confirm_command(), None);
    }

    #[test]
    fn interrupt_action_is_none_while_idle() {
        assert_eq!(
            ApprovalQueue::default().interrupt_action(),
            InterruptAction::None
        );
    }

    #[test]
    fn interrupt_action_is_none_for_a_detached_batch() {
        let mut queue = ApprovalQueue::default();
        queue.upsert(ApprovalOwner::Detached, Some(awaiting_batch()));

        assert_eq!(queue.interrupt_action(), InterruptAction::None);
    }

    #[test]
    fn interrupt_action_cancels_the_root_owner_scoped() {
        let mut queue = ApprovalQueue::default();
        let root_id = uuid::Uuid::new_v4();
        queue.upsert(ApprovalOwner::Root(root_id), Some(awaiting_batch()));

        assert_eq!(
            queue.interrupt_action(),
            InterruptAction::Cancel(Command::SessionCommand {
                session_id: root_id,
                command: Box::new(Command::Cancel),
            })
        );
    }

    #[test]
    fn interrupt_action_denies_every_awaiting_call_for_a_child_owner() {
        let mut queue = ApprovalQueue::default();
        let session_id = uuid::Uuid::new_v4();
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        queue.upsert(
            ApprovalOwner::Child(session_id),
            NonEmptyBatch::new(ApprovalBatch {
                calls: vec![
                    item(first, ApprovalDecision::Awaiting),
                    item(second, ApprovalDecision::Approved),
                ],
            }),
        );

        assert_eq!(
            queue.interrupt_action(),
            InterruptAction::DenyAwaiting(vec![Command::SessionCommand {
                session_id,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: first,
                    approved: false,
                }),
            }])
        );
    }
}
