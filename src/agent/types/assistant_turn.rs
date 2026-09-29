use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::time::SystemTime;
use uuid::Uuid;

use super::tool_item::ToolItem;
use super::{ItemId, TurnId};

/// Mirrors `AssistantTurn`'s on-disk shape exactly: a `status` discriminant
/// plus the `ended_at` field that used to vary independently of it. Parsing
/// happens once, here, at the storage boundary — `TryFrom` rejects any
/// combination where "status is terminal" and "ended_at is set" disagree,
/// the same mismatch `Session::validate()` used to catch later.
#[derive(Deserialize)]
struct RawAssistantTurn {
    id: TurnId,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    items: Vec<Item>,
    status: TurnStatus,
}

impl TryFrom<RawAssistantTurn> for AssistantTurn {
    type Error = String;

    fn try_from(raw: RawAssistantTurn) -> Result<Self, Self::Error> {
        let RawAssistantTurn {
            id,
            started_at,
            ended_at,
            items,
            status,
        } = raw;
        let status = match (status, ended_at) {
            (TurnStatus::Streaming, None) => AssistantTurnStatus::Streaming,
            (TurnStatus::AwaitingToolResponse, None) => AssistantTurnStatus::AwaitingToolResponse,
            (TurnStatus::Finalized, Some(ended_at)) => AssistantTurnStatus::Finalized { ended_at },
            (TurnStatus::Interrupted, Some(ended_at)) => {
                AssistantTurnStatus::Interrupted { ended_at }
            }
            (status, ended_at) => {
                return Err(format!(
                    "assistant turn status {status:?} disagrees with ended_at {ended_at:?}: \
                     terminal statuses (Finalized, Interrupted) require ended_at set, \
                     non-terminal statuses (Streaming, AwaitingToolResponse) require it absent"
                ));
            }
        };
        Ok(Self {
            id,
            started_at,
            items,
            status,
        })
    }
}

/// Borrowed serialization view of `AssistantTurn`: same field names and order
/// as `RawAssistantTurn`, without cloning the items.
#[derive(Serialize)]
struct RawAssistantTurnRef<'a> {
    id: TurnId,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    items: &'a [Item],
    status: TurnStatus,
}

impl Serialize for AssistantTurn {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RawAssistantTurnRef {
            id: self.id,
            started_at: self.started_at,
            ended_at: self.status.ended_at(),
            items: &self.items,
            status: self.status.tag(),
        }
        .serialize(serializer)
    }
}

/// An assistant turn's lifecycle state, replacing a `status: TurnStatus`
/// field plus an independently-optional `ended_at: Option<DateTime<Utc>>`
/// field whose agreement ("terminal status iff ended_at set") was kept only
/// by `Session::validate()` (miso-0ff.21). The terminal variants now carry
/// their `ended_at` directly, so the two can no longer drift out of sync —
/// there is no separate field to drift from. The on-disk shape (a `status`
/// tag plus a separate `ended_at` key) is preserved exactly via
/// `RawAssistantTurn` above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawAssistantTurn")]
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

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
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

    pub(crate) fn with_id(mut self, id: TurnId) -> Self {
        self.id = id;
        self
    }

    pub(crate) fn with_status(mut self, status: AssistantTurnStatus) -> Self {
        self.status = status;
        self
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
    pub(crate) fn with_id(mut self, id: ItemId) -> Self {
        self.id = id;
        self
    }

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

    pub(crate) fn with_encrypted_content(mut self, encrypted_content: Option<&str>) -> Self {
        self.encrypted_content = encrypted_content.map(str::to_string);
        self
    }
}

impl ReasoningItem {
    #[allow(dead_code)]
    pub(crate) fn new(summary: impl Into<String>, status: ReasoningItemStatus) -> Self {
        Self {
            id: Uuid::new_v4(),
            provider_id: None,
            summary: summary.into(),
            content: Vec::new(),
            encrypted_content: None,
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
