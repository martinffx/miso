//! Test-only Session scaffolding: constructors, escape hatches and fixtures that stage histories
//! no transition sequence would produce. A child of `types`, so it reaches the private fields.

use super::*;

impl SummaryTurn {
    pub(crate) fn for_test(at: DateTime<Utc>, summary: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            started_at: at,
            ended_at: at,
            summary: summary.to_string(),
        }
    }
}

/// Test-only view of a Session's turns that takes and yields plain `Turn`s, so staging a history
/// does not have to wrap every turn in an `Arc`.
pub(crate) struct TurnsMutForTest<'a>(&'a mut imbl::Vector<Arc<Turn>>);

impl TurnsMutForTest<'_> {
    pub(crate) fn push(&mut self, turn: Turn) {
        self.0.push_back(Arc::new(turn));
    }

    pub(crate) fn pop(&mut self) -> Option<Turn> {
        self.0.pop_back().map(Arc::unwrap_or_clone)
    }

    pub(crate) fn last_mut(&mut self) -> Option<&mut Turn> {
        self.0.back_mut().map(Arc::make_mut)
    }

    pub(crate) fn remove(&mut self, index: usize) -> Turn {
        Arc::unwrap_or_clone(self.0.remove(index))
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

impl std::ops::Index<usize> for TurnsMutForTest<'_> {
    type Output = Turn;

    fn index(&self, index: usize) -> &Turn {
        &self.0[index]
    }
}

impl std::ops::IndexMut<usize> for TurnsMutForTest<'_> {
    fn index_mut(&mut self, index: usize) -> &mut Turn {
        Arc::make_mut(&mut self.0[index])
    }
}

pub(crate) fn fixture_tool_result(status: ToolItemStatus, text: String) -> crate::tool::ToolResult {
    use crate::tool::{ToolError, ToolOutput, ToolResult};
    let execution = match status {
        ToolItemStatus::Failed => Err(ToolError::failure("test_failure", text)),
        ToolItemStatus::Denied => Err(ToolError::denied(text)),
        ToolItemStatus::Cancelled | ToolItemStatus::Interrupted => {
            Err(ToolError::interrupted(ToolOutput::from(text)))
        }
        _ => Ok(ToolOutput::from(text)),
    };
    ToolResult::from_execution(execution, status != ToolItemStatus::Cancelled)
}

impl Session {
    /// A root session holding exactly `turns`. Deliberately unvalidated:
    /// tests use it both for well-formed histories and for the rule-violating
    /// ones that exercise `validate()` at the storage boundary.
    pub(crate) fn with_turns_for_test(turns: Vec<Turn>) -> Self {
        Self {
            turns: turns.into_iter().map(Arc::new).collect(),
            ..Self::default()
        }
    }

    pub(crate) fn with_todos_for_test(todos: Vec<crate::agent::todo::TodoItem>) -> Self {
        Self {
            todos: todos.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Test-only escape hatch: tests stage histories that no transition
    /// sequence would produce (and rule-violating ones for `validate()`).
    pub(crate) fn turns_mut_for_test(&mut self) -> TurnsMutForTest<'_> {
        TurnsMutForTest(&mut self.turns)
    }

    pub(crate) fn set_id_for_test(&mut self, id: Uuid) {
        self.id = id;
    }

    pub(crate) fn todos_mut_for_test(&mut self) -> &mut imbl::Vector<crate::agent::todo::TodoItem> {
        &mut self.todos
    }

    /// Test fixture: a delegated session that keeps `base`'s id and history.
    pub(crate) fn delegated_from(base: Session, metadata: DelegationMetadata) -> Self {
        Self {
            kind: SessionKind::Delegated(Arc::new(metadata)),
            ..base
        }
    }

    /// Test access to the delegated-result delivery transitions, which are
    /// otherwise driven only from the agent loop. UI tests use them to
    /// simulate a result being delivered (Pending -> Submitting -> Accepted, or
    /// reverted) without running a loop.
    pub(crate) fn test_select_child_results(&mut self, explicit_prompt: bool) {
        self.select_child_results(explicit_prompt);
    }

    pub(crate) fn test_accept_child_results(&mut self) -> bool {
        self.accept_child_results()
    }

    pub(crate) fn test_revert_child_results(&mut self) {
        self.revert_child_results();
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_running_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .is_some_and(AssistantTurn::has_running_tool)
    }

    pub fn provider_tool_item_by_provider_item_id(
        &self,
        provider_item_id: &str,
    ) -> Option<&ToolItem> {
        self.open_assistant_turn()?
            .items()
            .iter()
            .find_map(|item| match &**item {
                Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id) => Some(tool),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
    }
}
