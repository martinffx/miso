//! The approval prompt currently shown to the user: which session owns it and the calls it
//! lists. Which prompt is shown, and in what order owners queue, is decided by
//! [`super::prompts`] from session snapshots; this module only holds the shown one and builds
//! the `Command`s its decisions require, without sending them. `Model` (`model.rs`) owns every
//! side effect that follows: mounting `tuirealm` app attributes, moving focus, requesting a
//! redraw, and sending a command over the agent channel.

use crate::agent::protocol::{Command, Decision};
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::ItemId;

use super::prompts::{ApprovalCall, ApprovalPrompt, Owner};
use super::types::Id;

/// The rules offered by "don't ask again" for one call: the shell tool's own offer, already
/// parsed, or nothing for any other tool.
fn proposals_for(call: &ApprovalCall) -> Vec<PermissionRule> {
    call.request
        .shell
        .as_ref()
        .map(|shell| shell.offer.clone())
        .unwrap_or_default()
}

/// The prompt shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Showing {
    owner: Owner,
    prompt: ApprovalPrompt,
    /// One entry per call, in order; empty when that call offers no "don't ask again".
    proposals: Vec<Vec<PermissionRule>>,
}

/// What changed as a result of [`ApprovalQueue::show`], so `Model` doesn't have to re-derive it
/// from before/after state itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Transition {
    /// The shown owner differs from before this call — covers idle-to-active, active-to-idle and
    /// active-to-a-different-owner. Drives resetting the `Approval` surface attribute.
    pub(super) owner_changed: bool,
    /// The queue went from idle to active in this call specifically. Drives resetting
    /// `todo_view` and capturing the focus to return to once the prompt goes away.
    pub(super) became_active: bool,
}

/// What `Ctrl-C`/`Esc` should do about the shown prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InterruptAction {
    /// Nothing is shown.
    None,
    /// The shown prompt is the root's own: interrupting stops the run.
    Cancel(Command),
    /// The shown prompt is a child's: deny every waiting call instead of cancelling the child.
    /// One command per call; each denial settles its call at once.
    DenyAwaiting(Vec<Command>),
}

#[derive(Debug, Default)]
pub(super) struct ApprovalQueue {
    showing: Option<Showing>,
    /// Where to send focus once the prompt goes away. Lives here rather than on `Showing`
    /// because it must survive the exact `show` call that removes the prompt: whoever calls
    /// [`ApprovalQueue::take_return_focus`] right after that call still needs to read it.
    return_focus: Option<Id>,
}

impl ApprovalQueue {
    /// Drops the shown prompt and the return focus, e.g. on `/clear`.
    pub(super) fn clear(&mut self) {
        self.showing = None;
        self.return_focus = None;
    }

    pub(super) fn is_active(&self) -> bool {
        self.showing.is_some()
    }

    #[cfg(test)]
    pub(super) fn calls(&self) -> &[ApprovalCall] {
        self.showing
            .as_ref()
            .map_or(&[], |showing| &showing.prompt.calls)
    }

    pub(super) fn owner(&self) -> Option<Owner> {
        self.showing.as_ref().map(|showing| showing.owner)
    }

    /// The rules each call of the shown prompt offers for "don't ask again", by call index.
    pub(super) fn proposals(&self) -> &[Vec<PermissionRule>] {
        self.showing
            .as_ref()
            .map_or(&[], |showing| &showing.proposals)
    }

    pub(super) fn prompt(&self) -> Option<&ApprovalPrompt> {
        self.showing.as_ref().map(|showing| &showing.prompt)
    }

    pub(super) fn set_return_focus(&mut self, id: Option<Id>) {
        self.return_focus = id;
    }

    pub(super) fn take_return_focus(&mut self) -> Option<Id> {
        self.return_focus.take()
    }

    /// Replaces the shown prompt (`None` hides it) and reports what changed.
    pub(super) fn show(&mut self, next: Option<(Owner, ApprovalPrompt)>) -> Transition {
        let was_active = self.is_active();
        let previous_owner = self.owner();
        self.showing = next.map(|(owner, prompt)| Showing {
            owner,
            proposals: prompt.calls.iter().map(proposals_for).collect(),
            prompt,
        });
        Transition {
            owner_changed: previous_owner != self.owner(),
            became_active: !was_active && self.is_active(),
        }
    }

    /// Wraps `command` for the shown owner so it reaches that session's loop.
    fn scope(&self, command: Command) -> Command {
        match self.owner() {
            Some(Owner::Root(session_id)) | Some(Owner::Child(session_id)) => {
                Command::SessionCommand {
                    session_id,
                    command: Box::new(command),
                }
            }
            None => command,
        }
    }

    fn call(&self, id: ItemId) -> Option<(usize, &ApprovalCall)> {
        self.showing
            .as_ref()?
            .prompt
            .calls
            .iter()
            .enumerate()
            .find(|(_, call)| call.tool_item_id == id)
    }

    /// The scoped command to approve or deny call `id`, or `None` if it is not shown.
    pub(super) fn command_for(&self, id: ItemId, approved: bool) -> Option<Command> {
        let (_, call) = self.call(id)?;
        let decision = if approved {
            Decision::Approve { note: None }
        } else {
            Decision::Deny { note: None }
        };
        Some(self.scope(Command::ToolApproval {
            tool_item_id: call.tool_item_id,
            decision,
        }))
    }

    /// The commands for "approve and don't ask again" on call `id`, in the order they must be
    /// sent: the unscoped rule add (only the root Session stores rules, whichever agent is
    /// being asked), then the ordinary owner-scoped approval, so a child's approval still
    /// reaches the child. `None` when the call offers no rules or is not shown.
    pub(super) fn remember_commands(&self, id: ItemId) -> Option<Vec<Command>> {
        let (index, call) = self.call(id)?;
        let rules = self.proposals().get(index)?;
        if rules.is_empty() {
            return None;
        }
        Some(vec![
            Command::AddSessionShellRules(rules.clone()),
            self.scope(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                decision: Decision::Approve { note: None },
            }),
        ])
    }

    /// See [`InterruptAction`].
    pub(super) fn interrupt_action(&self) -> InterruptAction {
        let Some(showing) = self.showing.as_ref() else {
            return InterruptAction::None;
        };
        match showing.owner {
            Owner::Root(_) => InterruptAction::Cancel(self.scope(Command::Cancel)),
            Owner::Child(_) => InterruptAction::DenyAwaiting(
                showing
                    .prompt
                    .calls
                    .iter()
                    .map(|call| {
                        self.scope(Command::ToolApproval {
                            tool_item_id: call.tool_item_id,
                            decision: Decision::Deny { note: None },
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

    fn item(id: ItemId) -> ApprovalCall {
        ApprovalCall {
            tool_item_id: id,
            name: "shell".into(),
            request: crate::tool::ToolApproval {
                shell: None,
                title: "t".into(),
                details: serde_json::json!({}),
            },
        }
    }

    fn prompt() -> ApprovalPrompt {
        ApprovalPrompt {
            calls: vec![item(uuid::Uuid::new_v4())],
        }
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    /// A shell call offering `offer`, or a call with no shell approval at all for `None`.
    fn proposing(id: ItemId, offer: Option<&[&str]>) -> ApprovalPrompt {
        let mut call = item(id);
        call.request.shell = offer.map(|offer| crate::tool::ShellApproval {
            command: "cmd".into(),
            offer: offer.iter().map(|text| rule(text)).collect(),
        });
        ApprovalPrompt { calls: vec![call] }
    }

    #[test]
    fn showing_a_prompt_while_idle_becomes_active() {
        let mut queue = ApprovalQueue::default();
        let owner = Owner::Root(uuid::Uuid::new_v4());

        let transition = queue.show(Some((owner, prompt())));

        assert!(transition.owner_changed);
        assert!(transition.became_active);
        assert_eq!(queue.owner(), Some(owner));
        assert_eq!(queue.calls().len(), 1);
    }

    #[test]
    fn showing_a_new_prompt_for_the_same_owner_is_not_an_owner_change() {
        let mut queue = ApprovalQueue::default();
        let owner = Owner::Root(uuid::Uuid::new_v4());
        queue.show(Some((owner, prompt())));

        let transition = queue.show(Some((owner, prompt())));

        assert!(!transition.owner_changed);
        assert!(!transition.became_active);
    }

    #[test]
    fn showing_a_different_owner_changes_owner_without_becoming_active() {
        let mut queue = ApprovalQueue::default();
        queue.show(Some((Owner::Root(uuid::Uuid::new_v4()), prompt())));

        let transition = queue.show(Some((Owner::Child(uuid::Uuid::new_v4()), prompt())));

        assert!(transition.owner_changed);
        assert!(!transition.became_active);
    }

    #[test]
    fn hiding_the_prompt_goes_idle_and_keeps_the_return_focus_readable() {
        let mut queue = ApprovalQueue::default();
        queue.show(Some((Owner::Root(uuid::Uuid::new_v4()), prompt())));
        queue.set_return_focus(Some(Id::Composer));

        let transition = queue.show(None);

        assert!(transition.owner_changed);
        assert!(!queue.is_active());
        assert_eq!(queue.take_return_focus(), Some(Id::Composer));
        assert_eq!(queue.take_return_focus(), None);
    }

    #[test]
    fn command_for_a_shown_call_scopes_to_the_owner() {
        let id = uuid::Uuid::new_v4();
        let owner = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.show(Some((
            Owner::Child(owner),
            ApprovalPrompt {
                calls: vec![item(id)],
            },
        )));

        assert_eq!(
            queue.command_for(id, false),
            Some(Command::SessionCommand {
                session_id: owner,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: id,
                    decision: Decision::Deny { note: None },
                }),
            })
        );
    }

    #[test]
    fn command_for_a_call_that_is_not_shown_is_none() {
        let mut queue = ApprovalQueue::default();
        assert_eq!(queue.command_for(uuid::Uuid::new_v4(), true), None);
        queue.show(Some((Owner::Root(uuid::Uuid::new_v4()), prompt())));
        assert_eq!(queue.command_for(uuid::Uuid::new_v4(), true), None);
    }

    #[test]
    fn remember_sends_add_rules_then_owner_scoped_approval() {
        let call_id = uuid::Uuid::new_v4();
        let offered = proposing(call_id, Some(&["cargo publish *"]));

        // A child's approval: the rules go to the root unscoped, the approval to the child.
        let child = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.show(Some((Owner::Child(child), offered.clone())));
        assert_eq!(
            queue.remember_commands(call_id),
            Some(vec![
                Command::AddSessionShellRules(vec![rule("cargo publish *")]),
                Command::SessionCommand {
                    session_id: child,
                    command: Box::new(Command::ToolApproval {
                        tool_item_id: call_id,
                        decision: Decision::Approve { note: None },
                    }),
                },
            ])
        );

        // The root's own approval is scoped to the root the same way.
        let root = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.show(Some((Owner::Root(root), offered)));
        let commands = queue.remember_commands(call_id).unwrap();
        assert!(matches!(commands[0], Command::AddSessionShellRules(_)));
        assert!(matches!(
            &commands[1],
            Command::SessionCommand { session_id, .. } if *session_id == root
        ));
    }

    #[test]
    fn remember_is_unavailable_without_usable_proposals_or_for_an_unknown_call() {
        let owner = Owner::Root(uuid::Uuid::new_v4());
        for offer in [None, Some(&[][..])] {
            let id = uuid::Uuid::new_v4();
            let mut queue = ApprovalQueue::default();
            queue.show(Some((owner, proposing(id, offer))));
            assert_eq!(queue.remember_commands(id), None, "{offer:?}");
            assert_eq!(
                queue.proposals(),
                [Vec::<PermissionRule>::new()],
                "{offer:?}"
            );
        }

        let mut queue = ApprovalQueue::default();
        queue.show(Some((
            owner,
            proposing(uuid::Uuid::new_v4(), Some(&["ls *"])),
        )));
        assert_eq!(queue.remember_commands(uuid::Uuid::new_v4()), None);
    }

    #[test]
    fn proposals_are_the_calls_typed_offer() {
        let mut queue = ApprovalQueue::default();
        queue.show(Some((
            Owner::Root(uuid::Uuid::new_v4()),
            proposing(uuid::Uuid::new_v4(), Some(&["git status *", "git *"])),
        )));
        assert_eq!(
            queue.proposals(),
            [vec![rule("git status *"), rule("git *")]]
        );
    }

    #[test]
    fn interrupt_action_is_none_while_idle() {
        assert_eq!(
            ApprovalQueue::default().interrupt_action(),
            InterruptAction::None
        );
    }

    #[test]
    fn interrupt_action_cancels_the_root_owner_scoped() {
        let root = uuid::Uuid::new_v4();
        let mut queue = ApprovalQueue::default();
        queue.show(Some((Owner::Root(root), prompt())));

        assert_eq!(
            queue.interrupt_action(),
            InterruptAction::Cancel(Command::SessionCommand {
                session_id: root,
                command: Box::new(Command::Cancel),
            })
        );
    }

    #[test]
    fn interrupt_action_denies_every_waiting_call_for_a_child_owner() {
        let child = uuid::Uuid::new_v4();
        let ids = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
        let mut queue = ApprovalQueue::default();
        queue.show(Some((
            Owner::Child(child),
            ApprovalPrompt {
                calls: ids.iter().map(|id| item(*id)).collect(),
            },
        )));

        let InterruptAction::DenyAwaiting(commands) = queue.interrupt_action() else {
            panic!("a child prompt denies its calls");
        };
        assert_eq!(
            commands,
            ids.iter()
                .map(|id| Command::SessionCommand {
                    session_id: child,
                    command: Box::new(Command::ToolApproval {
                        tool_item_id: *id,
                        decision: Decision::Deny { note: None },
                    }),
                })
                .collect::<Vec<_>>()
        );
    }
}
