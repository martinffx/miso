//! Assistant-turn deciders and deltas. Streaming text and reasoning are `LiveDelta`s, built here
//! with minted ids and times and folded by `Session::stream`; they are never logged. A turn that
//! leaves Streaming (await tool response, finalize, interrupt) is a decider: it upserts the turn
//! header and each non-tool item with the item before it as `after`, so replay keeps the order.

use std::sync::Arc;
use std::time::SystemTime;

use chrono::Utc;
use uuid::Uuid;

use super::decider::Decided;
use super::event::{LiveDelta, SessionEvent, item_id};
use super::{
    AssistantTurn, AssistantTurnStatus, AssistantTurnUpdateError, InterruptCause, Item, ItemId,
    ReasoningItemStatus, Session, TurnHeader, end_time_after,
};

impl Session {
    /// Starts a Streaming assistant turn. A session holds at most one active assistant turn, so
    /// this refuses while one is Streaming or AwaitingToolResponse.
    pub fn start_assistant_turn(&self) -> Result<LiveDelta, AssistantTurnUpdateError> {
        if self.has_active_assistant_turn() {
            return Err(AssistantTurnUpdateError::AssistantTurnActive);
        }
        Ok(LiveDelta::AssistantTurnStarted {
            turn_id: Uuid::new_v4(),
            started_at: Utc::now(),
        })
    }

    /// Extends the Streaming turn's last response, or opens a new one. `None` for empty text or
    /// when no turn is Streaming.
    pub fn response_text_delta(&self, text: &str) -> Option<LiveDelta> {
        if text.is_empty() {
            return None;
        }
        let item_id = match self.streaming_assistant_turn()?.items.back().map(|i| &**i) {
            Some(Item::Response(response)) => response.id,
            Some(Item::External(_) | Item::Reasoning(_) | Item::Tool(_)) | None => Uuid::new_v4(),
        };
        Some(LiveDelta::TextChunk {
            item_id,
            text: text.to_string(),
        })
    }

    /// Extends the Running reasoning item of `provider_id`, else the last item when it is a
    /// Running reasoning, else opens a new one. An empty delta onto an existing item of this
    /// provider changes nothing, so it is `None`.
    pub fn reasoning_summary_delta(
        &self,
        provider_id: Option<String>,
        text: &str,
    ) -> Option<LiveDelta> {
        let turn = self.streaming_assistant_turn()?;
        let existing = running_reasoning_of(turn, &provider_id);
        if existing.is_some() && text.is_empty() {
            return None;
        }
        let item_id = existing
            .or_else(|| match turn.items.back().map(|i| &**i) {
                Some(Item::Reasoning(r)) if r.status == ReasoningItemStatus::Running => Some(r.id),
                Some(
                    Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_),
                )
                | None => None,
            })
            .unwrap_or_else(Uuid::new_v4);
        Some(LiveDelta::ReasoningChunk {
            item_id,
            provider_id,
            text: text.to_string(),
            started_at: SystemTime::now(),
        })
    }

    /// Opens an empty Running reasoning item unless one of `provider_id` is already running.
    pub fn start_reasoning_delta(&self, provider_id: Option<String>) -> Option<LiveDelta> {
        let turn = self.streaming_assistant_turn()?;
        if running_reasoning_of(turn, &provider_id).is_some() {
            return None;
        }
        Some(LiveDelta::ReasoningChunk {
            item_id: Uuid::new_v4(),
            provider_id,
            text: String::new(),
            started_at: SystemTime::now(),
        })
    }

    /// Completes the Running reasoning item of `provider_id`, else the latest Running one, else
    /// adds a completed item. Carries the model's provider tag and the end time.
    pub fn complete_reasoning_delta(
        &self,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    ) -> Option<LiveDelta> {
        let turn = self.streaming_assistant_turn()?;
        let item_id = running_reasoning_of(turn, &provider_id)
            .or_else(|| {
                turn.items.iter().rev().find_map(|item| match &**item {
                    Item::Reasoning(r) if r.status == ReasoningItemStatus::Running => Some(r.id),
                    Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => {
                        None
                    }
                })
            })
            .unwrap_or_else(Uuid::new_v4);
        let now = SystemTime::now();
        Some(LiveDelta::ReasoningCompleted {
            item_id,
            provider_id,
            summaries,
            content,
            encrypted_content,
            provider: self.settings.model.provider(),
            started_at: now,
            ended_at: now,
        })
    }

    /// The durable half of a reasoning delta: an `ItemUpserted` of the reasoning item it changes
    /// when that item sits before the turn's last tool item, so a tool call already logged it
    /// and the log would otherwise keep its old state. `None` for any other delta, and for an
    /// item no tool call has logged (leaving Streaming logs it).
    pub fn logged_reasoning_change(&self, delta: &LiveDelta) -> Option<SessionEvent> {
        let (LiveDelta::ReasoningChunk { item_id: id, .. }
        | LiveDelta::ReasoningCompleted { item_id: id, .. }) = delta
        else {
            return None;
        };
        let turn = self.streaming_assistant_turn()?;
        let position = turn.items.iter().position(|item| item_id(item) == *id)?;
        let last_tool = turn.last_tool_position()?;
        if position > last_tool {
            return None;
        }
        let changed = self.stream(delta).ok()?;
        let item = changed
            .streaming_assistant_turn()?
            .items
            .get(position)?
            .clone();
        Some(SessionEvent::ItemUpserted {
            turn_id: turn.id,
            after: position
                .checked_sub(1)
                .map(|before| item_id(&turn.items[before])),
            item: Box::new((*item).clone()),
        })
    }

    /// Moves the Streaming turn to AwaitingToolResponse. `false` when no turn is Streaming.
    pub fn await_tool_response(&self) -> Decided<bool> {
        let Some(turn) = self.streaming_assistant_turn() else {
            return Decided::new(false, Vec::new());
        };
        let mut after = turn.clone();
        after.status = AssistantTurnStatus::AwaitingToolResponse;
        leaving(self, turn, after, true)
    }

    /// Moves the AwaitingToolResponse turn back to Streaming. `false` when none is waiting.
    pub fn resume_assistant_continuation(&self) -> Decided<bool> {
        let Some(turn) = self.awaiting_assistant_turn() else {
            return Decided::new(false, Vec::new());
        };
        let mut after = turn.clone();
        after.status = AssistantTurnStatus::Streaming;
        Decided {
            value: true,
            events: vec![header(self, &after)],
            accumulation: None,
        }
    }

    /// Ends the Streaming turn, settling every open tool and reasoning item.
    pub fn finalize_assistant_turn(&self) -> Result<Decided<()>, AssistantTurnUpdateError> {
        let turn = self
            .streaming_assistant_turn()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let mut after = turn.clone();
        after.settle_open_items();
        after.status = AssistantTurnStatus::Finalized {
            ended_at: end_time_after(after.started_at),
        };
        Ok(leaving(self, turn, after, ()))
    }

    /// Interrupts the open assistant turn, settling every open tool and reasoning item so a
    /// terminal turn never holds one. Nothing changes when no turn is open.
    pub fn interrupt_assistant_turn(&self, cause: InterruptCause) -> Decided<()> {
        let Some(turn) = self.open_assistant_turn() else {
            return Decided::new((), Vec::new());
        };
        let mut after = turn.clone();
        after.settle_open_items();
        after.status = AssistantTurnStatus::Interrupted {
            ended_at: end_time_after(after.started_at),
            cause,
        };
        leaving(self, turn, after, ())
    }
}

fn running_reasoning_of(turn: &AssistantTurn, provider_id: &Option<String>) -> Option<ItemId> {
    turn.items.iter().rev().find_map(|item| match &**item {
        Item::Reasoning(r)
            if r.status == ReasoningItemStatus::Running && r.provider_id == *provider_id =>
        {
            Some(r.id)
        }
        Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
    })
}

/// The turn header: its id, start and status, without its items, placed after the nearest turn
/// of `session` that is already logged.
pub(super) fn header(session: &Session, turn: &AssistantTurn) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(turn),
        after: session.logged_predecessor(Some(turn.id)),
    }
}

/// The events for a turn leaving Streaming: its header, then each item that is not yet logged,
/// in order, each after its predecessor. A tool call's decider logs the call together with every
/// earlier item of the turn, so what is unlogged is the tail after the last tool, plus any item
/// that settling changed (a tool cancelled, a reasoning completed). A CLI may revise an
/// earlier activity while a later tool runs. Persist its final version as well.
pub(super) fn leaving<T>(
    session: &Session,
    before: &AssistantTurn,
    after: AssistantTurn,
    value: T,
) -> Decided<T> {
    let mut events = vec![header(session, &after)];
    let tail_starts = after
        .last_tool_position()
        .map_or(0, |last_tool| last_tool + 1);
    let mut previous = None;
    for (index, item) in after.items.iter().enumerate() {
        let settled = !before
            .items
            .get(index)
            .is_some_and(|held| Arc::ptr_eq(held, item));
        let unlogged = settled
            || match &**item {
                Item::Tool(_) => false,
                Item::External(_) => true,
                Item::Reasoning(_) | Item::Response(_) => index >= tail_starts,
            };
        if unlogged {
            events.push(SessionEvent::ItemUpserted {
                turn_id: after.id,
                after: previous,
                item: Box::new((**item).clone()),
            });
        }
        previous = Some(item_id(item));
    }
    Decided {
        value,
        events,
        accumulation: None,
    }
}
