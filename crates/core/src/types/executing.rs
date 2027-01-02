use super::{
    AssistantTurn, Item, ItemId, Session, ToolItemStatus, Turn, TurnStatus, UserTurnStatus,
};

impl Session {
    /// Whether a provider call has something to run on: a fresh assignment, a queued User Turn
    /// (Ready, or a Recorded User Shell Call) or child result with no turn open, or a continuation
    /// ready. A Recorded turn starts a call only when the loop's start latch was opened for it,
    /// which a User Shell Call that ran to its end does; a restart reads Ready turns only. An
    /// Approved Plan that did not reach the model is Recorded and never counts: it rides along
    /// with a Ready turn.
    pub fn can_start_provider_call(&self) -> bool {
        self.has_fresh_child_assignment()
            || ((self.has_ready_user_turn()
                || self.has_recorded_shell_call()
                || self.has_submitting_user_turn()
                || self.has_pending_child_results()
                || self.has_submitting_child_results())
                && !self.has_active_assistant_turn())
            || self.has_assistant_continuation_ready()
    }

    /// Whether this Session has work in progress that should not be cut off, which is what holds
    /// a root live with no Client attached. The root's loop evaluates it together with its own
    /// state (the start latch, the queued commands). Counted:
    /// - a User Turn that is Pending, Materializing or Submitting;
    /// - a Streaming Assistant Turn, or one awaiting its tool responses with no open call, or an
    ///   open call that is neither parked awaiting manual/escalated approval nor an asked question
    ///   (a call under automated `Reviewing` counts as executing);
    /// - a Delegated Result whose delivery is Submitting;
    /// - a Delegated Message still Sending.
    ///
    /// Subagents are not in it: the loop asks its `ChildFeeds` about them.
    ///
    /// Not counted: a Pending Delegated Result, because a delivery that fails before acceptance
    /// keeps it Pending with nothing to retry it; a Summary; a Ready User Turn, for the same
    /// reason; and a call parked on a manual/escalated approval or a question, since nothing
    /// proceeds until a Client answers.
    pub fn is_executing(&self) -> bool {
        let asked: std::collections::HashSet<ItemId> = self
            .asked_questions()
            .into_iter()
            .map(|(id, _)| id)
            .chain(self.plan_review().map(|r| r.tool_item_id))
            .collect();
        // The CLI stops at an approval. Children can still be working independently.
        let parked = !self.live.external_permissions().is_empty();
        self.turns.iter().any(|turn| match &**turn {
            Turn::User(user) => Self::being_accepted(user.status()),
            Turn::Assistant(assistant) => !parked && Self::assistant_executing(assistant, &asked),
            Turn::DelegatedMessage(message) => !message.is_settled(),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        }) || (!parked && self.has_submitting_child_results())
    }

    /// Whether this Subagent keeps its root open: its Assignment is unsettled, and it is not
    /// parked (with an open assistant turn and nothing in it executing).
    pub fn holds_root_open(&self) -> bool {
        self.delegation().is_some_and(|run| !run.is_settled())
            && (!self.has_active_assistant_turn() || self.is_executing())
    }

    /// Whether a restart would kill or lose something of this Session's own, its Subagents not
    /// included: a call that is running or under automated review, or a User Turn still being
    /// accepted, which a `!` command's is while it runs. Narrower than `is_executing`: a
    /// streaming answer goes on after a restart, and a question or plan review stays open though
    /// its call reads as Running. An ACP agent's turn cannot be continued, whatever it is doing.
    pub fn is_running_command(&self) -> bool {
        if !self.runtime().is_native() && self.has_active_assistant_turn() {
            return true;
        }
        self.turns.iter().any(|turn| match &**turn {
            Turn::User(user) => Self::being_accepted(user.status()),
            Turn::Assistant(assistant) => assistant.items().iter().any(|item| match &**item {
                Item::Tool(tool) => {
                    tool.is_reviewing()
                        || (tool.status() == ToolItemStatus::Running && !tool.lifecycle.is_asked())
                }
                Item::External(_) | Item::Response(_) | Item::Reasoning(_) => false,
            }),
            Turn::DelegatedMessage(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        })
    }

    fn being_accepted(status: UserTurnStatus) -> bool {
        matches!(
            status,
            UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Submitting
        )
    }

    fn assistant_executing(
        turn: &AssistantTurn,
        asked: &std::collections::HashSet<ItemId>,
    ) -> bool {
        match turn.status() {
            TurnStatus::Streaming => true,
            TurnStatus::AwaitingToolResponse => {
                let mut open = turn
                    .items()
                    .iter()
                    .filter_map(|item| match &**item {
                        Item::Tool(tool) if tool.status().is_open() => Some(tool),
                        Item::External(_)
                        | Item::Tool(_)
                        | Item::Response(_)
                        | Item::Reasoning(_) => None,
                    })
                    .peekable();
                // No open call: every result is in and the continuation is next.
                open.peek().is_none()
                    || open.any(|tool| {
                        (tool.status() != ToolItemStatus::AwaitingApproval || tool.is_reviewing())
                            && !asked.contains(&tool.id())
                    })
            }
            TurnStatus::Finalized | TurnStatus::Interrupted => false,
        }
    }
}
