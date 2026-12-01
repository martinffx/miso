//! What an interrupt does while an approval or question prompt is on screen.

use crate::ui::realm::interrupt::InterruptAction;
use crate::ui::store::agent::{ItemState, Owner, PromptHead};

/// What an interrupt does while the approval or question of `head` is on screen; `None` when the
/// key is not the prompt's and means what the composer's interrupt means. A prompt that
/// has the keyboard but was never `drawn` did not get this key on purpose, so it is not the
/// prompt's. A question is never interrupted: its own Esc declines it.
pub(crate) fn interrupt(head: Option<&PromptHead>, drawn: bool) -> Option<InterruptAction> {
    let head = head.filter(|_| drawn)?;
    // Every call of a child is already decided and its decisions are on their way: a repeated
    // Esc must neither send them again nor fall through and cancel the root's turn.
    if matches!(head.owner, Owner::Child(_))
        && head.has_sent()
        && !head
            .calls
            .iter()
            .any(|(_, state)| *state == ItemState::Open)
    {
        return Some(InterruptAction::Nothing);
    }
    if head.calls.is_empty() {
        return None;
    }
    Some(match head.owner {
        Owner::Root(session_id) => InterruptAction::CancelTurn(session_id),
        // A child's prompt: deny every waiting call rather than cancelling the child.
        // Stopping a child remains available only from its own inspector (Ctrl-C there).
        Owner::Child(_) => InterruptAction::DenyCalls(
            head.calls
                .iter()
                .filter(|(_, state)| *state == ItemState::Open)
                .map(|(call, _)| call.tool_item_id)
                .collect(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::ItemId;
    use crate::ui::store::agent::ApprovalCall;

    fn call(id: ItemId) -> ApprovalCall {
        ApprovalCall {
            tool_item_id: id,
            request: crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
            },
        }
    }

    fn calls_head(owner: Owner, calls: Vec<(ItemId, ItemState)>) -> PromptHead {
        PromptHead {
            owner,
            calls: calls
                .into_iter()
                .map(|(id, state)| (call(id), state))
                .collect(),
            questions: Vec::new(),
        }
    }

    #[test]
    fn an_undrawn_prompt_leaves_the_interrupt_to_the_composer() {
        let head = calls_head(
            Owner::Root(uuid::Uuid::new_v4()),
            vec![(uuid::Uuid::new_v4(), ItemState::Open)],
        );
        assert_eq!(interrupt(Some(&head), false), None);
        assert_eq!(interrupt(None, true), None);
    }

    #[test]
    fn a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls() {
        let root = uuid::Uuid::new_v4();
        let head = calls_head(
            Owner::Root(root),
            vec![(uuid::Uuid::new_v4(), ItemState::Open)],
        );
        assert_eq!(
            interrupt(Some(&head), true),
            Some(InterruptAction::CancelTurn(root))
        );

        let (open, sent) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let head = calls_head(
            Owner::Child(uuid::Uuid::new_v4()),
            vec![(open, ItemState::Open), (sent, ItemState::Sent)],
        );
        assert_eq!(
            interrupt(Some(&head), true),
            Some(InterruptAction::DenyCalls(vec![open]))
        );
    }

    #[test]
    fn a_child_whose_decisions_are_all_on_their_way_swallows_a_repeated_interrupt() {
        let head = calls_head(
            Owner::Child(uuid::Uuid::new_v4()),
            vec![(uuid::Uuid::new_v4(), ItemState::Sent)],
        );
        assert_eq!(interrupt(Some(&head), true), Some(InterruptAction::Nothing));
    }

    #[test]
    fn a_question_on_screen_is_not_interrupted() {
        let head = calls_head(Owner::Root(uuid::Uuid::new_v4()), Vec::new());
        assert_eq!(interrupt(Some(&head), true), None);
    }
}
