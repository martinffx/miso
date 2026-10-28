//! What a publish changed, as a pure value over two Sessions. Each method says whether one slice
//! of the Session is not the same as before, so the Model runs an effect only for the slices that
//! moved.

use crate::agent::types::{Item, Session, ToolItemStatus, Turn};
use crate::identity::Same;
use std::sync::Arc;

/// The Session before (none for the first) and the Session now. A replaced Session (a new id)
/// changes every slice.
pub(super) struct SessionDelta<'a> {
    pub(super) old: Option<&'a Session>,
    pub(super) new: &'a Session,
}

impl SessionDelta<'_> {
    fn slice_moved(&self, same: impl Fn(&Session, &Session) -> bool) -> bool {
        self.old
            .is_none_or(|old| old.id() != self.new.id() || !same(old, self.new))
    }

    /// The Agent switched to another Session (a first Session is not a replacement).
    pub(super) fn replaced(&self) -> bool {
        self.old.is_some_and(|old| old.id() != self.new.id())
    }

    pub(super) fn todos_changed(&self) -> bool {
        self.slice_moved(|a, b| crate::identity::same_vec(a.todos(), b.todos()))
    }

    /// The todos were replaced: their content differs, or a `todo` tool call settled (which
    /// replaces them even with identical ones). A first Session replaces nothing.
    pub(super) fn todos_replaced(&self) -> bool {
        let Some(old) = self.old else {
            return false;
        };
        old.id() == self.new.id()
            && ((self.todos_changed() && old.todos() != self.new.todos())
                || (self.turns_changed()
                    && completed_todo_calls(old) != completed_todo_calls(self.new)))
    }

    pub(super) fn turns_changed(&self) -> bool {
        self.slice_moved(|a, b| crate::identity::same_vec_by(a.turns(), b.turns(), Arc::ptr_eq))
    }

    pub(super) fn children_changed(&self) -> bool {
        self.slice_moved(|a, b| {
            crate::identity::same_vec_by(
                a.live().children(),
                b.live().children(),
                |(id, x), (other, y)| id == other && x.same(y),
            )
        })
    }

    pub(super) fn restorations_changed(&self) -> bool {
        self.slice_moved(|a, b| {
            crate::identity::same_vec(a.pending_restorations(), b.pending_restorations())
        })
    }

    pub(super) fn error_changed(&self) -> bool {
        self.slice_moved(|a, b| a.live().error().cloned().same(&b.live().error().cloned()))
    }

    pub(super) fn submission_changed(&self) -> bool {
        self.slice_moved(|a, b| {
            a.live()
                .submission()
                .cloned()
                .same(&b.live().submission().cloned())
        })
    }

    /// The root's own prompt failures.
    fn root_prompt_failures_changed(&self) -> bool {
        self.slice_moved(|a, b| {
            crate::identity::same_map(a.live().prompt_failures(), b.live().prompt_failures())
        })
    }

    /// The root's preparation batch: each batch has its own epoch.
    fn preparation_epoch_changed(&self) -> bool {
        self.slice_moved(|a, b| a.live().preparation_epoch() == b.live().preparation_epoch())
    }

    /// The root's or a child's preparation failures.
    pub(super) fn preparation_changed(&self) -> bool {
        self.slice_moved(|a, b| {
            a.live().preparation_epoch() == b.live().preparation_epoch()
                && crate::identity::same_vec(
                    a.live().preparation_failures(),
                    b.live().preparation_failures(),
                )
        }) || self.children_changed()
    }

    /// The root's or a child's prompt failures.
    pub(super) fn prompt_failures_changed(&self) -> bool {
        self.root_prompt_failures_changed() || self.children_changed()
    }

    /// What `derive_turn` reads. A child's progress is none of it, so it must not release a held
    /// interruption.
    pub(super) fn turn_inputs_changed(&self) -> bool {
        self.turns_changed()
            || self.error_changed()
            || self.submission_changed()
            || self.root_prompt_failures_changed()
            || self.preparation_epoch_changed()
    }
}

/// How many `todo` tool calls have settled.
fn completed_todo_calls(session: &Session) -> usize {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant.items()),
            _ => None,
        })
        .flatten()
        .filter(|item| {
            matches!(&***item,
                Item::Tool(tool) if tool.name() == "todo" && tool.status() == ToolItemStatus::Completed)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{
        AcceptedSubmission, AgentError, PreparationFailure, PreparationFailureReason,
    };
    use crate::agent::types::{PromptFailure, PromptKey, UserMessage};

    fn failure() -> Vec<PreparationFailure> {
        vec![PreparationFailure {
            token: "@missing".into(),
            reason: PreparationFailureReason::MissingFile,
        }]
    }

    fn delta<'a>(old: &'a Session, new: &'a Session) -> SessionDelta<'a> {
        SessionDelta {
            old: Some(old),
            new,
        }
    }

    /// A copy of `session` (same id) that `change` has altered.
    fn moved(session: &Session, change: impl FnOnce(&mut Session)) -> Session {
        let mut next = session.clone();
        change(&mut next);
        next
    }

    #[test]
    fn an_unchanged_session_moves_no_slice() {
        let session = Session::default();
        let same = session.clone();
        let delta = delta(&session, &same);
        assert!(!delta.replaced());
        assert!(!delta.todos_changed());
        assert!(!delta.turns_changed());
        assert!(!delta.children_changed());
        assert!(!delta.restorations_changed());
        assert!(!delta.error_changed());
        assert!(!delta.submission_changed());
        assert!(!delta.preparation_changed());
        assert!(!delta.prompt_failures_changed());
        assert!(!delta.turn_inputs_changed());
    }

    #[test]
    fn a_new_session_id_and_a_first_session_move_every_slice() {
        let old = Session::default();
        let new = Session::default();
        let replaced = delta(&old, &new);
        assert!(replaced.replaced());
        let first = SessionDelta {
            old: None,
            new: &new,
        };
        assert!(!first.replaced());
        for delta in [replaced, first] {
            assert!(delta.todos_changed());
            assert!(delta.turns_changed());
            assert!(delta.children_changed());
            assert!(delta.restorations_changed());
            assert!(delta.error_changed());
            assert!(delta.submission_changed());
            assert!(delta.preparation_changed());
            assert!(delta.prompt_failures_changed());
            assert!(delta.turn_inputs_changed());
        }
    }

    #[test]
    fn an_error_moves_the_error_and_the_turn_inputs_only() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.live_mut().set_error(AgentError::Other("boom".into()))
        });
        let delta = delta(&old, &new);
        assert!(delta.error_changed());
        assert!(delta.turn_inputs_changed());
        assert!(!delta.turns_changed());
        assert!(!delta.submission_changed());
        assert!(!delta.preparation_changed());
    }

    #[test]
    fn a_preparation_batch_moves_the_epoch_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().set_preparation_failures(failure()));
        let delta = delta(&old, &new);
        assert!(delta.preparation_epoch_changed());
        assert!(delta.preparation_changed());
        assert!(delta.turn_inputs_changed());
        assert!(!delta.error_changed());
    }

    #[test]
    fn a_child_publish_moves_children_but_not_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().put_child(Session::default()));
        let delta = delta(&old, &new);
        assert!(delta.children_changed());
        assert!(delta.preparation_changed());
        assert!(delta.prompt_failures_changed());
        // Child progress must not release a held interruption.
        assert!(!delta.turn_inputs_changed());
        assert!(!delta.turns_changed());
        assert!(!delta.error_changed());
        assert!(!delta.submission_changed());
    }

    #[test]
    fn a_new_turn_moves_the_turns_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
        });
        let delta = delta(&old, &new);
        assert!(delta.turns_changed());
        assert!(delta.turn_inputs_changed());
        assert!(!delta.restorations_changed());
        assert!(!delta.children_changed());
    }

    #[test]
    fn a_rejected_turn_moves_the_restorations() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let id = s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
            s.reject_user_turn(id).unwrap();
        });
        let delta = delta(&old, &new);
        assert!(delta.restorations_changed());
        assert!(!delta.children_changed());
        assert!(!delta.error_changed());
    }

    #[test]
    fn a_submission_outcome_moves_the_submission_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.live_mut()
                .set_submission(uuid::Uuid::new_v4(), Ok(AcceptedSubmission::UserTurn))
        });
        let delta = delta(&old, &new);
        assert!(delta.submission_changed());
        assert!(delta.turn_inputs_changed());
        assert!(!delta.error_changed());
        assert!(!delta.turns_changed());
    }

    #[test]
    fn a_root_prompt_failure_moves_the_prompt_failures_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let session_id = s.id();
            s.live_mut().fail_prompt(
                PromptKey {
                    session_id,
                    tool_item_id: uuid::Uuid::new_v4(),
                },
                PromptFailure::Question(AgentError::Other("no".into())),
            )
        });
        let delta = delta(&old, &new);
        assert!(delta.prompt_failures_changed());
        assert!(delta.turn_inputs_changed());
        assert!(!delta.children_changed());
        assert!(!delta.preparation_changed());
    }

    #[test]
    fn a_model_change_moves_no_guarded_slice() {
        let old = Session::default();
        let new = moved(&old, |s| s.set_model("openai/other".parse().unwrap()));
        let delta = delta(&old, &new);
        assert!(!delta.replaced());
        assert!(!delta.todos_changed());
        assert!(!delta.turns_changed());
        assert!(!delta.children_changed());
        assert!(!delta.restorations_changed());
        assert!(!delta.error_changed());
        assert!(!delta.submission_changed());
        assert!(!delta.preparation_changed());
        assert!(!delta.prompt_failures_changed());
        assert!(!delta.turn_inputs_changed());
    }

    #[test]
    fn replaced_todos_are_a_replacement_but_a_first_session_and_a_model_change_are_not() {
        use crate::agent::todo::{TodoItem, TodoStatus};
        let old = Session::default();
        let new = moved(&old, |s| {
            s.todos_mut_for_test().push_back(TodoItem {
                content: "write".into(),
                status: TodoStatus::Todo,
            })
        });
        assert!(delta(&old, &new).todos_replaced());
        let first = SessionDelta {
            old: None,
            new: &new,
        };
        assert!(!first.todos_replaced());
        let other = moved(&new, |s| s.set_model("openai/other".parse().unwrap()));
        assert!(!delta(&new, &other).todos_replaced());
        let replaced = Session::default();
        assert!(!delta(&new, &replaced).todos_replaced());
    }
}
