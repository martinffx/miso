use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::SystemTime;
use uuid::Uuid;

use super::Text;
use super::tool_item::ToolItem;
use super::{ItemId, TurnId};
use crate::config::ProviderKind;

/// An assistant turn's lifecycle state, replacing a `status: TurnStatus`
/// field plus an independently-optional `ended_at: Option<DateTime<Utc>>`
/// field whose agreement ("terminal status iff ended_at set") was kept only
/// by `Session::validate()` (miso-0ff.21). The terminal variants now carry
/// their `ended_at` directly, so the two can no longer drift out of sync —
/// there is no separate field to drift from. Serialized externally tagged
/// (`"Streaming"` or `{"Finalized":{"ended_at":..}}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AssistantTurnStatus {
    Streaming,
    AwaitingToolResponse,
    Finalized { ended_at: DateTime<Utc> },
    Interrupted { ended_at: DateTime<Utc> },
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
            Self::Finalized { ended_at } | Self::Interrupted { ended_at } => Some(*ended_at),
            Self::Streaming | Self::AwaitingToolResponse => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantTurn {
    id: TurnId,
    started_at: DateTime<Utc>,
    items: imbl::Vector<Arc<Item>>,
    status: AssistantTurnStatus,
}

impl AssistantTurn {
    /// A new Streaming Assistant Turn holding no items.
    pub(super) fn start() -> Self {
        Self {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            items: imbl::Vector::new(),
            status: AssistantTurnStatus::Streaming,
        }
    }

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

    /// The same turn at another point in time: equal id and start.
    pub(super) fn is_same_turn_as(&self, other: &Self) -> bool {
        self.id == other.id && self.started_at == other.started_at
    }

    /// A copy holding only its Tool Items (the checkpointed tool calls).
    pub(super) fn with_only_tools(&self) -> Self {
        let mut tools = self.clone();
        tools.items.retain(|item| matches!(&**item, Item::Tool(_)));
        tools
    }

    pub(super) fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// Whether any tool item has not settled.
    pub(super) fn has_open_tool(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_open()))
    }

    /// Whether any tool item is a question waiting for the user.
    pub(super) fn has_asked_question(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_asked()))
    }

    /// Whether any tool item is Running.
    #[cfg(test)]
    pub(super) fn has_running_tool(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                &**item,
                Item::Tool(tool) if tool.lifecycle.status() == super::ToolItemStatus::Running
            )
        })
    }

    /// Appends a Tool Item. The caller has checked the call is acceptable.
    pub(super) fn append_tool(&mut self, tool: ToolItem) {
        self.items.push_back(Arc::new(Item::Tool(tool)));
    }

    /// Appends `delta` to the final Response Item, or starts one when the last item is not a
    /// Response. An empty delta changes nothing.
    pub(super) fn append_response_text(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        match self.last_item_mut() {
            Some(Item::Response(response)) => response.text.push_str(delta),
            Some(Item::Reasoning(_)) | Some(Item::Tool(_)) | None => {
                self.items.push_back(Arc::new(Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: Text::from(delta),
                })));
            }
        }
    }

    fn has_running_reasoning_of(&self, provider_id: &Option<String>) -> bool {
        self.items.iter().any(|item| {
            matches!(&**item, Item::Reasoning(reasoning)
                if reasoning.status == ReasoningItemStatus::Running
                    && reasoning.provider_id == *provider_id)
        })
    }

    /// Whether `append_reasoning_summary` would change the turn. An empty delta onto a Running
    /// reasoning item of this provider changes nothing; with no such item it still opens one.
    pub(super) fn accepts_reasoning_summary(
        &self,
        provider_id: &Option<String>,
        delta: &str,
    ) -> bool {
        !(delta.is_empty() && self.has_running_reasoning_of(provider_id))
    }

    /// Extends the Running reasoning item of `provider_id`, else the Running last item
    /// (adopting the provider id), else opens a new Running reasoning item.
    pub(super) fn append_reasoning_summary(&mut self, provider_id: Option<String>, delta: &str) {
        if let Some(reasoning) = self.reasoning_mut_rev(|reasoning| {
            reasoning.status == ReasoningItemStatus::Running && reasoning.provider_id == provider_id
        }) {
            reasoning.summary.push_str(delta);
            return;
        }

        match self.last_item_mut() {
            Some(Item::Reasoning(reasoning))
                if reasoning.status == ReasoningItemStatus::Running =>
            {
                if reasoning.provider_id.is_none() {
                    reasoning.provider_id = provider_id;
                }
                reasoning.summary.push_str(delta);
            }
            Some(Item::Response(_)) | Some(Item::Tool(_)) | Some(Item::Reasoning(_)) | None => {
                let mut reasoning = ReasoningItem::new(delta, ReasoningItemStatus::Running);
                reasoning.provider_id = provider_id;
                self.items.push_back(Arc::new(Item::Reasoning(reasoning)));
            }
        }
    }

    /// Whether `start_reasoning` would add an item: not while one of this provider is Running.
    pub(super) fn accepts_reasoning_start(&self, provider_id: &Option<String>) -> bool {
        !self.has_running_reasoning_of(provider_id)
    }

    /// Opens an empty Running reasoning item for `provider_id`.
    pub(super) fn start_reasoning(&mut self, provider_id: Option<String>) {
        let mut reasoning = ReasoningItem::new("", ReasoningItemStatus::Running);
        reasoning.provider_id = provider_id;
        self.items.push_back(Arc::new(Item::Reasoning(reasoning)));
    }

    /// Completes the Running reasoning item of `provider_id`, else the latest Running one
    /// (adopting the provider id), else records a Completed one. `provider` tags the item.
    pub(super) fn complete_reasoning(
        &mut self,
        provider: ProviderKind,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    ) {
        // Prefer the Running item of this provider id, else the latest Running one, which
        // adopts the id when it has none.
        let exact = self.has_running_reasoning_of(&provider_id);
        let reasoning = self.reasoning_mut_rev(|reasoning| {
            reasoning.status == ReasoningItemStatus::Running
                && (!exact || reasoning.provider_id == provider_id)
        });
        if let Some(reasoning) = reasoning {
            if reasoning.provider_id.is_none() {
                reasoning.provider_id = provider_id;
            }
            if !summaries.is_empty() {
                reasoning.summary = Text::from(summaries.join("\n\n"));
            }
            reasoning.content = content;
            reasoning.encrypted_content = encrypted_content;
            reasoning.provider = Some(provider);
            reasoning.status = ReasoningItemStatus::Completed;
            reasoning.ended_at = Some(SystemTime::now());
            return;
        }

        let mut reasoning =
            ReasoningItem::new(summaries.join("\n\n"), ReasoningItemStatus::Completed);
        reasoning.provider_id = provider_id;
        reasoning.provider = Some(provider);
        reasoning.content = content;
        reasoning.encrypted_content = encrypted_content;
        reasoning.ended_at = Some(SystemTime::now());
        self.items.push_back(Arc::new(Item::Reasoning(reasoning)));
    }

    /// Streaming to AwaitingToolResponse: the response is complete and its tool calls run.
    pub(super) fn await_tool_response(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if !self.is_streaming() {
            return Err(AssistantTurnUpdateError::NoStreamingAssistantTurn);
        }
        self.status = AssistantTurnStatus::AwaitingToolResponse;
        Ok(())
    }

    /// AwaitingToolResponse back to Streaming: the tool results go to the model again.
    pub(super) fn resume(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if !self.is_awaiting_tool_response() {
            return Err(AssistantTurnUpdateError::NoAwaitingAssistantTurn);
        }
        self.status = AssistantTurnStatus::Streaming;
        Ok(())
    }

    /// Streaming to Finalized, settling every open item.
    pub(super) fn finalize(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if !self.is_streaming() {
            return Err(AssistantTurnUpdateError::NoStreamingAssistantTurn);
        }
        self.settle_open_items();
        self.status = AssistantTurnStatus::Finalized {
            ended_at: super::end_time_after(self.started_at),
        };
        Ok(())
    }

    /// An open turn to Interrupted, settling every open item so a terminal turn never holds one.
    pub(super) fn interrupt(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if !self.is_open() {
            return Err(AssistantTurnUpdateError::NoOpenAssistantTurn);
        }
        self.settle_open_items();
        self.status = AssistantTurnStatus::Interrupted {
            ended_at: super::end_time_after(self.started_at),
        };
        Ok(())
    }

    /// The model's final answer: the Response text after the last tool call. Earlier narration
    /// between tool calls is not part of it. Falls back to the whole turn's response text when
    /// nothing follows the last tool call.
    pub fn final_answer(&self) -> String {
        let after_last_tool = self
            .items
            .iter()
            .rposition(|item| matches!(&**item, Item::Tool(_)))
            .map(|index| {
                self.items
                    .iter()
                    .skip(index + 1)
                    .filter_map(|item| match &**item {
                        Item::Response(response) => Some(response.text()),
                        Item::Reasoning(_) | Item::Tool(_) => None,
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
    fn settle_open_items(&mut self) {
        self.cancel_open_tools();
        for index in 0..self.items.len() {
            if matches!(&*self.items[index], Item::Reasoning(r) if r.status == ReasoningItemStatus::Running)
                && let Item::Reasoning(reasoning) = Arc::make_mut(&mut self.items[index])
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

    /// Withdraws every question still waiting for the user.
    pub(super) fn cancel_asked_questions(&mut self) {
        for index in 0..self.items.len() {
            if matches!(&*self.items[index], Item::Tool(tool) if tool.lifecycle.is_asked())
                && let Item::Tool(tool) = Arc::make_mut(&mut self.items[index])
            {
                tool.cancel();
            }
        }
    }

    /// The last item when a delta can still extend it (a Response or a Running Reasoning),
    /// copied on write. Any other last item is left shared and untouched, so a delta after a
    /// Tool item does not copy it.
    fn last_item_mut(&mut self) -> Option<&mut Item> {
        let extendable = match self.items.back().map(|item| &**item) {
            Some(Item::Response(_)) => true,
            Some(Item::Reasoning(reasoning)) => reasoning.status == ReasoningItemStatus::Running,
            Some(Item::Tool(_)) | None => false,
        };
        if !extendable {
            return None;
        }
        self.items.back_mut().map(Arc::make_mut)
    }

    pub(super) fn tool(&self, pred: impl Fn(&ToolItem) -> bool) -> Option<&ToolItem> {
        self.items.iter().find_map(|item| match &**item {
            Item::Tool(tool) if pred(tool) => Some(tool),
            Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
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
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect();
        if tools.iter().any(|tool| {
            tool.status() == super::ToolItemStatus::Pending && tool.canonical_arguments().is_none()
        }) {
            return Vec::new();
        }
        tools
    }

    /// The first tool item matching `pred`, copied on write.
    pub(super) fn tool_mut(&mut self, pred: impl Fn(&ToolItem) -> bool) -> Option<&mut ToolItem> {
        let index = self
            .items
            .iter()
            .position(|item| matches!(&**item, Item::Tool(tool) if pred(tool)))?;
        match Arc::make_mut(&mut self.items[index]) {
            Item::Tool(tool) => Some(tool),
            Item::Response(_) | Item::Reasoning(_) => None,
        }
    }

    /// The most recent reasoning item matching `pred`, copied on write.
    fn reasoning_mut_rev(
        &mut self,
        pred: impl Fn(&ReasoningItem) -> bool,
    ) -> Option<&mut ReasoningItem> {
        let index = (0..self.items.len())
            .rev()
            .find(|&i| matches!(&*self.items[i], Item::Reasoning(r) if pred(r)))?;
        match Arc::make_mut(&mut self.items[index]) {
            Item::Reasoning(reasoning) => Some(reasoning),
            Item::Response(_) | Item::Tool(_) => None,
        }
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

    pub fn response_text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match &**item {
                Item::Response(response) => Some(response.text.to_string()),
                Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect()
    }
}

#[cfg(test)]
impl AssistantTurn {
    pub(crate) fn items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<Item>> {
        &mut self.items
    }

    pub(crate) fn set_status_for_test(&mut self, status: AssistantTurnStatus) {
        self.status = status;
    }

    pub(crate) fn set_started_at_for_test(&mut self, at: DateTime<Utc>) {
        self.started_at = at;
    }

    /// A turn started at `at` in `status` (a terminal status ends at `at`).
    pub(crate) fn for_test(status: TurnStatus, at: DateTime<Utc>, items: Vec<Item>) -> Self {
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
    Reasoning(ReasoningItem),
    Tool(ToolItem),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseItem {
    pub(super) id: ItemId,
    pub(super) text: Text,
}

#[cfg(test)]
impl ResponseItem {
    pub(crate) fn push_text_for_test(&mut self, more: &str) {
        self.text.push_str(more);
    }

    pub(crate) fn for_test(text: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: Text::from(text),
        }
    }
}

impl ResponseItem {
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
    /// The provider that produced this item; `None` for one saved before items were tagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provider: Option<ProviderKind>,
    pub(super) status: ReasoningItemStatus,
    pub(super) started_at: Option<SystemTime>,
    pub(super) ended_at: Option<SystemTime>,
}

#[cfg(test)]
impl ReasoningItem {
    pub(crate) fn with_provider_id(mut self, provider_id: &str) -> Self {
        self.provider_id = Some(provider_id.to_string());
        self
    }

    pub(crate) fn with_provider(mut self, provider: ProviderKind) -> Self {
        self.provider = Some(provider);
        self
    }

    pub(crate) fn with_encrypted_content(mut self, encrypted_content: Option<&str>) -> Self {
        self.encrypted_content = encrypted_content.map(str::to_string);
        self
    }
}

impl ReasoningItem {
    pub(crate) fn new(summary: impl Into<String>, status: ReasoningItemStatus) -> Self {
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

    pub fn provider(&self) -> Option<ProviderKind> {
        self.provider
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
    NoAwaitingAssistantTurn,
    NoOpenAssistantTurn,
    /// An assistant turn is already Streaming or AwaitingToolResponse.
    AssistantTurnActive,
}

#[cfg(test)]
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
            TurnStatus::Interrupted => AssistantTurnStatus::Interrupted { ended_at },
        }
    }
}
