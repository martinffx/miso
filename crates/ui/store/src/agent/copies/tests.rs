use super::*;
use miso_core::protocol::AgentError;
use miso_core::test_support::child_with_outcome;
use miso_core::types::{RunOutcome, apply_decider};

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

fn held(copies: &Copies) -> Vec<&Session> {
    copies.iter().collect()
}

#[test]
fn copies_keep_the_order_first_held_and_are_replaced_in_place() {
    let root = Session::new();
    let [mut first, second, third] =
        ["first", "second", "third"].map(|definition| child_with_outcome(&root, definition, None));
    let mut copies = Copies::default();
    for child in [&first, &second, &third] {
        copies.put(child.clone());
    }
    let before = copies.clone();

    first.live_mut().set_error(AgentError::Other("boom".into()));
    copies.put(first.clone());

    assert_eq!(held(&copies), [&first, &second, &third]);
    assert!(copies.get(first.id()).unwrap().live().error().is_some());
    assert!(!copies.same(&before));
}

#[test]
fn putting_back_the_same_copy_changes_nothing() {
    let child = child_with_outcome(&Session::new(), "general", None);
    let mut copies = Copies::default();
    copies.put(child.clone());
    let before = copies.clone();

    copies.put(child);

    assert!(copies.same(&before));
}

#[test]
fn a_settled_copy_takes_its_next_assignment_but_no_late_running_version() {
    let running = child_with_outcome(&Session::new(), "general", None);
    let first = settled(&running);
    let mut second = first.clone();
    apply_decider(&mut second, |s| s.open_assignment()).unwrap();
    let mut copies = Copies::default();
    copies.put(first.clone());

    copies.put(running);
    assert_eq!(held(&copies), [&first], "a late Assignment 0 is dropped");

    copies.put(second.clone());
    assert_eq!(held(&copies), [&second], "Assignment 1 is held running");
}
