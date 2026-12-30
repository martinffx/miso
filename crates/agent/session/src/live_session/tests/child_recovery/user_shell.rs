//! Reopening a root that crashed while a command ran in one of its Subagents: the command is
//! recorded as failed and never run again, its turn is Recorded for the Subagent's next call, and
//! its `!cmd` text is not restored to anyone's Composer.

use super::*;
use miso_core::types::{ToolItemStatus, UserTurnStatus};

/// A Subagent of `root` with an open Assignment and a command a crash left running.
fn running_command(root: &Session) -> Session {
    let mut child = delegated(finalized_session("assignment"), root.id());
    apply_certain_decider(&mut child, |s| s.begin_user_shell_call("touch marker"));
    child
}

fn shell_status(session: &Session) -> Option<ToolItemStatus> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .find_map(|user| user.tool_items().iter().find(|t| t.name() == "shell"))
        .map(|tool| tool.status())
}

#[tokio::test]
async fn a_command_a_crash_left_running_is_interrupted_its_turn_recorded_and_its_text_not_restored()
{
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let root = Session::default();
    seed(&store, &root);
    let child = running_command(&root);
    let started = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    started.close().await.unwrap();

    let (settled, draft) = recover_children_in_draft(&store, root.id());

    assert_eq!(settled.len(), 1, "the Subagent's Assignment is settled");
    let recovered = store.read_child(root.id(), child.id()).unwrap().session;
    assert_eq!(shell_status(&recovered), Some(ToolItemStatus::Interrupted));
    let statuses: Vec<_> = recovered
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .map(|user| user.status())
        .collect();
    assert_eq!(statuses.last(), Some(&UserTurnStatus::Recorded));
    assert!(matches!(
        recovered.delegation().unwrap().outcome(),
        Some(miso_core::types::RunOutcome::Interrupted { .. })
    ));
    assert!(
        recovered.pending_restorations().is_empty(),
        "the command's text is not restored: {:?}",
        recovered.pending_restorations()
    );
    assert!(draft.session().pending_restorations().is_empty());

    // Reopening again changes nothing.
    let again = recover_children_of(&store, root.id());
    assert_eq!(again[0].session, recovered);
}
