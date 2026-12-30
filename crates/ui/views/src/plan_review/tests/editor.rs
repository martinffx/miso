use super::*;
use miso_core::keymap::Keymap;
use miso_ui_store::agent::ReviewKey;

impl Rig {
    fn ctrl_g(&mut self) {
        self.press_with(Key::Char('g'), KeyModifiers::CONTROL);
    }

    fn requested(&self) -> Option<ReviewKey> {
        self.ui.borrow().select(|ui| ui.edit_plan)
    }

    fn shown(&self) -> ReviewKey {
        self.agent.borrow().shown_plan_review().unwrap().0
    }
}

#[test]
fn ctrl_g_asks_to_edit_the_review_on_screen_and_sends_nothing() {
    let mut rig = Rig::ready();

    rig.ctrl_g();

    assert_eq!(rig.requested(), Some(rig.shown()));
    assert_eq!(rig.sent(), None);
}

#[test]
fn ctrl_g_does_nothing_while_a_decision_is_in_flight() {
    let mut rig = Rig::ready();
    rig.press(Key::Enter);
    rig.sent();

    rig.ctrl_g();

    assert_eq!(rig.requested(), None);
}

#[test]
fn ctrl_g_beats_a_binding_of_the_text_editor() {
    let mut rig = Rig::ready();
    let table = toml::from_str("\"composer.newline\" = \"ctrl+g\"").unwrap();
    let keymap = Arc::new(Keymap::parse(Some(&table)).unwrap());
    rig.ui.borrow_mut().dispatch(UiAction::Keymap(keymap));
    let (clock, now): (Clock, _) = test_support::test_clock();
    rig.view = PlanReviewView::new(rig.agent.clone(), rig.ui.clone(), clock, "vi".into());
    rig.now = now;
    rig.arm();
    rig.press(Key::Down);
    rig.press(Key::Down);
    rig.type_text("ab");

    rig.ctrl_g();
    rig.type_text("c");

    assert_eq!(rig.requested(), Some(rig.shown()));
    assert!(rig.draw().iter().any(|row| row.contains("abc")));
}

#[test]
fn the_wait_before_approval_starts_again_after_the_editor() {
    let mut rig = Rig::ready();

    rig.view.on(&Event::Keyboard(KeyEvent {
        code: Key::Char('g'),
        modifiers: KeyModifiers::CONTROL,
    }));
    rig.wait();
    rig.draw();
    rig.press(Key::Enter);

    assert_eq!(rig.sent(), None, "a key held through the editor approved");
    rig.wait();
    rig.press(Key::Enter);
    assert!(rig.sent().is_some());
}

#[test]
fn the_footer_names_the_editor_and_keeps_the_way_out_when_narrow() {
    let mut rig = Rig::with("/home/user/.miso/plans/add-the-thing.md", &plan(3));
    let (clock, _) = test_support::test_clock();
    rig.view = PlanReviewView::new(rig.agent.clone(), rig.ui.clone(), clock, "nvim".into());

    let wide = rig.screen(100, 20);
    assert_eq!(
        wide.last().unwrap().trim_end(),
        "ctrl+g to edit in nvim · /home/user/.miso/plans/add-the-thing.md · esc to cancel"
    );
    let shorter = rig.screen(66, 20);
    assert_eq!(
        shorter.last().unwrap().trim_end(),
        "ctrl+g to edit in nvim · add-the-thing.md · esc to cancel"
    );
    let narrow = rig.screen(45, 20);
    assert_eq!(narrow[narrow.len() - 2].trim_end(), "add-the-thing.md");
    assert_eq!(
        narrow.last().unwrap().trim_end(),
        "ctrl+g to edit in nvim · esc to cancel"
    );
    let narrowest = rig.screen(24, 30);
    let end: Vec<&str> = narrowest[narrowest.len() - 2..]
        .iter()
        .map(|row| row.trim_end())
        .collect();
    assert_eq!(end, ["ctrl+g to edit in nvim", "esc to cancel"]);
}
