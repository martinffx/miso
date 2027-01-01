//! An external tool report carries no executable arguments or Miso tool lifecycle.
use super::{Item, ItemId, Session, event::LiveDelta};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
    Interrupted,
}

/// Missing fields preserve their last reported values. Content replaces earlier output.
#[derive(Debug, PartialEq, Eq)]
pub struct ActivityUpdate {
    pub call_id: String,
    pub title: Option<String>,
    pub status: Option<ExternalStatus>,
    pub output: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalActivity {
    id: ItemId,
    call_id: String,
    title: String,
    status: ExternalStatus,
    output: String,
}

impl ExternalActivity {
    pub fn id(&self) -> ItemId {
        self.id
    }
    pub fn call_id(&self) -> &str {
        &self.call_id
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn status(&self) -> ExternalStatus {
        self.status
    }
    pub fn output(&self) -> &str {
        &self.output
    }
    pub(super) fn is_open(&self) -> bool {
        matches!(
            self.status,
            ExternalStatus::Pending | ExternalStatus::InProgress
        )
    }
    pub(super) fn interrupt(&mut self) {
        self.status = ExternalStatus::Interrupted;
    }
}

impl Session {
    /// Scope the agent's tool call ID to the streaming turn. A later prompt may reuse it.
    pub fn external_activity_delta(&self, update: ActivityUpdate) -> Option<LiveDelta> {
        let turn = self.streaming_assistant_turn()?;
        let existing = turn.items.iter().find_map(|item| match &**item {
            Item::External(activity) if activity.call_id == update.call_id => Some(activity),
            _ => None,
        });
        let mut activity = match existing {
            Some(activity) => activity.clone(),
            None => ExternalActivity {
                id: Uuid::new_v4(),
                call_id: update.call_id,
                title: "Tool".into(),
                status: ExternalStatus::Pending,
                output: String::new(),
            },
        };
        if let Some(title) = update.title {
            activity.title = title;
        }
        if let Some(status) = update.status {
            activity.status = status;
        }
        if let Some(output) = update.output {
            activity.output = output;
        }
        (existing != Some(&activity)).then_some(LiveDelta::External(activity))
    }
}
