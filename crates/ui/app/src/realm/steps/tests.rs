use super::*;
use miso_core::protocol::{AgentError, PreparationFailure, PreparationFailureReason};
use miso_core::todo::TodoItem;
use miso_core::todo::TodoStatus;
use miso_core::types::Session;
use miso_core::types::{Excerpt, UserMessage};
use miso_core::types::{apply_decider, apply_model};
use miso_ui_store::test_support::{LiveFixture, child_with_outcome, drain_load};

fn failure() -> Vec<PreparationFailure> {
    vec![PreparationFailure {
        token: "@missing".into(),
        reason: PreparationFailureReason::MissingFile,
    }]
}

/// A copy of `session` (same id) that `change` has altered.
fn moved(session: &Session, change: impl FnOnce(&mut Session)) -> Session {
    let mut next = session.clone();
    change(&mut next);
    next
}

fn todo(content: &str) -> TodoItem {
    TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    }
}

#[test]
fn a_prompt_appearing_where_none_was_closes_the_picker() {
    for kind in [
        WaitingKind::Approval,
        WaitingKind::Question,
        WaitingKind::PlanReview,
    ] {
        assert_eq!(
            prompt_moved(None, Some(kind)).map(|m| m.closes_picker),
            Some(true)
        );
    }
    // One prompt replacing another, or hiding, has no picker to close.
    let replaced = prompt_moved(Some(WaitingKind::Question), Some(WaitingKind::Approval));
    assert_eq!(replaced.map(|m| m.closes_picker), Some(false));
    assert_eq!(
        prompt_moved(Some(WaitingKind::Approval), None).map(|m| m.closes_picker),
        Some(false)
    );
}

#[test]
fn a_question_never_collapses_the_checklist_but_an_approval_after_one_does() {
    let collapses = |previous, now| prompt_moved(previous, now).map(|m| m.collapses_checklist);
    assert_eq!(collapses(None, Some(WaitingKind::Question)), Some(false));
    assert_eq!(
        collapses(Some(WaitingKind::Approval), Some(WaitingKind::Question)),
        Some(false)
    );
    assert_eq!(
        collapses(Some(WaitingKind::Question), Some(WaitingKind::Approval)),
        Some(true)
    );
    assert_eq!(collapses(None, Some(WaitingKind::Approval)), Some(true));
    assert_eq!(collapses(Some(WaitingKind::Approval), None), Some(false));
}

#[test]
fn an_unmoved_prompt_does_nothing() {
    assert_eq!(prompt_moved(None, None), None);
    let approval = Some(WaitingKind::Approval);
    assert_eq!(prompt_moved(approval, approval), None);
}

/// What moves from `previous` to `now`, as `observe_session` decides it.
fn between(previous: Option<&Session>, now: &Session) -> Moved {
    let none = Copies::default();
    between_holding(previous.map(|root| (root, &none)), now, &none)
}

/// `between`, with the Subagents' copies held before and now.
fn between_holding(previous: Option<(&Session, &Copies)>, now: &Session, copies: &Copies) -> Moved {
    let seen = previous.map(|(root, held)| (Excerpt::from(root), held.clone()));
    let now = &Excerpt::from(now);
    let children = copies_moved(seen.as_ref(), now, copies);
    let previous = seen.as_ref().map(|(root, _)| root);
    Moved {
        replaced: new_session(previous, now),
        checklist: checklist_collapses(previous, now),
        agents: agents(previous, now, children),
        prompts: agents(previous, now, children).delivery,
        restorations: restorations(previous, now),
        preparation: preparation(previous, now, children),
        error_inputs: turn_inputs(previous, now),
        hold_inputs: turn_inputs(previous, now),
    }
}

#[derive(Debug)]
struct Moved {
    replaced: bool,
    checklist: bool,
    agents: AgentsMoved,
    prompts: bool,
    restorations: bool,
    preparation: bool,
    error_inputs: bool,
    hold_inputs: bool,
}

impl Moved {
    fn nothing(&self) -> bool {
        !self.replaced
            && !self.checklist
            && !self.agents.children
            && !self.agents.delivery
            && !self.prompts
            && !self.restorations
            && !self.preparation
            && !self.error_inputs
            && !self.hold_inputs
    }
}

#[test]
fn the_project_servers_step_runs_for_a_new_root_or_a_new_summary_only() {
    use miso_core::config::{FileHash, ProjectServersSummary};
    let summary = |file: &[u8]| {
        Arc::new(ProjectServersSummary {
            hash: FileHash::of(file),
            answer: None,
            servers: Vec::new(),
        })
    };
    let asking = moved(&Session::default(), |s| {
        s.live_mut().set_project_servers(summary(b"a"))
    });

    assert!(
        project_servers_moved(None, &(&asking).into()),
        "a first root"
    );
    assert!(project_servers_moved(
        Some(&(&Session::default()).into()),
        &(&asking).into()
    ));
    let unrelated = moved(&asking, |s| {
        s.live_mut().set_tool_progress(
            uuid::Uuid::new_v4(),
            miso_core::tool::context::ToolProgress {
                started_at: None,
                text: String::new(),
                data: None,
            },
        )
    });
    assert!(!project_servers_moved(
        Some(&(&asking).into()),
        &(&unrelated).into()
    ));
    let changed = moved(&asking, |s| s.live_mut().set_project_servers(summary(b"b")));
    assert!(project_servers_moved(
        Some(&(&asking).into()),
        &(&changed).into()
    ));
    let answered = moved(&asking, |s| {
        s.live_mut()
            .set_project_servers(Arc::new(ProjectServersSummary {
                answer: Some(miso_core::config::ServerAnswer::Approved),
                ..(*summary(b"a")).clone()
            }))
    });
    assert!(
        project_servers_moved(Some(&(&asking).into()), &(&answered).into()),
        "an answer closes the question"
    );
}

#[test]
fn an_unchanged_session_moves_no_cursor() {
    let session = Session::default();
    assert!(between(Some(&session), &session.clone()).nothing());
}

#[test]
fn a_new_session_id_and_a_first_session_move_every_cursor() {
    let first = Session::default();
    let moved = between(None, &first);
    // A first Session is not a replacement.
    assert!(!moved.replaced);
    let every_slice = |moved: &Moved| {
        moved.agents.children
            && moved.agents.delivery
            && moved.prompts
            && moved.restorations
            && moved.preparation
            && moved.error_inputs
            && moved.hold_inputs
    };
    assert!(every_slice(&moved));
    assert!(moved.checklist);

    let replaced = between(Some(&first), &Session::default());
    assert!(replaced.replaced);
    assert!(every_slice(&replaced));
    assert!(replaced.checklist);
}

#[test]
fn the_session_id_compares_by_value() {
    let session = Session::default();
    // A new version of the same Session, however many times, is no replacement.
    let next = moved(&session, |s| s.live_mut().set_mode("plan"));
    assert!(!new_session(Some(&(&session).into()), &(&next).into()));
    assert!(!new_session(Some(&(&next).into()), &(&session).into()));
}

#[test]
fn an_error_moves_the_turn_inputs_only() {
    let old = Session::default();
    let new = moved(&old, |s| {
        s.live_mut().set_error(AgentError::Other("boom".into()))
    });
    let moved = between(Some(&old), &new);
    assert!(moved.error_inputs);
    assert!(moved.hold_inputs);
    assert!(!moved.prompts);
    assert!(!moved.preparation);
}

#[test]
fn a_preparation_batch_moves_the_preparation_and_the_turn_inputs() {
    let old = Session::default();
    let new = moved(&old, |s| {
        s.live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), failure())
    });
    let moved = between(Some(&old), &new);
    assert!(moved.preparation);
    assert!(moved.error_inputs);
}

#[test]
fn a_child_publish_moves_the_children_but_not_the_turn_inputs() {
    let root = Session::default();
    let mut fixture = LiveFixture::new();
    fixture.put_child(child_with_outcome(&root, "general", None));
    let mut store = fixture.store();
    drain_load(&mut store);
    store.pin_root();

    // The root is the same one: only the copies moved.
    let moved = between_holding(Some((&root, &Copies::default())), &root, store.copies());
    assert!(moved.agents.children);
    assert!(moved.agents.delivery);
    assert!(moved.prompts);
    assert!(moved.preparation);
    // Child progress must not release a held interruption.
    assert!(!moved.hold_inputs);
    assert!(!moved.error_inputs);
}

#[test]
fn a_new_turn_moves_the_turns_and_the_turn_inputs() {
    let old = Session::default();
    let new = moved(&old, |s| {
        apply_decider(s, |s| s.create_pending_user_turn(UserMessage::new("hi"))).unwrap();
    });
    let moved = between(Some(&old), &new);
    assert!(moved.agents.delivery);
    assert!(!moved.agents.children);
    assert!(moved.prompts);
    assert!(moved.hold_inputs);
    assert!(!moved.restorations);
}

#[test]
fn a_rejected_turn_moves_the_restorations() {
    let old = Session::default();
    let new = moved(&old, |s| {
        let id = apply_decider(s, |s| s.create_pending_user_turn(UserMessage::new("hi"))).unwrap();
        apply_decider(s, |s| s.reject_user_turn(id)).unwrap();
    });
    let moved = between(Some(&old), &new);
    assert!(moved.restorations);
    assert!(!moved.agents.children);
    assert!(!moved.preparation);
}

#[test]
fn the_restore_step_runs_when_restorations_moved_or_a_submission_settled() {
    let old = Session::default();
    let new = moved(&old, |s| {
        let id = apply_decider(s, |s| s.create_pending_user_turn(UserMessage::new("hi"))).unwrap();
        apply_decider(s, |s| s.reject_user_turn(id)).unwrap();
    });
    assert!(restore(Some(&(&old).into()), &(&new).into(), false));
    assert!(restore(Some(&(&old).into()), &(&old).into(), true));
    assert!(!restore(Some(&(&old).into()), &(&old).into(), false));
}

#[test]
fn a_model_change_moves_no_cursor() {
    let old = Session::default();
    let new = moved(&old, |s| apply_model(s, "openai/other".parse().unwrap()));
    assert!(between(Some(&old), &new).nothing());
}

#[test]
fn replaced_todos_do_not_collapse_the_checklist_and_neither_do_a_first_session_or_a_model_change() {
    let old = Session::default();
    let new = moved(&old, |s| s.todos_mut_for_test().push_back(todo("write")));
    assert!(!checklist_collapses(Some(&(&old).into()), &(&new).into()));
    // The same list again, in a new version of the Session: nothing to reset.
    let other = moved(&new, |s| apply_model(s, "openai/other".parse().unwrap()));
    assert!(!checklist_collapses(Some(&(&new).into()), &(&other).into()));
    // A first Session with todos replaces nothing.
    assert!(!checklist_collapses(None, &(&new).into()));
    // Another Session collapses.
    assert!(checklist_collapses(
        Some(&(&other).into()),
        &(&Session::default()).into()
    ));
}

#[test]
fn the_todo_list_compares_by_value_not_by_pointer() {
    let old = moved(&Session::default(), |s| {
        s.todos_mut_for_test().push_back(todo("a"));
        s.todos_mut_for_test().push_back(todo("b"));
    });
    // Equal content in a fresh allocation: the same list.
    let rebuilt = moved(&old, |s| {
        let items: Vec<_> = s.todos().iter().cloned().collect();
        *s.todos_mut_for_test() = items.into_iter().collect();
    });
    assert!(!rebuilt.todos().ptr_eq(old.todos()));
    assert!(!checklist_collapses(
        Some(&(&old).into()),
        &(&rebuilt).into()
    ));
    // Cleared todos collapse; a different list does not.
    let cleared = moved(&rebuilt, |s| s.todos_mut_for_test().clear());
    assert!(checklist_collapses(
        Some(&(&rebuilt).into()),
        &(&cleared).into()
    ));
    let again = moved(&cleared, |s| s.todos_mut_for_test().push_back(todo("c")));
    assert!(!checklist_collapses(
        Some(&(&cleared).into()),
        &(&again).into()
    ));
}
