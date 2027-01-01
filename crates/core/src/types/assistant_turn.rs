use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::SystemTime;
#[cfg(any(test, feature = "test-support"))]
use uuid::Uuid;

use super::Text;
use super::tool_item::ToolItem;
use super::{ItemId, TurnId};
use crate::config::ProviderId;

/// An assistant turn's lifecycle state, replacing a `status: TurnStatus`
/// field plus an independently-optional `ended_at: Option<DateTime<Utc>>`
/// field whose agreement ("terminal status iff ended_at set") was kept only
/// by `Session::validate()` (miso-0ff.21). The terminal variants now carry
/// their `ended_at` directly, so the two can no longer drift out of sync —
/// there is no separate field to drift from. Serialized externally tagged
/// (`"Streaming"` or `{"Finalized":{"ended_at":..}}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssistantTurnStatus {
    Streaming,
    AwaitingToolResponse,
    Finalized {
        ended_at: DateTime<Utc>,
    },
    Interrupted {
        ended_at: DateTime<Utc>,
        /// Absent in a Session Log written before causes were recorded, and for a user stop.
        #[serde(default, skip_serializing_if = "InterruptCause::is_user_stop")]
        cause: InterruptCause,
    },
}

impl InterruptCause {
    fn is_user_stop(&self) -> bool {
        *self == Self::UserStop
    }
}

/// Why an Assistant Turn ended Interrupted. Only a provider failure leaves no note of cut-off work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InterruptCause {
    /// The user cancelled.
    #[default]
    UserStop,
    /// Queued steering ended the turn: at a tool boundary, or at once when the user sent it
    /// early, which stops the work in flight.
    Steering,
    /// The provider call failed after acceptance, or a response overflowed its tool call limit.
    ProviderFailure,
    /// The Daemon stopped or restarted with the turn open (every stop is treated as a crash).
    Restart,
}

impl AssistantTurnStatus {
    /// The wire/public status tag, derived from the variant rather than
    /// stored redundantly alongside it.
    pub(super) fn tag(&self) -> TurnStatus {
        match self {
            Self::Streaming => TurnStatus::Streaming,
            Self::AwaitingToolResponse => TurnStatus::AwaitingToolResponse,
            Self::Finalized { .. } => TurnStatus::Finalized,
            Self::Interrupted { .. } => TurnStatus::Interrupted,
        }
    }

    pub(super) fn ended_at(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::Finalized { ended_at } | Self::Interrupted { ended_at, .. } => Some(*ended_at),
            Self::Streaming | Self::AwaitingToolResponse => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantTurn {
    pub(super) id: TurnId,
    pub(super) started_at: DateTime<Utc>,
    pub(super) items: imbl::Vector<Arc<Item>>,
    pub(super) status: AssistantTurnStatus,
}

impl AssistantTurn {
    pub(super) fn is_streaming(&self) -> bool {
        self.status == AssistantTurnStatus::Streaming
    }

    pub(super) fn is_awaiting_tool_response(&self) -> bool {
        self.status == AssistantTurnStatus::AwaitingToolResponse
    }

    /// Streaming or AwaitingToolResponse: the turn has not ended.
    pub(super) fn is_open(&self) -> bool {
        matches!(
            self.status,
            AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
        )
    }

    pub(super) fn is_interrupted(&self) -> bool {
        matches!(self.status, AssistantTurnStatus::Interrupted { .. })
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// Whether any tool item has not settled.
    pub(super) fn has_open_tool(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_open()))
    }

    /// Whether any tool item is Running.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn has_running_tool(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                &**item,
                Item::Tool(tool) if tool.lifecycle.status() == super::ToolItemStatus::Running
            )
        })
    }

    /// The model's final answer: the Response text after the last tool call. Earlier narration
    /// between tool calls is not part of it. Falls back to the whole turn's response text when
    /// nothing follows the last tool call.
    pub fn final_answer(&self) -> String {
        let after_last_tool = self
            .items
            .iter()
            .rposition(|item| matches!(&**item, Item::Tool(_) | Item::External(_)))
            .map(|index| {
                self.items
                    .iter()
                    .skip(index + 1)
                    .filter_map(|item| match &**item {
                        Item::Response(response) => Some(response.text()),
                        Item::External(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                    })
                    .collect::<String>()
            });
        match after_last_tool {
            Some(text) if !text.trim().is_empty() => text,
            _ => self.response_text(),
        }
    }

    /// Settles every open item so an ended turn holds none: cancels each open tool and
    /// completes each Running reasoning (stamping `ended_at` when unset). Only items that
    /// change are copied on write, so settled items stay pointer-equal (ADR-0012).
    ///
    /// Invariant: a Finalized or Interrupted turn never holds a Running reasoning, or the UI
    /// would draw its thinking spinner forever.
    pub(super) fn settle_open_items(&mut self) {
        self.cancel_open_tools();
        for item in &mut self.items {
            if matches!(&**item, Item::External(activity) if activity.is_open())
                && let Item::External(activity) = Arc::make_mut(item)
            {
                activity.interrupt();
            }
            if matches!(&**item, Item::Reasoning(r) if r.status == ReasoningItemStatus::Running)
                && let Item::Reasoning(reasoning) = Arc::make_mut(item)
            {
                reasoning.status = ReasoningItemStatus::Completed;
                reasoning.ended_at.get_or_insert_with(SystemTime::now);
            }
        }
    }

    /// Cancels every tool item that has not settled. The turn stays open, so reasoning is
    /// untouched; the turn's own `finalize` and `interrupt` settle reasoning too.
    pub(super) fn cancel_open_tools(&mut self) {
        for index in 0..self.items.len() {
            if matches!(&*self.items[index], Item::Tool(tool) if tool.lifecycle.is_open())
                && let Item::Tool(tool) = Arc::make_mut(&mut self.items[index])
            {
                tool.cancel();
            }
        }
    }

    pub(super) fn tool(&self, pred: impl Fn(&ToolItem) -> bool) -> Option<&ToolItem> {
        self.items.iter().find_map(|item| match &**item {
            Item::Tool(tool) if pred(tool) => Some(tool),
            Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
        })
    }

    pub(super) fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.tool(|tool| tool.call_id() == call_id).is_some()
    }

    /// The executable and question calls of a response that is fully prepared, so the user never
    /// decides on a partial picture. The caller checks the turn is `AwaitingToolResponse`.
    pub(super) fn answerable_tools(&self) -> Vec<&ToolItem> {
        let tools: Vec<&ToolItem> = self
            .items()
            .iter()
            .filter_map(|item| match &**item {
                Item::Tool(tool) if tool.origin.is_provider() => Some(tool),
                Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect();
        if tools.iter().any(|tool| {
            tool.status() == super::ToolItemStatus::Pending && tool.canonical_arguments().is_none()
        }) {
            return Vec::new();
        }
        tools
    }

    /// The position of the turn's last Tool Item: the boundary of what a tool call has logged,
    /// since logging a tool call logs every item before it. `None` when no tool call has.
    pub fn last_tool_position(&self) -> Option<usize> {
        self.items
            .iter()
            .rposition(|item| matches!(&**item, Item::Tool(_)))
    }

    pub fn items(&self) -> &imbl::Vector<Arc<Item>> {
        &self.items
    }

    pub fn status(&self) -> TurnStatus {
        self.status.tag()
    }

    pub fn ended_at(&self) -> Option<DateTime<Utc>> {
        self.status.ended_at()
    }

    /// Why the turn was interrupted; `None` unless it was.
    pub fn interrupt_cause(&self) -> Option<InterruptCause> {
        match self.status {
            AssistantTurnStatus::Interrupted { cause, .. } => Some(cause),
            _ => None,
        }
    }

    pub fn response_text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match &**item {
                Item::Response(response) => Some(response.text.to_string()),
                Item::External(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AssistantTurn {
    pub fn items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<Item>> {
        &mut self.items
    }

    pub fn set_status_for_test(&mut self, status: AssistantTurnStatus) {
        self.status = status;
    }

    pub fn set_started_at_for_test(&mut self, at: DateTime<Utc>) {
        self.started_at = at;
    }

    /// A turn started at `at` in `status` (a terminal status ends at `at`).
    pub fn for_test(status: TurnStatus, at: DateTime<Utc>, items: Vec<Item>) -> Self {
        Self {
            id: Uuid::new_v4(),
            started_at: at,
            items: items.into_iter().map(Arc::new).collect(),
            status: status.at(at),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Item {
    Response(ResponseItem),
    External(super::ExternalActivity),
    Reasoning(ReasoningItem),
    Tool(ToolItem),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseItem {
    pub(super) id: ItemId,
    pub(super) text: Text,
}

#[cfg(any(test, feature = "test-support"))]
impl ResponseItem {
    pub fn push_text_for_test(&mut self, more: &str) {
        self.text.push_str(more);
    }

    pub fn for_test(text: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: Text::from(text),
        }
    }
}

impl ResponseItem {
    pub fn id(&self) -> ItemId {
        self.id
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn append_text_to(&self, out: &mut String) {
        self.text.append_to(out);
    }

    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        self.text.as_cow()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub(super) id: ItemId,
    pub(super) provider_id: Option<String>,
    pub(super) summary: Text,
    pub(super) content: Vec<String>,
    pub(super) encrypted_content: Option<String>,
    /// The Provider Profile that produced this item; `None` for one saved before items were tagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provider: Option<ProviderId>,
    pub(super) status: ReasoningItemStatus,
    pub(super) started_at: Option<SystemTime>,
    pub(super) ended_at: Option<SystemTime>,
}

#[cfg(any(test, feature = "test-support"))]
impl ReasoningItem {
    pub fn with_provider_id(mut self, provider_id: &str) -> Self {
        self.provider_id = Some(provider_id.to_string());
        self
    }

    #[cfg(test)]
    pub(crate) fn with_provider(mut self, provider: ProviderId) -> Self {
        self.provider = Some(provider);
        self
    }

    pub fn with_encrypted_content(mut self, encrypted_content: Option<&str>) -> Self {
        self.encrypted_content = encrypted_content.map(str::to_string);
        self
    }
}

impl ReasoningItem {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(summary: impl Into<String>, status: ReasoningItemStatus) -> Self {
        Self {
            id: Uuid::new_v4(),
            provider_id: None,
            summary: Text::from(summary.into()),
            content: Vec::new(),
            encrypted_content: None,
            provider: None,
            status,
            started_at: Some(SystemTime::now()),
            ended_at: None,
        }
    }

    pub fn id(&self) -> ItemId {
        self.id
    }

    pub fn is_empty(&self) -> bool {
        self.summary.is_empty()
    }

    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        self.summary.as_cow()
    }

    pub fn provider_id(&self) -> Option<&str> {
        self.provider_id.as_deref()
    }

    pub fn summaries(&self) -> Vec<String> {
        (!self.summary.is_empty())
            .then(|| self.summary.to_string())
            .into_iter()
            .collect()
    }

    pub fn content(&self) -> &[String] {
        &self.content
    }

    pub fn encrypted_content(&self) -> Option<&str> {
        self.encrypted_content.as_deref()
    }

    /// The Provider Profile this item is tagged with.
    pub fn provider_profile(&self) -> Option<&ProviderId> {
        self.provider.as_ref()
    }

    pub fn status(&self) -> ReasoningItemStatus {
        self.status
    }

    pub fn started_at(&self) -> Option<SystemTime> {
        self.started_at
    }

    pub fn ended_at(&self) -> Option<SystemTime> {
        self.ended_at
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ReasoningItemStatus {
    #[default]
    Running,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TurnStatus {
    #[default]
    Streaming,
    AwaitingToolResponse,
    Finalized,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantTurnUpdateError {
    NoStreamingAssistantTurn,
    InvalidToolCall,
    /// An assistant turn is already Streaming or AwaitingToolResponse.
    AssistantTurnActive,
}

#[cfg(any(test, feature = "test-support"))]
impl TurnStatus {
    /// Builds the lifecycle state this status represents, pairing a
    /// terminal status with the `ended_at` it now carries. Test helpers
    /// across the crate used to compute "does this status carry an
    /// ended_at" by hand (`matches!(status, Finalized | Interrupted)
    /// .then_some(...)`) when constructing fixture turns; this is the one
    /// place that pairing logic lives now.
    pub(crate) fn at(self, ended_at: DateTime<Utc>) -> AssistantTurnStatus {
        match self {
            TurnStatus::Streaming => AssistantTurnStatus::Streaming,
            TurnStatus::AwaitingToolResponse => AssistantTurnStatus::AwaitingToolResponse,
            TurnStatus::Finalized => AssistantTurnStatus::Finalized { ended_at },
            TurnStatus::Interrupted => AssistantTurnStatus::Interrupted {
                ended_at,
                cause: InterruptCause::default(),
            },
        }
    }
}
