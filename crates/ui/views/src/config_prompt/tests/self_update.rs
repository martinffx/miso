use super::*;
use miso_core::config::SelfUpdateSetting;

#[test]
fn the_update_row_shows_the_saved_value_and_sends_the_choice() {
    let mut rig = rig(Some(state(|_| {})));
    down(&mut rig, 8);
    let screen = rig.draw();
    assert!(shows(&screen, "update: ask"), "{screen:?}");

    rig.tap(Key::Enter);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);

    assert_eq!(rig.sent(), [Setting::SelfUpdate(SelfUpdateSetting::Off)]);
    rig.publish(state(|state| {
        saved(state, |saved| saved.update = SelfUpdateSetting::Off)
    }));
    assert!(shows(&rig.draw(), "update: off"));
}
