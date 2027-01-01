//! Progress checks at the boundaries between a child's provider calls.

use miso_core::projection::ProgressNudge;
use miso_core::types::{Item, Session, ToolItemStatus, ToolKind, TurnId};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;

const INTERVAL_SECONDS: u64 = 5 * 60;
const EXPLORATION: Duration = Duration::from_secs(20 * 60);
const WINDOW: usize = 20;

#[derive(Default)]
pub(super) struct ChildProgress {
    streaming_since: Option<Instant>,
    active: Duration,
    last_interval: u64,
    exploration_done: bool,
    writes: VecDeque<Option<PathBuf>>,
    turn_id: Option<TurnId>,
    items_seen: usize,
}

impl ChildProgress {
    pub(super) fn streaming(&mut self, running: bool) {
        if running {
            self.streaming_since.get_or_insert_with(Instant::now);
        } else if let Some(start) = self.streaming_since.take() {
            self.active += start.elapsed();
        }
    }

    /// Only a continuation sees settled calls from the preceding response.
    pub(super) fn continuation(
        &mut self,
        session: &Session,
        root: &Path,
        can_edit: bool,
    ) -> Option<ProgressNudge> {
        let (id, turn) = session
            .turns()
            .iter()
            .rev()
            .find_map(|turn| turn.as_assistant().map(|assistant| (turn.id(), assistant)))?;
        if self.turn_id != Some(id) {
            self.turn_id = Some(id);
            self.items_seen = 0;
        }
        for item in turn.items().iter().skip(self.items_seen) {
            if let Item::Tool(tool) = &**item
                && tool.provider_item_id().is_some()
            {
                let path = (tool.kind() == ToolKind::Write
                    && tool.status() == ToolItemStatus::Completed)
                    .then(|| tool.canonical_arguments()?.get("path")?.as_str())
                    .flatten();
                self.record(tool.kind(), path.map(|path| write_path(root, path)));
            }
        }
        self.items_seen = turn.items().len();
        self.check(can_edit)
    }

    fn record(&mut self, kind: ToolKind, path: Option<PathBuf>) {
        if matches!(kind, ToolKind::Edit | ToolKind::Write) {
            self.exploration_done = true;
        }
        if self.writes.len() == WINDOW {
            self.writes.pop_front();
        }
        self.writes.push_back(path);
    }

    fn check(&mut self, can_edit: bool) -> Option<ProgressNudge> {
        let interval = self.active.as_secs() / INTERVAL_SECONDS;
        if interval == self.last_interval {
            return None;
        }
        self.last_interval = interval;
        if self.writes.iter().flatten().any(|path| {
            self.writes
                .iter()
                .flatten()
                .filter(|other| *other == path)
                .count()
                >= 4
        }) {
            self.writes.clear();
            return Some(ProgressNudge::Rewrites);
        }
        if can_edit && !self.exploration_done && self.active >= EXPLORATION {
            self.exploration_done = true;
            return Some(ProgressNudge::Exploration);
        }
        None
    }
}

/// Compare workspace spellings without opening model-supplied paths on the loop.
fn write_path(root: &Path, path: &str) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in root.join(path).components() {
        if component == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component);
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::projection::ProgressNudge::{Exploration, Rewrites};

    #[test]
    fn equivalent_write_paths_share_one_window() {
        let root = Path::new("/work");
        assert_eq!(
            write_path(root, "dir/../src/a.rs"),
            write_path(root, "/work/src/a.rs")
        );
    }

    async fn stream(progress: &mut ChildProgress, minutes: u64) {
        progress.streaming(true);
        tokio::time::advance(Duration::from_secs(minutes * 60)).await;
        progress.streaming(false);
    }

    #[tokio::test(start_paused = true)]
    async fn only_active_time_counts_and_exploration_warns_once() {
        let mut progress = ChildProgress::default();
        progress.streaming(true);
        tokio::time::advance(Duration::from_secs(1140)).await;
        progress.streaming(false);
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert_eq!(progress.check(true), None);
        stream(&mut progress, 1).await;
        assert_eq!(progress.check(true), Some(Exploration));
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), None);
    }

    #[tokio::test(start_paused = true)]
    async fn read_only_or_edited_work_is_exempt_from_exploration() {
        let mut progress = ChildProgress::default();
        stream(&mut progress, 20).await;
        assert_eq!(progress.check(false), None);
        progress.record(ToolKind::Edit, None);
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rewrite_alert_requires_four_fresh_writes_within_twenty_actions() {
        let mut progress = ChildProgress::default();
        progress.record(ToolKind::Write, Some("a".into()));
        for _ in 0..17 {
            progress.record(ToolKind::Shell, None);
        }
        for _ in 0..3 {
            progress.record(ToolKind::Write, Some("a".into()));
        }
        progress.record(ToolKind::Write, Some("b".into()));
        progress.record(ToolKind::Write, None);
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), None);
        progress.record(ToolKind::Write, Some("a".into()));
        assert_eq!(progress.check(true), None);
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), Some(Rewrites));
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), None);
        for _ in 0..4 {
            progress.record(ToolKind::Write, Some("a".into()));
        }
        stream(&mut progress, 5).await;
        assert_eq!(progress.check(true), Some(Rewrites));
    }
}
