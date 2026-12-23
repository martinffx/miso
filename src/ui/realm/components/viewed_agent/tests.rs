use super::*;

/// Real stores whose root lists two children, `first` launched before `second`; the commands
/// the Agent receives come back on the receiver.
pub(in crate::ui::realm::components) fn with_siblings() -> (
    Shared<AgentStore>,
    Shared<UiStore>,
    crate::ui::store::test_support::ActionReceiver,
    [uuid::Uuid; 2],
    crate::ui::store::test_support::LiveFixture,
) {
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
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

pub(in crate::ui::realm::components) fn viewed(ui: &Shared<UiStore>) -> Option<uuid::Uuid> {
    ui.borrow().select(inspected)
}

#[test]
fn stepping_with_no_rows_or_from_main_up_does_nothing() {
    let fixture = crate::ui::store::test_support::LiveFixture::new();
    let (agent, ui) = (Shared::new(fixture.store()), Shared::<UiStore>::default());
    for down in [true, false] {
        step_view(&agent, &ui, down);
        assert_eq!(viewed(&ui), None);
    }
    let (agent, ui, mut rx, _, _fixture) = with_siblings();
    step_view(&agent, &ui, false);
    assert_eq!(viewed(&ui), None, "Up in main stays in main");
    assert!(rx.try_recv().is_err(), "viewing sends nothing");
}

#[test]
fn down_and_up_step_the_rows_and_up_from_the_first_returns_to_main() {
    let (agent, ui, _rx, [first, second], _fixture) = with_siblings();

    step_view(&agent, &ui, true);
    assert_eq!(
        viewed(&ui),
        Some(first),
        "Down from main views the first row"
    );
    step_view(&agent, &ui, true);
    assert_eq!(viewed(&ui), Some(second));
    step_view(&agent, &ui, true);
    assert_eq!(viewed(&ui), Some(second), "Down on the last row stays");
    step_view(&agent, &ui, false);
    assert_eq!(viewed(&ui), Some(first));
    step_view(&agent, &ui, false);
    assert_eq!(viewed(&ui), None);
}

#[test]
fn up_or_down_from_a_child_without_a_row_returns_to_main() {
    for down in [true, false] {
        let (agent, ui, _rx, _, _fixture) = with_siblings();
        ui.borrow_mut()
            .dispatch(UiAction::Inspect(Some(uuid::Uuid::new_v4())));

        step_view(&agent, &ui, down);

        assert_eq!(viewed(&ui), None);
    }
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
