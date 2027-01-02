use super::*;
use miso_core::protocol::AgentError;
use miso_core::test_support::child_with_outcome;
use miso_core::types::{Excerpt, RunOutcome, Session, apply_decider};

fn settled(running: &Session) -> Session {
    let mut child = running.clone();
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    child
}

/// A copy's Session, Assignment and whether it is settled.
type Version = (uuid::Uuid, u32, bool);

fn version(copy: &Excerpt) -> Version {
    let delegation = copy.delegation().expect("a Subagent");
    (
        copy.id(),
        delegation.assignment_number(),
        delegation.is_settled(),
    )
}

fn of(session: &Session) -> Version {
    version(&session.into())
}

fn held(copies: &Copies) -> Vec<Version> {
    copies.iter().map(version).collect()
}

#[test]
fn copies_keep_the_order_first_held_and_are_replaced_in_place() {
    let root = Session::new();
    let [mut first, second, third] =
        ["first", "second", "third"].map(|definition| child_with_outcome(&root, definition, None));
    let mut copies = Copies::default();
    for child in [&first, &second, &third] {
        copies.put(child.clone().into());
    }
    let before = copies.clone();

    first.live_mut().set_error(AgentError::Other("boom".into()));
    copies.put(first.clone().into());

    assert_eq!(held(&copies), [of(&first), of(&second), of(&third)]);
    assert!(copies.get(first.id()).unwrap().live().error().is_some());
    assert!(!copies.same(&before));
}

#[test]
fn putting_back_the_same_copy_changes_nothing() {
    let child = child_with_outcome(&Session::new(), "general", None);
    let mut copies = Copies::default();
    copies.put(child.clone().into());
    let before = copies.clone();

    copies.put(child.into());

    assert!(copies.same(&before));
}

#[test]
fn a_settled_copy_takes_its_next_assignment_but_no_late_running_version() {
    let running = child_with_outcome(&Session::new(), "general", None);
    let first = settled(&running);
    let mut second = first.clone();
    apply_decider(&mut second, |s| s.open_assignment()).unwrap();
    let mut copies = Copies::default();
    copies.put(first.clone().into());

    copies.put(running.into());
    assert_eq!(
        held(&copies),
        [of(&first)],
        "a late Assignment 0 is dropped"
    );

    copies.put(second.clone().into());
    assert_eq!(held(&copies), [of(&second)], "Assignment 1 is held running");
}
