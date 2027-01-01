//! What waits on the user: the calls that need approval, and the questions asked, in the root and
//! in the Subagents that run. Pure: no IO, and the owner asks whatever it asks of the user.

use miso_core::question::ValidatedQuestionRequest;
use miso_core::tool::ApprovalRequest;
use miso_core::types::{ItemId, Session, ToolItem};

/// The Sessions whose calls may wait on the user: the root, and the Subagents that run.
pub struct Waiting<'a> {
    root: &'a Session,
    children: Vec<&'a Session>,
}

impl<'a> Waiting<'a> {
    pub fn new(root: &'a Session, children: Vec<&'a Session>) -> Self {
        Self { root, children }
    }

    /// The CLI owns its policy even when Miso runs with Yolo or Auto Approval.
    pub fn external_permissions(
        &self,
    ) -> impl Iterator<Item = (&'a Session, &'a miso_core::types::ExternalPermission)> {
        std::iter::once(self.root)
            .chain(self.children.iter().copied())
            .flat_map(|session| {
                session
                    .live()
                    .external_permissions()
                    .iter()
                    .map(move |request| (session, request))
            })
    }

    /// The calls that wait on the user, with the Session each is in; not those under Review, nor
    /// those the loop is about to put under it: with Auto Approval on, a call is committed waiting
    /// and `Manual`, and its review begins in the loop's next commit. Auto Approval is the root's:
    /// a Subagent follows it, and its own flag is always off.
    pub fn approvals(
        &self,
    ) -> impl Iterator<Item = (&'a Session, &'a ToolItem, &'a ApprovalRequest)> {
        let reviewed = self.root.auto_approval();
        std::iter::once(self.root)
            .chain(self.children.iter().copied())
            .flat_map(move |session| {
                session
                    .awaiting_approvals()
                    .into_iter()
                    .filter(move |tool| !(reviewed && tool.awaits_review()))
                    .filter_map(move |tool| Some((session, tool, tool.approval()?)))
            })
    }

    /// The sets of questions the root is asked, which are the only ones that wait on the user.
    pub fn questions(&self) -> Vec<(ItemId, ValidatedQuestionRequest)> {
        self.root.asked_questions()
    }
}
