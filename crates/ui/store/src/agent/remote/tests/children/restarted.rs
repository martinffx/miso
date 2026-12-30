//! A Subagent that starts a later Assignment: its copy follows the log on from where it was.

use super::*;

/// The lines of a Subagent's log that has worked through two Assignments, `Created` first: usage
/// of 10 output tokens in the first, the outcome ending it, the next one opening, 7 in it.
pub(super) fn two_assignment_lines(child: &Session) -> Vec<LogLine> {
    use miso_core::types::{CallCost, CallUsage, ContextFill};
    let usage = |output| SessionEvent::UsageRecorded {
        model: None,
        usage: CallUsage {
            tokens: miso_core::provider::types::TokenCounts {
                output,
                ..Default::default()
            },
            cost: CallCost::Unknown,
            context: ContextFill {
                used: 1,
                window: None,
            },
        },
    };
    vec![
        created(child),
        line(2, usage(10)),
        line(
            3,
            SessionEvent::SessionSet(SessionField::DelegationOutcome(completed())),
        ),
        line(4, SessionEvent::SessionSet(SessionField::AssignmentOpened)),
        line(5, usage(7)),
    ]
}

pub(super) fn restarted_child_is_running_with_every_line_folded_once(
    world: &World,
    child: &Session,
) {
    let store = world.store.borrow();
    let view = self::child(store.state(), child.id()).expect("listed");
    assert_eq!(
        view.session().delegation().unwrap().assignment_number(),
        1,
        "the Subagent shows its second Assignment"
    );
    assert!(view.outcome().is_none(), "and shows it running");
    assert_eq!(view.session().usage().tokens.output, 17);
}

#[test]
fn a_failed_restart_stops_following_the_earlier_log_without_replacing_its_details() {
    use miso_core::types::{ContextBreakdown, ContextFill};
    let world = World::new();
    let child = world.child("general");
    let lines = two_assignment_lines(&child);
    let restarted = lines
        .iter()
        .fold(Session::default(), |s, line| s.fold(&line.event).unwrap());
    world.root_update(Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: restarted.delegation().unwrap().clone(),
        },
    });
    world.receive(
        child.id(),
        Update::Committed {
            lines: lines[..3].to_vec(),
        },
    );
    let earlier = world.root_copy().live().child(child.id()).unwrap().clone();
    let reported = restarted.apply_live(&LiveChange::ContextBreakdown(Some(Arc::new(
        ContextBreakdown {
            model: "openai/next".parse().unwrap(),
            fill: ContextFill {
                used: 1,
                window: None,
            },
            items: Vec::new(),
        },
    ))));
    world.end(
        &reported,
        RunOutcome::Failed {
            error: "write failed".into(),
            incomplete_response: String::new(),
        },
    );
    // Once the follow retires, only a new start can bring the next lines into the copy.
    world.receive(child.id(), Update::Committed { lines });
    let root = world.root_copy();
    let listed = root.live().child(child.id()).unwrap();
    assert_eq!(listed.delegation(), earlier.delegation());
    assert_eq!(listed.usage(), earlier.usage());
    assert!(listed.live().context_breakdown().is_none());
}

#[test]
fn a_restarted_child_follows_its_whole_log_again_over_its_earlier_copy() {
    let world = World::new();
    let child = world.child("general");
    world.start(&child);
    let lines = two_assignment_lines(&child);
    world.receive(
        child.id(),
        Update::Committed {
            lines: lines[1..3].to_vec(),
        },
    );
    world.end(&child, completed());
    assert!(world.held().contains(&child.id()));

    // The root announces it again and the Server catches the Client up from the log's start.
    world.root_update(Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        },
    });
    world.receive(child.id(), Update::Committed { lines });

    restarted_child_is_running_with_every_line_folded_once(&world, &child);
}

#[test]
fn a_restarted_child_follows_on_from_the_line_its_snapshot_copy_holds() {
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    let lines = two_assignment_lines(&child);
    let settled = lines[..3].iter().fold(Session::default(), |session, line| {
        session.fold(&line.event).unwrap()
    });
    let world = World::over(
        root,
        vec![ChildSnapshot {
            session_id: child.id(),
            seq: 3,
            session: over_the_wire(&settled),
            live: Vec::new(),
            provider_pause: None,
            context_breakdown: None,
        }],
    );
    assert!(
        world.listed().contains(&child.id()),
        "the settled child is listed"
    );

    world.root_update(Update::Live {
        after_seq: 0,
        change: LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        },
    });
    // The Server sends the log from its start; the Client takes only what it has not folded.
    world.receive(child.id(), Update::Committed { lines });

    restarted_child_is_running_with_every_line_folded_once(&world, &child);
}
