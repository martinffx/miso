//! The Session as it was when a selection began, which the selection reads while the live one moves
//! on.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/snapshot.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: the Session is persistent, so its props
//! are pinned and no layout or entry is copied; the pane's own cache lays them out. Held reading,
//! replay and history pages are left out.

use super::cache::{TranscriptCache, TranscriptProps};
use super::position::TranscriptLayout;

pub(crate) struct TranscriptSnapshot(TranscriptProps);

impl TranscriptSnapshot {
    pub(crate) fn take(props: TranscriptProps) -> Self {
        Self(props)
    }

    /// Wraps the pinned Session again for another width.
    pub(crate) fn resize(&mut self, width: u16) {
        self.0.width = width;
    }

    pub(super) fn width(&self) -> u16 {
        self.0.width
    }

    /// The pinned Session's layout: a Memo hit unless the width or the cache's last use differs.
    pub(crate) fn lay_out<'cache>(
        &self,
        cache: &'cache mut TranscriptCache,
    ) -> &'cache TranscriptLayout {
        cache.lay_out(self.0.clone())
    }
}
