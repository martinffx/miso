//! Ctrl+G through the Runtime, with a fake editor.

use super::*;
use crate::realm::editor::{Editor, ExternalEditor};
use crate::realm::frame_clock::InputGate;
use miso_core::keymap::Keymap;
use miso_core::types::PlanDecision;
use miso_ui_store::test_support::ask_plan_review;
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use tuirealm::event::{Key, KeyModifiers};

/// Records each path, and ends the run it was opened from.
struct FakeEditor(Rc<RefCell<Vec<PathBuf>>>, Arc<AtomicBool>);

impl Editor for FakeEditor {
    fn edit(
        &mut self,
        path: &Path,
        _waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String> {
        self.0.borrow_mut().push(path.into());
        self.1.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn ctrl_g_opens_the_reviewed_draft_even_when_the_keymap_binds_it() {
    let mut harness = UiHarness::new();
    let table = toml::from_str("\"verbose.toggle\" = \"ctrl+g\"").unwrap();
    let keymap = Arc::new(Keymap::parse(Some(&table)).unwrap());
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::Keymap(keymap));
    let edited = Rc::default();
    let editor = FakeEditor(Rc::clone(&edited), Arc::default());
    harness.model.editor = Some(ExternalEditor::new(
        editor,
        InputGate::default(),
        EventListenerCfg::default,
    ));
    let mut session = Session::default();
    ask_plan_review(&mut session, "/tmp/plans/plan.md", "# Plan");
    let review_id = session.plan_review().unwrap().review_id;
    harness.root(session);
    harness.frame();
    let detail = harness
        .model
        .ui
        .borrow()
        .select(miso_ui_store::ui::verbosity);

    harness.key_with_modifiers(Key::Char('g'), KeyModifiers::CONTROL);
    harness.model.open_editor().unwrap();

    assert_eq!(*edited.borrow(), [PathBuf::from("/tmp/plans/plan.md")]);
    assert!(matches!(
        harness.commands().as_slice(),
        [Action::PlanDecision {
            review_id: sent,
            decision: PlanDecision::Refresh,
            ..
        }] if *sent == review_id
    ));
    let now = harness
        .model
        .ui
        .borrow()
        .select(miso_ui_store::ui::verbosity);
    assert_eq!(now, detail);
}

#[test]
fn the_run_loop_opens_the_editor_a_key_asked_for() {
    let mut harness = UiHarness::new();
    let edited = Rc::default();
    let quit = Arc::new(AtomicBool::new(false));
    harness.model.set_external_quit(quit.clone());
    harness.model.editor = Some(ExternalEditor::new(
        FakeEditor(Rc::clone(&edited), quit.clone()),
        InputGate::default(),
        EventListenerCfg::default,
    ));
    let mut session = Session::default();
    ask_plan_review(&mut session, "/tmp/plans/plan.md", "# Plan");
    harness.root(session);
    harness.frame();
    harness.key_with_modifiers(Key::Char('g'), KeyModifiers::CONTROL);
    // A loop that never opens the editor ends too, and fails below.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        quit.store(true, Ordering::SeqCst);
    });

    harness.model.run_loop().unwrap();

    assert_eq!(*edited.borrow(), [PathBuf::from("/tmp/plans/plan.md")]);
}
