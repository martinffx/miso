//! Ctrl+G through the Runtime, with a fake editor.

use super::*;
use crate::realm::editor::{Editor, ExternalEditor};
use crate::realm::frame_clock::InputGate;
use miso_core::keymap::Keymap;
use miso_core::types::{
    PlanDecision, PlanReview, apply_certain_decider, apply_decider, apply_start_assistant_turn,
};
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::path::Path;
use std::rc::Rc;
use tuirealm::event::{Key, KeyModifiers};

struct FakeEditor(Rc<RefCell<Vec<PathBuf>>>);

impl Editor for FakeEditor {
    fn edit(
        &mut self,
        path: &Path,
        _waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String> {
        self.0.borrow_mut().push(path.into());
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
    let editor = FakeEditor(Rc::clone(&edited));
    harness.model.editor = Some(ExternalEditor::new(
        editor,
        InputGate::default(),
        EventListenerCfg::default,
    ));
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let request = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "fp".to_owned(),
            "call_p".to_owned(),
            "plan",
            r#"{"action":"request_approval"}"#,
        )
    })
    .unwrap();
    let review_id = uuid::Uuid::new_v4();
    apply_decider(&mut session, |s| {
        s.request_plan_review(PlanReview {
            tool_item_id: request,
            review_id,
            path: "/tmp/plans/plan.md".into(),
            markdown: "# Plan".into(),
        })
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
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
