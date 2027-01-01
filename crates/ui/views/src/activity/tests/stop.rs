//! What the Activity Row says while the Daemon is stopped (`miso stop`): a line that stays on
//! show until the user sends something, and a failed wake shown as an error.

use super::*;
use miso_client::{Inbound, ServerMessage};
use miso_core::types::Session;
use miso_core::types::apply_start_assistant_turn;
use miso_ui_store::agent::DAEMON_STOPPED;

/// `session` with an assistant turn still streaming: stale work a stop leaves behind.
fn streaming() -> impl FnOnce(&mut Session) {
    |root| {
        apply_start_assistant_turn(root).unwrap();
    }
}

/// `row`'s rows at `width`, without the blank one above them.
fn rows(row: &mut ActivityRow, width: u16) -> Vec<String> {
    let height = row.desired_height(width);
    if height == 0 {
        return Vec::new();
    }
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| row.view(frame, frame.area()))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (1..height)
        .map(|y| {
            let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
            line.trim_end().to_string()
        })
        .collect()
}

/// A row over a root Session left streaming, and its store, stopped.
fn stopped_row() -> (ActivityRow, Shared<UiStore>, LiveFixture) {
    let (row, ui, fixture) = over_root(streaming());
    fixture
        .wire
        .arrive(Inbound::Message(ServerMessage::DaemonStopped));
    {
        let mut store = row.agent.borrow_mut();
        store.drain_inbound();
        store.pin_root();
    }
    assert!(row.agent.borrow().is_stopped());
    (row, ui, fixture)
}

#[test]
fn while_the_daemon_is_stopped_the_row_says_so_and_stays_on_show() {
    let (mut row, _ui, _fixture) = stopped_row();

    assert_eq!(rows(&mut row, 40), [DAEMON_STOPPED.to_string()]);
    // A second draw says the same: the line is not a notice the next frame consumes.
    assert_eq!(rows(&mut row, 40), [DAEMON_STOPPED.to_string()]);
}

#[test]
fn a_stopped_daemon_shows_over_the_stale_work_its_session_still_carries() {
    let (mut row, _ui, _fixture) = stopped_row();

    let drawn = rows(&mut row, 40);
    assert_eq!(drawn, [DAEMON_STOPPED.to_string()], "{drawn:?}");
    assert!(!drawn.join(" ").contains("working"), "{drawn:?}");
}

#[test]
fn a_failed_wake_shows_as_an_error_where_the_stopped_line_was() {
    let (mut row, _ui, fixture) = stopped_row();
    fixture
        .wire
        .wakes_with(Err("the daemon would not start".into()));

    assert!(
        row.agent
            .borrow_mut()
            .submit("hello".into(), SubmissionSource::Picker)
            .is_none()
    );

    let drawn = rows(&mut row, 60);
    assert_eq!(
        drawn,
        [
            "   ✗  error: could not start the daemon: the daemon would",
            "      not start",
        ],
        "{drawn:?}"
    );
}

#[test]
fn a_wake_that_succeeds_gives_the_row_back_to_the_turn() {
    let (mut row, _ui, fixture) = stopped_row();
    let fresh = Session::default();
    fixture
        .wire
        .wakes_with(Ok(miso_client::Snapshot::of(0, fresh, Vec::new())));

    assert!(
        row.agent
            .borrow_mut()
            .submit("hello".into(), SubmissionSource::Picker)
            .is_some()
    );

    let drawn = rows(&mut row, 40);
    assert!(!drawn.join(" ").contains(DAEMON_STOPPED), "{drawn:?}");
}

/// The row over a Viewed Agent whose Session is `change` applied to a Subagent's, stopped.
fn stopped_viewed_row(change: impl FnOnce(&mut Session)) -> ActivityRow {
    let mut fixture = LiveFixture::new();
    let mut store = fixture.store();
    let mut child = child_with_outcome(fixture.live.session(), "general", None);
    change(&mut child);
    let id = child.id();
    publish_child(&mut fixture, &mut store, child);
    let ui = Shared::new(UiStore::default());
    ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
    fixture
        .wire
        .arrive(Inbound::Message(ServerMessage::DaemonStopped));
    store.drain_inbound();
    store.pin_root();
    ActivityRow::new(Shared::new(store), ui, Shared::default())
}

#[test]
fn a_viewed_subagents_row_says_the_daemon_is_stopped_too() {
    let mut row = stopped_viewed_row(|child| {
        child
            .turns_mut_for_test()
            .push(miso_core::types::Turn::Assistant(
                miso_core::types::AssistantTurn::for_test(
                    miso_core::types::TurnStatus::Streaming,
                    chrono::DateTime::UNIX_EPOCH,
                    vec![],
                ),
            ));
    });

    assert_eq!(rows(&mut row, 40), [DAEMON_STOPPED.to_string()]);
}

/// A Subagent whose Session was never loaded says so as well: nothing else on its row would.
#[test]
fn a_viewed_subagent_that_never_loaded_says_the_daemon_is_stopped() {
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    let snapshot = miso_client::Snapshot::of(
        0,
        root,
        vec![miso_client::ListedSubagent::of(&child).expect("a Subagent")],
    );
    let open = miso_client::OpenParams {
        start: miso_client::OpenStart::New,
        cwd: "/work".into(),
        env: Default::default(),
    };
    let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
    wire.withholding_subagents();
    let mut store = AgentStore::remote(Box::new(wire.clone()), open, snapshot);
    wire.arrive(Inbound::Message(ServerMessage::DaemonStopped));
    store.drain_inbound();
    store.pin_root();
    store.observe_children();
    let ui = Shared::new(UiStore::default());
    ui.borrow_mut()
        .dispatch(UiAction::Inspect(Some(child.id())));
    let mut row = ActivityRow::new(Shared::new(store), ui, Shared::default());

    assert_eq!(rows(&mut row, 40), [DAEMON_STOPPED.to_string()]);
}
