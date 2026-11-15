use crate::agent::shell_permissions::ShellPermissions;
use std::sync::Arc;

/// Wakes when the shell rules this loop reads change. A closed `watch` channel (the writer is
/// gone) makes `changed()` return immediately forever, which would spin a biased `select!`, so
/// the watch disables itself after the first such error.
pub(super) struct RuleWatch {
    receiver:
        Option<tokio::sync::watch::Receiver<Arc<crate::agent::shell_permissions::ShellRules>>>,
}

impl RuleWatch {
    pub(super) fn new(reader: Option<&ShellPermissions>) -> Self {
        let receiver = reader.map(|reader| {
            let mut receiver = reader.subscribe();
            // Changes before this loop started are already reflected in what it reads.
            receiver.borrow_and_update();
            receiver
        });
        Self { receiver }
    }

    pub(super) fn is_active(&self) -> bool {
        self.receiver.is_some()
    }

    /// True when the rules changed; false when the writer is gone, after which this watch is
    /// inactive and pends forever.
    pub(super) async fn changed(&mut self) -> bool {
        let Some(receiver) = self.receiver.as_mut() else {
            return std::future::pending().await;
        };
        if receiver.changed().await.is_ok() {
            true
        } else {
            self.receiver = None;
            false
        }
    }
}
