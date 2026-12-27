use miso_core::types::PlanReview;

/// Both destinations use the exact same literal instruction after verification.
pub(super) struct ApprovedPlan {
    path: String,
    markdown: String,
}

impl ApprovedPlan {
    pub(super) fn verified(current: PlanReview, shown: &PlanReview) -> Result<Self, PlanReview> {
        if current.path != shown.path || current.markdown != shown.markdown {
            return Err(current);
        }
        Ok(Self {
            path: current.path,
            markdown: current.markdown,
        })
    }

    pub(super) fn instruction(self) -> String {
        format!(
            "Implement the approved plan at {}. The approved Markdown follows.\n\n{}",
            self.path, self.markdown
        )
    }
}
