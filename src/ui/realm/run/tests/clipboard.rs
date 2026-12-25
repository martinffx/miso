//! The frame drains the clipboard, and quitting lets it go.

use super::*;
use crate::ui::realm::clipboard::{Clipboard, Delivery, TerminalCopy};
use crate::ui::store::ui::{CopyId, copy_notice};
use crate::ui::views::footer::CopyOutcome;
use std::cell::Cell;
use std::rc::Rc;

/// Has one copy to report, and says when it is let go.
struct Fake {
    finished: Vec<Delivery>,
    dropped: Rc<Cell<bool>>,
}

impl Clipboard for Fake {
    fn copy(&mut self, _text: String) -> CopyId {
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
            agent: crate::ui::store::test_support::detached(),
            terminal: None,
            theme: Default::default(),
            selection_metadata: StartupSelectionMetadata::default(),
            clock: Arc::new(move || now),
            wall_clock: Arc::new(|| chrono::DateTime::UNIX_EPOCH),
        },
        RuntimeParts {
            listener_cfg: Default::default(),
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
