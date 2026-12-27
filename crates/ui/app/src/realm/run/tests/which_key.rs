use super::*;
use miso_core::keymap::Chord;
use miso_ui_store::ui::UiAction;

fn leader_pending(model: &Runtime<FakeTerminal>) {
    let chord: Chord = "ctrl+x".parse().unwrap();
    model.ui.borrow_mut().dispatch(UiAction::KeyPending(chord));
}

#[test]
fn a_pending_prefix_shows_which_key_in_the_status_slot_until_it_clears() {
    let mut model = test_model();
    let idle = frame_text(&mut model);
    assert!(!idle.contains("Choose the active model"), "{idle}");

    leader_pending(&model);
    let shown = frame_text(&mut model);
    assert!(shown.contains("m  Choose the active model"), "{shown}");
    assert!(
        !shown.contains("Model:"),
        "which-key takes the Status Bar's place: {shown}"
    );

    model.ui.borrow_mut().dispatch(UiAction::ClearPending);
    let cleared = frame_text(&mut model);
    assert!(!cleared.contains("Choose the active model"), "{cleared}");
    assert_eq!(cleared, idle);
}
