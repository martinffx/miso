use super::*;
use miso_core::view_state::Verbosity;
use miso_ui_store::ui::verbosity;

fn tap_narrow(rig: &mut Rig, code: Key) -> Vec<String> {
    rig.wait(Duration::from_secs(1));
    rig.prompt.on_key(&KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    });
    test_support::rows(36, 16, |frame| rig.prompt.view(frame, frame.area()))
}

#[test]
fn the_verbosity_row_shows_the_saved_level_and_sends_each_choice() {
    for (steps, level) in Verbosity::ALL.into_iter().rev().enumerate() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.verbosity = Verbosity::Verbose)
        })));
        down(&mut rig, 5);
        let screen = tap_narrow(&mut rig, Key::Down);
        assert!(shows(&screen, "verbosity: verbose"), "{screen:?}");
        assert!(shows(&screen, RESTART), "{screen:?}");
        tap_narrow(&mut rig, Key::Enter);
        for _ in 0..steps {
            tap_narrow(&mut rig, Key::Up);
        }
        tap_narrow(&mut rig, Key::Enter);
        assert_eq!(rig.sent(), [Setting::Verbosity(level)]);
        rig.publish(state(|state| saved(state, |saved| saved.verbosity = level)));
        assert!(shows(
            &rig.draw(),
            &format!("verbosity: {}", level.as_str())
        ));
        assert_eq!(rig.ui.borrow().select(verbosity), Verbosity::Normal);
    }
}

#[test]
fn a_failed_verbosity_save_keeps_focus_on_the_general_row() {
    let mut rig = rig(Some(state(|_| {})));
    down(&mut rig, 6);
    rig.tap(Key::Enter);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [Setting::Verbosity(Verbosity::Verbose)]);
    rig.publish(state(|state| {
        state.save_error = Some(Arc::new((SettingKey::Verbosity, "read-only".into())));
    }));
    assert!(shows(&rig.draw(), "Not saved: read-only"));
    rig.tap(Key::Enter);
    let choices = rig.draw();
    for level in Verbosity::ALL {
        assert!(shows(&choices, level.as_str()), "{choices:?}");
    }
    rig.tap(Key::Esc);
    go_to(&mut rig, 1);
    assert!(!shows(&rig.draw(), "Not saved"));
}
