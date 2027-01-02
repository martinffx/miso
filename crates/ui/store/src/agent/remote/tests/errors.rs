//! The error line while turns are loaded: a load changes which turns are held, not the error.

use super::windows::{load_older, long_session, over};
use super::*;
use crate::turn::{SessionTurnMemo, TurnState, shown_turn};

fn error_changes(rig: &mut Rig, message: Option<&str>) {
    let change = LiveChange::Error(message.map(|m| AgentError::Other(m.into())));
    rig.update(Update::Live {
        after_seq: 0,
        change,
    });
}

#[test]
fn the_restart_notice_of_the_first_attach_stays_over_a_load() {
    let session = long_session(40);
    let wire = FakeConnection::default();
    let root = session.id();
    wire.holding_root(0, session.clone());
    let notice = LiveChange::Error(Some(AgentError::Other("/restart to update".into())));
    let attached = snapshot(session.apply_live(&notice));
    let store = AgentStore::remote(Box::new(wire.clone()), open(), attached);
    let mut rig = Rig { store, wire, root };
    rig.store.pin_root();

    load_older(&mut rig);

    assert_eq!(shown_error(&rig).as_deref(), Some("/restart to update"));
}

#[test]
fn a_dismissed_error_stays_dismissed_over_a_load() {
    let mut rig = over(long_session(40));
    error_changes(&mut rig, Some("boom"));
    let mut state = TurnState::default();
    state.dismissed_error = rig.session().live().error().cloned();

    load_older(&mut rig);

    let shown = shown_turn(&rig.store, &state, &mut SessionTurnMemo::default());
    assert_eq!(shown.summary, shown.own);
}

#[test]
fn a_cleared_error_of_the_store_does_not_return_with_a_load() {
    let mut rig = over(long_session(40));
    assert!(rig.store.set_yolo(true));
    let call = rig.calls().last().expect("the request").id;
    rig.reply(
        call,
        Reply::Rejected {
            reason: Rejection::NotIdle,
        },
    );
    assert!(shown_error(&rig).is_some());
    // The next submit clears it.
    error_changes(&mut rig, None);

    load_older(&mut rig);

    assert_eq!(shown_error(&rig), None);
}

#[test]
fn an_error_raised_or_cleared_while_a_load_is_out_stands_after_it() {
    for (before, during) in [(None, Some("late")), (Some("early"), None)] {
        let mut rig = over(long_session(40));
        error_changes(&mut rig, before);
        let gap = rig.session().turns()[0].id();
        rig.store.load_edge(rig.root, gap, false);
        // The update arrives behind the reply already queued.
        error_changes(&mut rig, during);

        assert_eq!(rig.session().turns().len(), 40);
        assert_eq!(shown_error(&rig).as_deref(), during);
    }
}
