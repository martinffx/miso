use super::*;

const BAR: CursorStyle = CursorStyle {
    shape: CursorShape::Bar,
    blink: true,
};

#[test]
fn the_cursor_row_sends_each_shape_and_shows_it_at_once() {
    for (steps, shape) in CursorShape::ALL.into_iter().enumerate() {
        let mut rig = rig(Some(state(|_| {})));
        down(&mut rig, 7);
        assert!(shows(&rig.draw(), "cursor: block"));
        rig.tap(Key::Enter);
        down(&mut rig, steps);
        rig.tap(Key::Enter);

        assert_eq!(rig.sent(), [Setting::Cursor(shape)]);
        let style = CursorStyle { shape, blink: true };
        assert_eq!(rig.ui.borrow().select(cursor_style), style);

        rig.publish(state(|state| saved(state, |saved| saved.cursor = style)));
        assert!(shows(&rig.draw(), &format!("cursor: {}", shape.as_str())));
    }
}

#[test]
fn turning_the_blink_off_keeps_the_shape() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.cursor = BAR)
    })));
    rig.ui.borrow_mut().dispatch(UiAction::Cursor(BAR));
    down(&mut rig, 8);
    assert!(shows(&rig.draw(), "cursor blink: on"));
    rig.tap(Key::Enter);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);

    assert_eq!(rig.sent(), [Setting::CursorBlink(false)]);
    let steady = CursorStyle {
        blink: false,
        ..BAR
    };
    assert_eq!(rig.ui.borrow().select(cursor_style), steady);
}
