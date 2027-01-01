//! Drafts a relaunch hands over, through the steps a frame runs.

use super::*;

#[test]
fn drafts_handed_over_by_a_relaunch_survive_the_first_session_seen() {
    let child = Some(uuid::Uuid::new_v4());
    let mut old = ComposerStore::new(Arc::default());
    old.edit("for main", 8);
    old.view(child);
    old.edit("for the child", 13);
    let mut rig = Rig::new();
    rig.composer.borrow_mut().import(old.export());

    rig.publish(|_| {});

    assert_eq!(rig.draft(), "for main");
    rig.composer.borrow_mut().view(child);
    assert_eq!(rig.draft(), "for the child");
}
