//! The frame drains the clipboard, and quitting lets it go.

use super::*;
use crate::realm::clipboard::{Clipboard, Delivery, TerminalCopy};
use miso_ui_components::footer::CopyOutcome;
use miso_ui_components::transcript::selection::Copied;
use miso_ui_store::ui::{CopyId, CopyResult, copy_notice, last_copy};
use std::cell::Cell;
use std::rc::Rc;

/// Has one copy to report, and says when it is let go.
pub(super) struct Fake {
    pub(super) finished: Vec<Delivery>,
    pub(super) dropped: Rc<Cell<bool>>,
}

impl Clipboard for Fake {
    fn copy(&mut self, _copied: Copied) -> CopyId {
        CopyId(0)
    }

    fn finished(&mut self) -> Vec<Delivery> {
        std::mem::take(&mut self.finished)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

#[test]
fn a_frame_reports_a_finished_copy_and_quit_lets_the_clipboard_go() {
    let now = Instant::now();
    let mut runtime = Runtime::<RealmTerminal>::build(
        RuntimeOpts {
            agent: miso_ui_store::test_support::detached(),
            terminal: None,
            theme: Default::default(),
            selection_metadata: StartupSelectionMetadata::default(),
            clock: Arc::new(move || now),
            wall_clock: Arc::new(|| chrono::DateTime::UNIX_EPOCH),
            frame_busy: Default::default(),
        },
        RuntimeParts {
            listener_cfg: Default::default(),
            editor_name: "vi".into(),
            publisher: None,
        },
    )
    .unwrap();
    let dropped = Rc::new(Cell::new(false));
    *runtime.clipboard.borrow_mut() = Some(Box::new(Fake {
        finished: vec![Delivery {
            id: CopyId(0),
            native: Ok(()),
            terminal: TerminalCopy::NotAsked,
        }],
        dropped: dropped.clone(),
    }));

    runtime.begin_frame();

    assert_eq!(
        runtime
            .ui
            .borrow()
            .select(|ui| copy_notice(ui, now).map(|result| result.outcome.clone())),
        Some(CopyOutcome::Copied)
    );
    assert!(!dropped.get());
    runtime.request_quit();
    runtime.run().unwrap();
    assert!(dropped.get());
}

#[test]
fn a_frame_writes_the_terminal_and_tells_the_store_it_was_sent() {
    const SEQUENCE: &str = "\x1b]52;c;aGVsbG8=\x07";
    let mut harness = UiHarness::new();
    *harness.model.clipboard.borrow_mut() = Some(Box::new(Fake {
        finished: vec![Delivery {
            id: CopyId(3),
            native: Err("no display".into()),
            terminal: TerminalCopy::Write(SEQUENCE.into()),
        }],
        dropped: Default::default(),
    }));

    harness.model.begin_frame();

    assert_eq!(
        harness.model.terminal.as_ref().unwrap().clipboard,
        [SEQUENCE]
    );
    assert_eq!(
        harness
            .model
            .ui
            .borrow()
            .select(|ui| last_copy(ui).cloned()),
        Some(CopyResult {
            id: CopyId(3),
            outcome: CopyOutcome::SentToTerminal
        })
    );
}
