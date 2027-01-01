//! Tool-call and question deciders. Each reads the Session and returns the Session Events that
//! make one change durable: an `ItemUpserted` for the tool item, led, for a call that is the
//! first the turn logs, by the turn header and the turn's earlier items. A refused change
//! returns an error and no events.
//!
//! A tool call is the first time its turn's items are logged (streaming text and reasoning are
//! `LiveDelta`s that nothing logs), so appending one logs every item of the turn since the last
//! logged tool, each after its predecessor, then the call itself. A turn leaving Streaming
//! (`assistant_deciders`) logs what remains.

use uuid::Uuid;

use super::assistant_deciders::header;
use super::decider::Decided;
use super::event::{SessionEvent, item_id};
use super::{
    Approver, AssistantTurn, AssistantTurnUpdateError, Item, ItemId, ReviewReason, Session,
    ToolItem, ToolItemOrigin, ToolItemStatus, ToolItemUpdateError, ToolKind, ToolLifecycle,
    UserMessage,
};

/// The event that upserts `tool` where it stands in `turn` (its predecessor is `after`).
fn upsert(turn: &AssistantTurn, tool: ToolItem) -> SessionEvent {
    let after = turn
        .items
        .iter()
        .position(|item| item_id(item) == tool.id)
        .and_then(|position| position.checked_sub(1))
        .map(|before| item_id(&turn.items[before]));
    SessionEvent::ItemUpserted {
        turn_id: turn.id,
        after,
        item: Box::new(Item::Tool(tool)),
    }
}

/// The tool of `turn` matching `pred`, changed by `plan` and upserted. Nothing is decided when
/// `turn` is absent, the tool is unknown or `plan` refuses.
fn change_tool(
    turn: Option<&AssistantTurn>,
    pred: impl Fn(&ToolItem) -> bool,
    plan: impl FnOnce(&ToolItem) -> Result<ToolItem, ToolItemUpdateError>,
) -> Result<Decided<ItemId>, ToolItemUpdateError> {
    let turn = turn.ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
    let tool = turn
        .tool(pred)
        .ok_or(ToolItemUpdateError::UnknownToolItem)?;
    let id = tool.id;
    let changed = plan(tool)?;
    Ok(Decided::new(id, vec![upsert(turn, changed)]))
}

fn with_lifecycle(tool: &ToolItem, lifecycle: ToolLifecycle) -> ToolItem {
    let mut changed = tool.clone();
    changed.lifecycle = lifecycle;
    changed
}

impl Session {
    /// Appends a provider tool call, Pending, to the Streaming turn. A `call_id` names one tool
    /// interaction session-wide (including user-snapshot `call_miso_*` ids), so provider input
    /// that reuses one, or leaves an id empty, is refused.
    pub fn append_provider_tool_call(
        &self,
        provider_item_id: impl Into<String>,
        call_id: impl Into<String>,
        name: impl Into<String>,
        input: impl Into<String>,
    ) -> Result<Decided<ItemId>, AssistantTurnUpdateError> {
        let provider_item_id = provider_item_id.into();
        let call_id = call_id.into();
        let streaming = self
            .streaming_assistant_turn()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        if provider_item_id.is_empty()
            || call_id.is_empty()
            || self.has_tool_call_id(&call_id)
            || streaming.items.iter().any(|item| {
                matches!(&**item, Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id.as_str()) || tool.call_id() == call_id.as_str())
            })
        {
            return Err(AssistantTurnUpdateError::InvalidToolCall);
        }
        let id = Uuid::new_v4();
        let tool = ToolItem::new(
            id,
            ToolItemOrigin::provider(provider_item_id, call_id),
            name.into(),
            ToolLifecycle::pending(),
            input.into(),
            None,
        );
        Ok(Decided::new(id, logged_with(self, streaming, tool)))
    }

    /// Starts the open turn's provider tool.
    pub fn start_provider_tool_item(
        &self,
        tool_item_id: ItemId,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(tool_item_id, |tool| {
            Ok(with_lifecycle(tool, tool.lifecycle.started()?))
        })
    }

    /// Records the scheduler's gate request for the open turn's provider tool.
    pub fn prepare_provider_tool(
        &self,
        id: ItemId,
        request: crate::tool::GateRequest,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(id, |tool| {
            Ok(with_lifecycle(tool, tool.lifecycle.prepared(request)?))
        })
    }

    /// Approves the open turn's provider tool.
    pub fn approve_provider_tool(
        &self,
        id: ItemId,
        by: Approver,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(id, |tool| {
            Ok(with_lifecycle(tool, tool.lifecycle.approved(by)?))
        })
    }

    /// Moves a waiting provider tool call from `Manual` to `Reviewing`.
    pub fn begin_review(&self, id: ItemId) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(id, |tool| {
            Ok(with_lifecycle(tool, tool.lifecycle.begin_review()?))
        })
    }

    /// Escalates a `Reviewing` provider tool call to the user with `reason`.
    pub fn escalate_review(
        &self,
        id: ItemId,
        reason: ReviewReason,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(id, |tool| {
            Ok(with_lifecycle(
                tool,
                tool.lifecycle.escalate_review(reason)?,
            ))
        })
    }

    /// Settles the open turn's provider tool with `result` (completed, denied, cancelled, ...).
    pub fn settle_provider_tool(
        &self,
        id: ItemId,
        result: crate::tool::ToolResult,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        use crate::tool::ToolStatus;
        self.change_provider_tool(id, |tool| {
            if !tool.lifecycle.is_open() {
                return Err(ToolItemUpdateError::TerminalToolItem);
            }
            let allowed = match result.status() {
                ToolStatus::Completed | ToolStatus::Interrupted => {
                    tool.status() == ToolItemStatus::Running
                }
                ToolStatus::Denied => tool.status() == ToolItemStatus::AwaitingApproval,
                ToolStatus::Cancelled => tool.status() != ToolItemStatus::Running,
                ToolStatus::Failed => true,
            };
            if !allowed {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            let lifecycle = tool
                .lifecycle
                .settled(result)
                .map_err(|_| ToolItemUpdateError::InvalidToolStatus)?;
            let mut settled = tool.clone();
            settled.source_sha256 = lifecycle
                .result()
                .and_then(|result| result.output())
                .and_then(|output| output.source_sha256.clone());
            settled.lifecycle = lifecycle;
            Ok(settled)
        })
    }

    pub fn request_plan_review(
        &self,
        review: super::PlanReview,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        if self
            .pending_plan_review()
            .is_some_and(|r| r.tool_item_id != review.tool_item_id)
        {
            return Err(ToolItemUpdateError::InvalidToolStatus);
        }
        self.change_provider_tool(review.tool_item_id, |tool| {
            if tool.name() != "plan" {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            if tool.lifecycle.plan_review().is_none() {
                tool.lifecycle.asked()?;
            }
            Ok(with_lifecycle(
                tool,
                ToolLifecycle::Question(super::tool_lifecycle::QuestionLifecycle::PlanReview(
                    review,
                )),
            ))
        })
    }

    /// Records a completed `question` call as waiting for the user. A question never runs.
    pub fn ask_provider_question(&self, id: ItemId) -> Result<Decided<()>, ToolItemUpdateError> {
        self.change_provider_tool(id, |tool| {
            if tool.kind() != ToolKind::Question {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            Ok(with_lifecycle(tool, tool.lifecycle.asked()?))
        })
    }

    /// Replaces the input of the open turn's still-Pending tool named by `provider_item_id`.
    pub fn set_provider_tool_item_input_by_provider_item_id(
        &self,
        provider_item_id: &str,
        input: impl Into<String>,
    ) -> Result<Decided<ItemId>, ToolItemUpdateError> {
        change_tool(
            self.open_assistant_turn(),
            |tool| tool.provider_item_id() == Some(provider_item_id),
            |tool| match tool.status() {
                ToolItemStatus::Pending => {
                    let mut changed = tool.clone();
                    changed.set_input(input.into());
                    Ok(changed)
                }
                _ => Err(ToolItemUpdateError::InvalidToolStatus),
            },
        )
    }

    /// Settles the user's reply to a tool call of the AwaitingToolResponse turn.
    pub fn complete_tool_item(
        &self,
        tool_item_id: ItemId,
        message: UserMessage,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        let decided = change_tool(
            self.awaiting_assistant_turn(),
            |tool| tool.id == tool_item_id,
            |tool| {
                if tool.approval().is_some() {
                    return Err(ToolItemUpdateError::InvalidToolStatus);
                }
                // A provider call settles as `Completed` only after the scheduler has
                // resolved its canonical arguments; an unprepared one has none.
                if tool.origin.is_provider() && tool.canonical_arguments().is_none() {
                    return Err(ToolItemUpdateError::InvalidToolStatus);
                }
                match tool.status() {
                    ToolItemStatus::Completed
                    | ToolItemStatus::Failed
                    | ToolItemStatus::Cancelled
                    | ToolItemStatus::Denied
                    | ToolItemStatus::Interrupted => Err(ToolItemUpdateError::TerminalToolItem),
                    ToolItemStatus::Running => Err(ToolItemUpdateError::RunningToolItem),
                    ToolItemStatus::Approved => Err(ToolItemUpdateError::InvalidToolStatus),
                    ToolItemStatus::Pending | ToolItemStatus::AwaitingApproval => {
                        let settled = tool
                            .lifecycle
                            .settled(crate::tool::ToolResult::from_execution(
                                Ok(message.content.into()),
                                false,
                            ))
                            .map_err(|_| ToolItemUpdateError::InvalidToolStatus)?;
                        Ok(with_lifecycle(tool, settled))
                    }
                }
            },
        )?;
        Ok(decided.map(|_| ()))
    }

    /// Cancels every open tool of the open turn. `false`, with no events, when none is open.
    pub fn cancel_running_tool_items(&self) -> Decided<bool> {
        let cancelled = self.cancelled_tools(|tool| tool.lifecycle.is_open());
        Decided::new(!cancelled.is_empty(), cancelled)
    }

    /// Withdraws every question still waiting in the open turn, as an interrupt would.
    pub fn withdraw_asked_questions(&self) -> Decided<()> {
        Decided::new((), self.cancelled_tools(|tool| tool.lifecycle.is_asked()))
    }

    /// An upsert of each open-turn tool matching `pred`, cancelled.
    fn cancelled_tools(&self, pred: impl Fn(&ToolItem) -> bool) -> Vec<SessionEvent> {
        let Some(turn) = self.open_assistant_turn() else {
            return Vec::new();
        };
        turn.items
            .iter()
            .filter_map(|item| match &**item {
                Item::Tool(tool) if pred(tool) => {
                    let mut cancelled = tool.clone();
                    cancelled.cancel();
                    Some(upsert(turn, cancelled))
                }
                Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect()
    }

    fn change_provider_tool(
        &self,
        id: ItemId,
        plan: impl FnOnce(&ToolItem) -> Result<ToolItem, ToolItemUpdateError>,
    ) -> Result<Decided<()>, ToolItemUpdateError> {
        let decided = change_tool(
            self.open_assistant_turn(),
            |tool| tool.id == id && tool.origin.is_provider(),
            plan,
        )?;
        Ok(decided.map(|_| ()))
    }
}

impl<T> Decided<T> {
    fn map<U>(self, change: impl FnOnce(T) -> U) -> Decided<U> {
        Decided {
            value: change(self.value),
            events: self.events,
            accumulation: self.accumulation,
        }
    }
}

/// The events that log `tool` as the newest item of `turn`: the header when no tool has been
/// logged yet, each item since the last logged tool, then the tool, each after its predecessor.
fn logged_with(session: &Session, turn: &AssistantTurn, tool: ToolItem) -> Vec<SessionEvent> {
    let last_tool = turn.last_tool_position();
    let mut events = Vec::new();
    if last_tool.is_none() {
        events.push(header(session, turn));
    }
    let mut previous = last_tool.map(|position| item_id(&turn.items[position]));
    for item in turn
        .items
        .iter()
        .skip(last_tool.map_or(0, |position| position + 1))
    {
        events.push(SessionEvent::ItemUpserted {
            turn_id: turn.id,
            after: previous,
            item: Box::new((**item).clone()),
        });
        previous = Some(item_id(item));
    }
    events.push(SessionEvent::ItemUpserted {
        turn_id: turn.id,
        after: previous,
        item: Box::new(Item::Tool(tool)),
    });
    events
}
