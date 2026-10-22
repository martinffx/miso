use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::time::SystemTime;
use uuid::Uuid;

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
    pub(super) id: TurnId,
    pub(super) started_at: DateTime<Utc>,
    pub(super) items: Vec<Item>,
    pub(super) status: AssistantTurnStatus,
}

impl AssistantTurn {
    /// Cancels every tool item that has not settled.
    pub(super) fn cancel_open_tools(&mut self) {
        for item in &mut self.items {
            if let Item::Tool(tool) = item
                && tool.lifecycle.is_open()
            {
                tool.cancel();
            }
        }
    }

    pub fn items(&self) -> &[Item] {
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
            .filter_map(|item| match item {
                Item::Response(response) => Some(response.text.as_str()),
                Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect()
    }
}

#[cfg(test)]
impl AssistantTurn {
    pub(crate) fn items_mut_for_test(&mut self) -> &mut Vec<Item> {
        &mut self.items
    }

    pub(crate) fn set_status_for_test(&mut self, status: AssistantTurnStatus) {
        self.status = status;
    }

    /// A turn started at `at` in `status` (a terminal status ends at `at`).
    pub(crate) fn for_test(status: TurnStatus, at: DateTime<Utc>, items: Vec<Item>) -> Self {
        Self {
            id: Uuid::new_v4(),
            started_at: at,
            items,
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
    pub(super) text: String,
}

#[cfg(test)]
impl ResponseItem {
    pub(crate) fn push_text_for_test(&mut self, more: &str) {
        self.text.push_str(more);
    }

    pub(crate) fn for_test(text: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: text.to_string(),
        }
    }
}

impl ResponseItem {
    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub(super) id: ItemId,
    pub(super) provider_id: Option<String>,
    pub(super) summary: String,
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
            summary: summary.into(),
            content: Vec::new(),
            encrypted_content: None,
            provider: None,
            status,
            started_at: Some(SystemTime::now()),
            ended_at: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.summary
    }

    pub fn provider_id(&self) -> Option<&str> {
        self.provider_id.as_deref()
    }

    pub fn summaries(&self) -> Vec<String> {
        (!self.summary.is_empty())
            .then(|| self.summary.clone())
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
