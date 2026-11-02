//! The cursors of the Model's named steps over a published Session. Each step keeps the value of
//! the slice it reads and runs only when that slice moved, so a publish that moves one slice
//! repeats none of the others.
//!
//! A slice is read together with the Session id: a Session with another id moves every slice. The
//! session id and the todo list are reset keys and compare by value (`PartialEq`), never with
//! `Same`, because a false "moved" there visibly loses scroll, selection or the dwell. The other
//! slices compare with `Same`, where a false "moved" only repeats an idempotent step.
//!
//! Every method must run on every new root, so the cursor advances even when the step has nothing
//! to do.

use crate::agent::protocol::PreparationFailure;
use crate::agent::todo::TodoItem;
use crate::agent::types::{
    Item, PromptFailure, PromptKey, RestoredUserTurn, Session, SubmissionOutcome, ToolItemStatus,
    Turn,
};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::ui::store::turn::TurnInputs;
use std::sync::Arc;
use uuid::Uuid;

type Children = imbl::Vector<(Uuid, Session)>;
type Turns = imbl::Vector<Arc<Turn>>;

/// A slice of a Session as the step last saw it, with the id of the Session it came from.
#[derive(Debug, Clone)]
struct Seen<T>(Option<(Uuid, T)>);

impl<T> Default for Seen<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Seen<T> {
    /// Whether `now` is not the slice last seen (or `id` is another Session's, or nothing was seen
    /// yet), and remembers it.
    fn moved(&mut self, id: Uuid, now: T, same: impl Fn(&T, &T) -> bool) -> bool {
        let moved = !matches!(&self.0, Some((seen_id, seen)) if *seen_id == id && same(seen, &now));
        if moved {
            self.0 = Some((id, now));
        }
        moved
    }
}

fn children_same(a: &Children, b: &Children) -> bool {
    same_vec_by(a, b, |(id, x), (other, y)| id == other && x.same(y))
}

fn turns_same(a: &Turns, b: &Turns) -> bool {
    same_vec_by(a, b, Arc::ptr_eq)
}

/// What the checklist step does with a publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChecklistMove {
    /// Back to compact and the top: a new Session, or the todos were cleared.
    Collapse,
    /// Back to the top: the todos were replaced (or a `todo` tool call settled).
    ResetScroll,
    Keep,
}

#[derive(Debug, Clone)]
struct TodosSeen {
    id: Uuid,
    todos: imbl::Vector<TodoItem>,
    turns: Turns,
    /// How many `todo` tool calls had settled in `turns`.
    settled_calls: usize,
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

/// The slices of the root and its children the Model's steps read, one cursor per step.
#[derive(Debug, Default)]
pub(crate) struct StepCursors {
    /// New-session reset: the id of the Session last observed.
    session_id: Option<Uuid>,
    checklist: Option<TodosSeen>,
    agent_children: Seen<Children>,
    agent_turns: Seen<Turns>,
    prompt_children: Seen<Children>,
    prompt_turns: Seen<Turns>,
    submission: Seen<Option<Arc<SubmissionOutcome>>>,
    restorations: Seen<imbl::Vector<RestoredUserTurn>>,
    prompt_failures: Seen<imbl::HashMap<PromptKey, Arc<PromptFailure>>>,
    prompt_failure_children: Seen<Children>,
    preparation: Seen<(u64, imbl::Vector<PreparationFailure>)>,
    preparation_children: Seen<Children>,
    error_inputs: Option<TurnInputs>,
    hold_inputs: Option<TurnInputs>,
}

/// What the agents step has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentsMoved {
    /// The children changed: read them (`AgentViews::sync`).
    pub children: bool,
    /// The turns or the children changed: record delivered results.
    pub delivery: bool,
}

impl StepCursors {
    /// New-session step. True when the Session id was replaced; a first Session is not a
    /// replacement.
    pub(crate) fn new_session(&mut self, session: &Session) -> bool {
        let previous = self.session_id.replace(session.id());
        previous.is_some_and(|previous| previous != session.id())
    }

    /// Checklist step.
    pub(crate) fn checklist(&mut self, session: &Session) -> ChecklistMove {
        let id = session.id();
        let todos = session.todos();
        let turns = session.turns();
        let (verdict, settled_calls) = match &self.checklist {
            None => (
                if todos.is_empty() {
                    ChecklistMove::Collapse
                } else {
                    ChecklistMove::Keep
                },
                settled_todo_calls(session),
            ),
            Some(seen) if seen.id != id => (ChecklistMove::Collapse, settled_todo_calls(session)),
            Some(seen) => {
                let settled_calls = if turns_same(&seen.turns, turns) {
                    seen.settled_calls
                } else {
                    settled_todo_calls(session)
                };
                let verdict = if seen.todos != *todos {
                    if todos.is_empty() {
                        ChecklistMove::Collapse
                    } else {
                        ChecklistMove::ResetScroll
                    }
                } else if seen.settled_calls != settled_calls {
                    ChecklistMove::ResetScroll
                } else {
                    ChecklistMove::Keep
                };
                (verdict, settled_calls)
            }
        };
        self.checklist = Some(TodosSeen {
            id,
            todos: todos.clone(),
            turns: turns.clone(),
            settled_calls,
        });
        verdict
    }

    /// Agents step: launch order and delivery.
    pub(crate) fn agents(&mut self, session: &Session) -> AgentsMoved {
        let id = session.id();
        let children =
            self.agent_children
                .moved(id, session.live().children().clone(), children_same);
        let turns = self
            .agent_turns
            .moved(id, session.turns().clone(), turns_same);
        AgentsMoved {
            children,
            delivery: children || turns,
        }
    }

    /// Prompt queue step: the turns or the children changed.
    pub(crate) fn prompts(&mut self, session: &Session) -> bool {
        let id = session.id();
        let children =
            self.prompt_children
                .moved(id, session.live().children().clone(), children_same);
        let turns = self
            .prompt_turns
            .moved(id, session.turns().clone(), turns_same);
        children || turns
    }

    /// Settle step: the submission outcome moved.
    pub(crate) fn submission(&mut self, session: &Session) -> bool {
        self.submission.moved(
            session.id(),
            session.live().submission().cloned(),
            |a, b| a.same(b),
        )
    }

    /// Restorations step: the pending restorations moved.
    pub(crate) fn restorations(&mut self, session: &Session) -> bool {
        self.restorations.moved(
            session.id(),
            session.pending_restorations().clone(),
            same_vec,
        )
    }

    /// Prompt failures step: the root's prompt failures or the children moved.
    pub(crate) fn prompt_failures(&mut self, session: &Session) -> bool {
        let id = session.id();
        let root =
            self.prompt_failures
                .moved(id, session.live().prompt_failures().clone(), |a, b| {
                    same_map(a, b)
                });
        let children = self.prompt_failure_children.moved(
            id,
            session.live().children().clone(),
            children_same,
        );
        root || children
    }

    /// Error step, first half: the preparation batch (the root's epoch and failures, or a child)
    /// moved.
    pub(crate) fn preparation(&mut self, session: &Session) -> bool {
        let id = session.id();
        let live = session.live();
        let root = self.preparation.moved(
            id,
            (
                live.preparation_epoch(),
                live.preparation_failures().clone(),
            ),
            |(epoch, failures), (other, others)| epoch == other && same_vec(failures, others),
        );
        let children = self
            .preparation_children
            .moved(id, live.children().clone(), children_same);
        root || children
    }

    /// Error step, second half: the turn summary's inputs moved.
    pub(crate) fn error_inputs(&mut self, session: &Session) -> bool {
        Self::inputs_moved(&mut self.error_inputs, session)
    }

    /// Hold release step: the turn summary's inputs moved. A child's progress is none of them.
    pub(crate) fn hold_inputs(&mut self, session: &Session) -> bool {
        Self::inputs_moved(&mut self.hold_inputs, session)
    }

    fn inputs_moved(seen: &mut Option<TurnInputs>, session: &Session) -> bool {
        let moved = !seen.as_ref().is_some_and(|seen| seen.holds_for(session));
        if moved {
            *seen = Some(TurnInputs::of(session));
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{
        AcceptedSubmission, AgentError, PreparationFailure, PreparationFailureReason,
    };
    use crate::agent::todo::TodoStatus;
    use crate::agent::types::UserMessage;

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

    /// A cursor set that has seen `session`.
    fn seen(session: &Session) -> StepCursors {
        let mut cursors = StepCursors::default();
        advance(&mut cursors, session);
        cursors
    }

    /// Runs every cursor once, as `observe_session` does, and returns what moved.
    fn advance(cursors: &mut StepCursors, session: &Session) -> Moved {
        Moved {
            replaced: cursors.new_session(session),
            checklist: cursors.checklist(session),
            agents: cursors.agents(session),
            prompts: cursors.prompts(session),
            submission: cursors.submission(session),
            restorations: cursors.restorations(session),
            prompt_failures: cursors.prompt_failures(session),
            preparation: cursors.preparation(session),
            error_inputs: cursors.error_inputs(session),
            hold_inputs: cursors.hold_inputs(session),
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
        let mut cursors = seen(&session);
        assert!(advance(&mut cursors, &session.clone()).nothing());
    }

    #[test]
    fn a_new_session_id_and_a_first_session_move_every_cursor() {
        let first = Session::default();
        let mut cursors = StepCursors::default();
        let moved = advance(&mut cursors, &first);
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

        let replaced = advance(&mut cursors, &Session::default());
        assert!(replaced.replaced);
        assert!(every_slice(&replaced));
        assert_eq!(replaced.checklist, ChecklistMove::Collapse);
    }

    #[test]
    fn the_session_id_compares_by_value() {
        let session = Session::default();
        let mut cursors = seen(&session);
        // A new version of the same Session, however many times, is no replacement.
        let next = moved(&session, |s| s.live_mut().set_mode("plan"));
        assert!(!cursors.new_session(&next));
        assert!(!cursors.new_session(&session));
    }

    #[test]
    fn an_error_moves_the_turn_inputs_only() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| {
            s.live_mut().set_error(AgentError::Other("boom".into()))
        });
        let moved = advance(&mut cursors, &new);
        assert!(moved.error_inputs);
        assert!(moved.hold_inputs);
        assert!(!moved.prompts);
        assert!(!moved.submission);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_preparation_batch_moves_the_preparation_and_the_turn_inputs() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| s.live_mut().set_preparation_failures(failure()));
        let moved = advance(&mut cursors, &new);
        assert!(moved.preparation);
        assert!(moved.error_inputs);
        assert!(!moved.submission);
    }

    #[test]
    fn a_child_publish_moves_the_children_but_not_the_turn_inputs() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| s.live_mut().put_child(Session::default()));
        let moved = advance(&mut cursors, &new);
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
        let mut cursors = seen(&old);
        let new = moved(&old, |s| {
            s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
        });
        let moved = advance(&mut cursors, &new);
        assert!(moved.agents.delivery);
        assert!(!moved.agents.children);
        assert!(moved.prompts);
        assert!(moved.hold_inputs);
        assert!(!moved.restorations);
    }

    #[test]
    fn a_rejected_turn_moves_the_restorations() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| {
            let id = s.create_pending_user_turn(UserMessage::new("hi")).unwrap();
            s.reject_user_turn(id).unwrap();
        });
        let moved = advance(&mut cursors, &new);
        assert!(moved.restorations);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_submission_outcome_moves_the_submission_and_the_turn_inputs() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| {
            s.live_mut()
                .set_submission(Uuid::new_v4(), Ok(AcceptedSubmission::UserTurn))
        });
        let moved = advance(&mut cursors, &new);
        assert!(moved.submission);
        assert!(moved.error_inputs);
        assert!(!moved.agents.delivery);
    }

    #[test]
    fn a_root_prompt_failure_moves_the_prompt_failures_and_the_turn_inputs() {
        let old = Session::default();
        let mut cursors = seen(&old);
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
        let moved = advance(&mut cursors, &new);
        assert!(moved.prompt_failures);
        assert!(moved.error_inputs);
        assert!(!moved.agents.children);
        assert!(!moved.preparation);
    }

    #[test]
    fn a_model_change_moves_no_cursor() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| s.set_model("openai/other".parse().unwrap()));
        assert!(advance(&mut cursors, &new).nothing());
    }

    #[test]
    fn replaced_todos_reset_the_checklist_but_a_first_session_and_a_model_change_do_not() {
        let old = Session::default();
        let mut cursors = seen(&old);
        let new = moved(&old, |s| s.todos_mut_for_test().push_back(todo("write")));
        assert_eq!(cursors.checklist(&new), ChecklistMove::ResetScroll);
        // The same list again, in a new version of the Session: nothing to reset.
        let other = moved(&new, |s| s.set_model("openai/other".parse().unwrap()));
        assert_eq!(cursors.checklist(&other), ChecklistMove::Keep);
        // A first Session with todos replaces nothing.
        assert_eq!(StepCursors::default().checklist(&new), ChecklistMove::Keep);
        // Another Session collapses.
        assert_eq!(
            cursors.checklist(&Session::default()),
            ChecklistMove::Collapse
        );
    }

    #[test]
    fn the_todo_list_compares_by_value_not_by_pointer() {
        let old = moved(&Session::default(), |s| {
            s.todos_mut_for_test().push_back(todo("a"));
            s.todos_mut_for_test().push_back(todo("b"));
        });
        let mut cursors = seen(&old);
        // Equal content in a fresh allocation: the same list.
        let rebuilt = moved(&old, |s| {
            let items: Vec<_> = s.todos().iter().cloned().collect();
            *s.todos_mut_for_test() = items.into_iter().collect();
        });
        assert!(!rebuilt.todos().ptr_eq(old.todos()));
        assert_eq!(cursors.checklist(&rebuilt), ChecklistMove::Keep);
        // Cleared todos collapse; a different list resets.
        let cleared = moved(&rebuilt, |s| s.todos_mut_for_test().clear());
        assert_eq!(cursors.checklist(&cleared), ChecklistMove::Collapse);
        let again = moved(&cleared, |s| s.todos_mut_for_test().push_back(todo("c")));
        assert_eq!(cursors.checklist(&again), ChecklistMove::ResetScroll);
    }
}
