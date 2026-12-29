use super::ToolOutput;
use serde::{Deserialize, Serialize};

/// What a file tool changed, as unified diff hunks without file headers. Empty when the file's
/// text stayed the same. It travels in [`ToolOutput::ui`], so the model never sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub diff: String,
}

impl FileDiff {
    /// The diff `output` carries; `None` for another tool's output or one stored without it.
    pub fn from_output(output: &ToolOutput) -> Option<Self> {
        Self::deserialize(output.ui.as_deref()?).ok()
    }

    pub fn into_output(self, text: String) -> ToolOutput {
        ToolOutput {
            text,
            ui: Some(Box::new(serde_json::json!(self))),
            ..ToolOutput::default()
        }
    }
}
