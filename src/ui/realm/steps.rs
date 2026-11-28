//! When each named step of `observe_session` runs. A step reads a slice of the Session; it runs
//! when that slice moved between the root the Model last observed (`previous`) and the new one,
//! so a publish that moves one slice repeats none of the others. A first root has no previous and
//! moves every slice.
//!
//! A slice is read together with the Session id: a Session with another id moves every slice. The
//! session id and the todo list are reset keys and compare by value (`PartialEq`), never with
//! `Same`, because a false "moved" there visibly loses scroll, selection or the dwell. The other
//! slices compare with `Same`, where a false "moved" only repeats an idempotent step.

use crate::agent::types::{Item, Session, ToolItemStatus, Turn};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::ui::store::turn::TurnInputs;
use std::sync::Arc;
use uuid::Uuid;

type Children = imbl::Vector<(Uuid, Session)>;

fn children_same(a: &Children, b: &Children) -> bool {
    same_vec_by(a, b, |(id, x), (other, y)| id == other && x.same(y))
}

fn turns_same(a: &Session, b: &Session) -> bool {
    same_vec_by(a.turns(), b.turns(), Arc::ptr_eq)
}

/// Whether `slice` of `now` is not that of `previous`: another Session, or no previous root.
fn moved<T>(
    previous: Option<&Session>,
    now: &Session,
    slice: impl Fn(&Session) -> T,
    same: impl Fn(&T, &T) -> bool,
) -> bool {
    !previous
        .is_some_and(|previous| previous.id() == now.id() && same(&slice(previous), &slice(now)))
}

/// What the checklist step does with a publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChecklistMove {
    /// Back to compact and the top: a new Session, or the todos were cleared.
    Collapse,
    /// Back to the top: the todos were replaced (or a `todo` tool call settled).
    ResetScroll,
    Keep,
}

/// How many `todo` tool calls have settled.
fn settled_todo_calls(session: &Session) -> usize {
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

/// What the agents step has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AgentsMoved {
    /// The children changed: read them (`AgentStore::sync_children`).
    pub children: bool,
    /// The turns or the children changed: record delivered results.
    pub delivery: bool,
}

/// New-session step: the Session id was replaced. A first Session is not a replacement.
pub(super) fn new_session(previous: Option<&Session>, now: &Session) -> bool {
    previous.is_some_and(|previous| previous.id() != now.id())
}

/// Checklist step.
pub(super) fn checklist(previous: Option<&Session>, now: &Session) -> ChecklistMove {
    match previous {
        None if now.todos().is_empty() => ChecklistMove::Collapse,
        None => ChecklistMove::Keep,
        Some(previous) if previous.id() != now.id() => ChecklistMove::Collapse,
        Some(previous) => {
            if previous.todos() != now.todos() {
                if now.todos().is_empty() {
                    ChecklistMove::Collapse
                } else {
                    ChecklistMove::ResetScroll
                }
            } else if !turns_same(previous, now)
                && settled_todo_calls(previous) != settled_todo_calls(now)
            {
                ChecklistMove::ResetScroll
            } else {
                ChecklistMove::Keep
            }
        }
    }
}

/// Agents step: launch order and delivery.
pub(super) fn agents(previous: Option<&Session>, now: &Session) -> AgentsMoved {
    let children = moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    );
    let turns = moved(
        previous,
        now,
        |s| s.turns().clone(),
        |a, b| same_vec_by(a, b, Arc::ptr_eq),
    );
    AgentsMoved {
        children,
        delivery: children || turns,
    }
}

/// Prompt queue step: the turns or the children changed.
pub(super) fn prompts(previous: Option<&Session>, now: &Session) -> bool {
    agents(previous, now).delivery
}

/// Settle step: the submission outcome moved.
pub(super) fn submission(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.live().submission().cloned(),
        |a, b| a.same(b),
    )
}

/// Restorations step: the pending restorations moved.
pub(super) fn restorations(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.pending_restorations().clone(),
        same_vec,
    )
}

/// Prompt failures step: the root's prompt failures or the children moved.
pub(super) fn prompt_failures(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| s.live().prompt_failures().clone(),
        same_map,
    ) || moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    )
}

/// Error step, first half: the preparation batch (the root's epoch and failures, or a child)
/// moved.
pub(super) fn preparation(previous: Option<&Session>, now: &Session) -> bool {
    moved(
        previous,
        now,
        |s| {
            let live = s.live();
            (
                live.preparation_epoch(),
                live.preparation_failures().clone(),
            )
        },
        |(epoch, failures), (other, others)| epoch == other && same_vec(failures, others),
    ) || moved(
        previous,
        now,
        |s| s.live().children().clone(),
        children_same,
    )
}

/// Error and hold release steps: the turn summary's inputs moved. A child's progress is none of
/// them.
pub(super) fn turn_inputs(previous: Option<&Session>, now: &Session) -> bool {
    !previous.is_some_and(|previous| TurnInputs::of(previous).holds_for(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{
        AcceptedSubmission, AgentError, PreparationFailure, PreparationFailureReason,
    };
    use crate::agent::todo::TodoItem;
    use crate::agent::todo::TodoStatus;
    use crate::agent::types::{PromptFailure, PromptKey, UserMessage};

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

    /// What moves from `previous` to `now`, as `observe_session` decides it.
    fn between(previous: Option<&Session>, now: &Session) -> Moved {
        Moved {
            replaced: new_session(previous, now),
            checklist: checklist(previous, now),
            agents: agents(previous, now),
            prompts: prompts(previous, now),
            submission: submission(previous, now),
            restorations: restorations(previous, now),
            prompt_failures: prompt_failures(previous, now),
            preparation: preparation(previous, now),
            error_inputs: turn_inputs(previous, now),
            hold_inputs: turn_inputs(previous, now),
        }
    }

    #[derive(Debug)]
    struct Moved {
        replaced: bool,
        checklist: ChecklistMove,
        agents: AgentsMoved,
        prompts: bool,
        submission: bool,
        restorations: bool,
        prompt_failures: bool,
        preparation: bool,
        error_inputs: bool,
        hold_inputs: bool,
    }

    impl Moved {
        fn nothing(&self) -> bool {
            !self.replaced
                && self.checklist == ChecklistMove::Keep
                && !self.agents.children
                && !self.agents.delivery
                && !self.prompts
                && !self.submission
                && !self.restorations
                && !self.prompt_failures
                && !self.preparation
                && !self.error_inputs
                && !self.hold_inputs
        }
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
                && moved.submission
                && moved.restorations
                && moved.prompt_failures
                && moved.preparation
                && moved.error_inputs
                && moved.hold_inputs
        };
        assert!(every_slice(&moved));
        assert_eq!(moved.checklist, ChecklistMove::Collapse);

        let replaced = between(Some(&first), &Session::default());
        assert!(replaced.replaced);
        assert!(every_slice(&replaced));
        assert_eq!(replaced.checklist, ChecklistMove::Collapse);
    }

    #[test]
    fn the_session_id_compares_by_value() {
        let session = Session::default();
        // A new version of the same Session, however many times, is no replacement.
        let next = moved(&session, |s| s.live_mut().set_mode("plan"));
        assert!(!new_session(Some(&session), &next));
        assert!(!new_session(Some(&next), &session));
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
        assert!(!moved.submission);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_preparation_batch_moves_the_preparation_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().set_preparation_failures(failure()));
        let moved = between(Some(&old), &new);
        assert!(moved.preparation);
        assert!(moved.error_inputs);
        assert!(!moved.submission);
    }

    #[test]
    fn a_child_publish_moves_the_children_but_not_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| s.live_mut().put_child(Session::default()));
        let moved = between(Some(&old), &new);
        assert!(moved.agents.children);
        assert!(moved.agents.delivery);
        assert!(moved.prompts);
        assert!(moved.preparation);
        assert!(moved.prompt_failures);
        // Child progress must not release a held interruption.
        assert!(!moved.hold_inputs);
        assert!(!moved.error_inputs);
        assert!(!moved.submission);
    }

    #[test]
    fn a_new_turn_moves_the_turns_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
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
            let id = s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
            s.reject_user_turn(id).unwrap();
        });
        let moved = between(Some(&old), &new);
        assert!(moved.restorations);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_submission_outcome_moves_the_submission_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            s.live_mut()
                .set_submission(Uuid::new_v4(), Ok(AcceptedSubmission::UserTurn))
        });
        let moved = between(Some(&old), &new);
        assert!(moved.submission);
        assert!(moved.error_inputs);
        assert!(!moved.agents.delivery);
    }

    #[test]
    fn a_root_prompt_failure_moves_the_prompt_failures_and_the_turn_inputs() {
        let old = Session::default();
        let new = moved(&old, |s| {
            let session_id = s.id();
            s.live_mut().fail_prompt(
                PromptKey {
                    session_id,
                    tool_item_id: Uuid::new_v4(),
                },
                PromptFailure::Question(AgentError::Other("no".into())),
            )
        });
        let moved = between(Some(&old), &new);
        assert!(moved.prompt_failures);
        assert!(moved.error_inputs);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_model_change_moves_no_cursor() {
        let old = Session::default();
        let new = moved(&old, |s| s.set_model("openai/other".parse().unwrap()));
        assert!(between(Some(&old), &new).nothing());
    }

    #[test]
    fn replaced_todos_reset_the_checklist_but_a_first_session_and_a_model_change_do_not() {
        let old = Session::default();
        let new = moved(&old, |s| s.todos_mut_for_test().push_back(todo("write")));
        assert_eq!(checklist(Some(&old), &new), ChecklistMove::ResetScroll);
        // The same list again, in a new version of the Session: nothing to reset.
        let other = moved(&new, |s| s.set_model("openai/other".parse().unwrap()));
        assert_eq!(checklist(Some(&new), &other), ChecklistMove::Keep);
        // A first Session with todos replaces nothing.
        assert_eq!(checklist(None, &new), ChecklistMove::Keep);
        // Another Session collapses.
        assert_eq!(
            checklist(Some(&other), &Session::default()),
            ChecklistMove::Collapse
        );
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
        assert_eq!(checklist(Some(&old), &rebuilt), ChecklistMove::Keep);
        // Cleared todos collapse; a different list resets.
        let cleared = moved(&rebuilt, |s| s.todos_mut_for_test().clear());
        assert_eq!(checklist(Some(&rebuilt), &cleared), ChecklistMove::Collapse);
        let again = moved(&cleared, |s| s.todos_mut_for_test().push_back(todo("c")));
        assert_eq!(
            checklist(Some(&cleared), &again),
            ChecklistMove::ResetScroll
        );
    }
}
