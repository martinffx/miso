use super::ItemId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A pending decision about the exact draft shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanReview {
    pub tool_item_id: ItemId,
    pub review_id: Uuid,
    pub path: String,
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanDecision {
    Feedback(String),
    Dismiss,
    BuildHere,
    BuildFresh,
}
