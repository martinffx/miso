use super::ItemId;
use crate::tool::ToolOutput;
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

/// Which conversation an approved plan is built in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildContext {
    Keep,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanDecision {
    Approve {
        context: BuildContext,
        note: Option<String>,
    },
    /// Change the draft as the text says and keep planning.
    Revise(String),
    /// Show the file as it is now.
    Refresh,
    Dismiss,
}

/// Opens the settled result of a `Revise`; the Transcript shows the results that start with it.
const FEEDBACK_PREFIX: &str = "Plan feedback: ";

impl PlanDecision {
    /// What the model is told on a `Revise`.
    pub fn revision_result(feedback: &str) -> String {
        format!(
            "{FEEDBACK_PREFIX}{feedback}\n\n\
             Read the draft before you change it; the user may have edited it."
        )
    }

    pub fn is_revision_result(output: &str) -> bool {
        output.starts_with(FEEDBACK_PREFIX)
    }
}

/// The plan exactly as the user approved it. It travels in [`ToolOutput::ui`] or with the first
/// User Turn of a new Session, so the Transcript can show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedPlan {
    pub path: String,
    pub markdown: String,
    /// The user's remark on the approval. It is never written to the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ApprovedPlan {
    /// A blank `note` is no note.
    pub fn new(path: String, markdown: String, note: Option<String>) -> Self {
        let note = note
            .map(|note| note.trim().to_owned())
            .filter(|note| !note.is_empty());
        Self {
            path,
            markdown,
            note,
        }
    }

    /// What the model is told to build.
    pub fn instruction(&self) -> String {
        let mut text = format!(
            "Implement the approved plan at {}. The approved Markdown follows.\n\n{}",
            self.path, self.markdown
        );
        if let Some(note) = &self.note {
            text.push_str("\n\n## Note from the user\n\n");
            text.push_str(note);
        }
        text
    }

    /// The plan `output` carries; `None` for another tool's output.
    pub fn from_output(output: &ToolOutput) -> Option<Self> {
        Self::deserialize(output.ui.as_deref()?).ok()
    }

    pub fn into_output(self) -> ToolOutput {
        ToolOutput {
            text: self.instruction(),
            ui: Some(Box::new(serde_json::json!(self))),
            ..ToolOutput::default()
        }
    }
}

#[cfg(test)]
mod tests;
