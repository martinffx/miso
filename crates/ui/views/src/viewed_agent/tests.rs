use super::*;

/// Real stores whose root lists two children, `first` launched before `second`; the commands
/// the Agent receives come back on the receiver.
pub(crate) fn with_siblings() -> (
    Shared<AgentStore>,
    Shared<UiStore>,
    miso_ui_store::test_support::ActionReceiver,
    [uuid::Uuid; 2],
    miso_ui_store::test_support::LiveFixture,
) {
    use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
    let mut fixture = LiveFixture::new();
    let rx = fixture.receiver();
    let mut agent = fixture.store();
    let first = child_with_outcome(fixture.live.session(), "first-agent", None);
    let second = child_with_outcome(fixture.live.session(), "second-agent", None);
    publish_child(&mut fixture, &mut agent, first.clone());
    publish_child(&mut fixture, &mut agent, second.clone());
    let ids = [first.id(), second.id()];
    (Shared::new(agent), Shared::default(), rx, ids, fixture)
}

pub(crate) fn viewed(ui: &Shared<UiStore>) -> Option<uuid::Uuid> {
    ui.borrow().select(inspected)
}

/// Gives the list the keys and presses `keys` in it.
fn press(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, keys: &[Key]) {
    for key in keys {
        let ev = Event::Keyboard(tuirealm::event::KeyEvent::from(*key));
        assert!(agent_list_key(agent, ui, &ev), "{key:?} is the list's");
    }
}

fn cursor(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) -> Option<ListCursor> {
    ui.borrow()
        .select(|ui| highlighted(agent.borrow().state(), ui))
}

#[test]
fn down_and_up_step_the_cursor_and_up_from_main_leaves_the_list() {
    let (agent, ui, mut rx, [first, second], _fixture) = with_siblings();
    agent.borrow_mut().pin_root();
    ui.borrow_mut().dispatch(UiAction::FocusList);

    for (key, expected) in [
        (Key::Down, Some(ListCursor::Child(first))),
        (Key::Down, Some(ListCursor::Child(second))),
        (Key::Down, Some(ListCursor::Child(second))),
        (Key::Up, Some(ListCursor::Child(first))),
        (Key::Up, Some(ListCursor::Main)),
        (Key::Up, None),
    ] {
        press(&agent, &ui, &[key]);
        assert_eq!(cursor(&agent, &ui), expected);
        assert_eq!(viewed(&ui), None, "the view does not move");
    }
    assert!(rx.try_recv().is_err(), "moving sends nothing");
}

#[test]
fn a_cursor_on_a_child_the_root_does_not_list_is_on_the_viewed_agent() {
    let (agent, ui, _rx, [first, _], _fixture) = with_siblings();
    agent.borrow_mut().pin_root();
    ui.borrow_mut().dispatch(UiAction::Inspect(Some(first)));
    ui.borrow_mut().dispatch(UiAction::FocusList);
    ui.borrow_mut()
        .dispatch(UiAction::MoveListCursor(ListCursor::Child(
            uuid::Uuid::new_v4(),
        )));

    assert_eq!(cursor(&agent, &ui), Some(ListCursor::Child(first)));
    press(&agent, &ui, &[Key::Enter]);
    assert_eq!(viewed(&ui), Some(first));
}

#[test]
fn the_viewed_subagent_names_its_placeholder_and_labels_the_border_in_its_colour() {
    let (agent, _ui, _rx, [first, _], _fixture) = with_siblings();
    let theme = UiTheme::default();
    let agent = agent.borrow();

    let viewed = ViewedAgent::of(agent.state(), Some(first), &theme).unwrap();

    assert_eq!(viewed.placeholder(), "Message @first-agent…");
    assert!(
        ViewedAgent::of(agent.state(), None, &theme).is_none(),
        "main has none"
    );
    let border = viewed.border(30, Style::default());
    let text: String = border
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    assert_eq!(text, format!("─ first-agent label {}", "─".repeat(10)));
    assert_eq!(
        border.spans[1].style.fg,
        Some(identity_color("first-agent", None, &theme))
    );
    assert!(ViewedAgent::of(agent.state(), Some(uuid::Uuid::new_v4()), &theme).is_none());
}

#[test]
fn a_narrow_border_cuts_the_label_before_the_rule() {
    let (agent, _ui, _rx, [first, _], _fixture) = with_siblings();
    let viewed = ViewedAgent::of(agent.borrow().state(), Some(first), &UiTheme::default()).unwrap();
    for width in 0..=12u16 {
        let line = viewed.border(width, Style::default());
        let drawn: usize = line.spans.iter().map(Span::width).sum();
        assert!(drawn <= usize::from(width).max(3), "{width}: {drawn}");
    }
}
