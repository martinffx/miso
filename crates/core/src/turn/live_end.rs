//! The live end: the turns of a Session that can still change, which is all that a check for
//! something new has to read. Older turns may or may not be held, so nothing counts from the start.

use super::CurrentRun;
use crate::types::{Item, ResultDeliveryState, ToolItemStatus, Turn, TurnStatus, UserTurnStatus};
use std::sync::Arc;

/// Where the live end of `turns` starts: the earliest unsettled turn, or the last turn when none
/// is. The Current Run is unsettled as a whole, which keeps the prompt being answered. It walks the whole vector, so ask when the turns
/// changed, never once per frame.
pub fn live_end_start(turns: &imbl::Vector<Arc<Turn>>) -> usize {
    let run = CurrentRun::of(turns).map(|run| run.first);
    turns
        .iter()
        .position(|turn| Some(turn.id()) == run || can_change(turn))
        .unwrap_or(turns.len().saturating_sub(1))
}

/// Whether `turn` is open by itself, whatever the Current Run.
fn can_change(turn: &Turn) -> bool {
    let open_tool = |status| {
        matches!(
            status,
            ToolItemStatus::Pending
                | ToolItemStatus::AwaitingApproval
                | ToolItemStatus::Approved
                | ToolItemStatus::Running
        )
    };
    match turn {
        Turn::Assistant(assistant) => {
            matches!(
                assistant.status(),
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
            ) || assistant
                .items()
                .iter()
                .any(|item| matches!(&**item, Item::Tool(tool) if open_tool(tool.status())))
        }
        // A Recorded turn waits for no Provider call of its own.
        Turn::User(user) => {
            !matches!(
                user.status(),
                UserTurnStatus::Done | UserTurnStatus::Recorded
            ) || user
                .tool_items()
                .iter()
                .any(|tool| open_tool(tool.status()))
        }
        Turn::DelegatedResult(result) => {
            result.attribution().delivery != ResultDeliveryState::Accepted
        }
        Turn::DelegatedMessage(message) => !message.is_settled(),
        Turn::Summary(_) => false,
    }
}

/// The live end of one version of a Session's turns, to compare a later version with.
#[derive(Debug, Clone)]
pub struct LiveEnd(imbl::Vector<Arc<Turn>>);

impl LiveEnd {
    pub fn of(turns: &imbl::Vector<Arc<Turn>>) -> Self {
        Self(turns.clone().skip(live_end_start(turns)))
    }

    /// Whether `turns` still ends in these turns: none changed, was added after them or left.
    /// What settled since is compared too, and older turns are not read.
    pub fn unchanged_in(&self, turns: &imbl::Vector<Arc<Turn>>) -> bool {
        if self.0.is_empty() {
            return turns.is_empty();
        }
        turns.len() >= self.0.len()
            && turns
                .iter()
                .rev()
                .zip(self.0.iter().rev())
                .all(|(now, then)| Arc::ptr_eq(now, then))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        AssistantTurn, DelegatedMessageStatus, DelegatedMessageTurn, Item, MessageContent,
        ToolItem, ToolItemStatus, TurnStatus, UserTurn, UserTurnStatus,
    };
    use uuid::Uuid;

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
    }

    fn user(secs: i64, status: UserTurnStatus) -> Arc<Turn> {
        let turn = UserTurn::for_test(Uuid::new_v4(), at(secs), &["hi"], status);
        Arc::new(Turn::User(turn))
    }

    fn assistant(secs: i64, status: TurnStatus, items: Vec<Item>) -> Arc<Turn> {
        Arc::new(Turn::Assistant(AssistantTurn::for_test(
            status,
            at(secs),
            items,
        )))
    }

    fn finished(secs: i64) -> Arc<Turn> {
        assistant(secs, TurnStatus::Finalized, vec![])
    }

    /// An earlier prompt and its answer.
    fn history() -> Vec<Arc<Turn>> {
        vec![user(0, UserTurnStatus::Done), finished(1)]
    }

    fn start_of(after_history: Vec<Arc<Turn>>) -> usize {
        live_end_start(&history().into_iter().chain(after_history).collect())
    }

    #[test]
    fn an_idle_sessions_live_end_is_its_last_turn() {
        assert_eq!(live_end_start(&imbl::Vector::new()), 0);
        assert_eq!(start_of(vec![]), 1);
        assert_eq!(
            start_of(vec![user(10, UserTurnStatus::Done), finished(11)]),
            3
        );
    }

    #[test]
    fn the_live_end_includes_the_prompt_being_answered() {
        let turns = vec![
            user(10, UserTurnStatus::Done),
            assistant(11, TurnStatus::Streaming, vec![]),
        ];
        assert_eq!(start_of(turns), 2);
    }

    #[test]
    fn the_live_end_includes_queued_messages() {
        for status in [
            UserTurnStatus::Pending,
            UserTurnStatus::Materializing,
            UserTurnStatus::Ready,
            UserTurnStatus::Submitting,
        ] {
            assert_eq!(
                start_of(vec![user(10, status), finished(11)]),
                2,
                "{status:?}"
            );
        }
        let message = Turn::DelegatedMessage(DelegatedMessageTurn::for_test(
            MessageContent::Stop,
            DelegatedMessageStatus::Sending,
        ));
        assert_eq!(start_of(vec![Arc::new(message), finished(11)]), 2);
    }

    #[test]
    fn the_live_end_includes_every_open_tool() {
        for status in [
            ToolItemStatus::Pending,
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
        ] {
            let tool = Item::Tool(ToolItem::fixture("shell", "{}", status, None));
            let open = assistant(10, TurnStatus::Interrupted, vec![tool]);
            assert_eq!(start_of(vec![open, finished(11)]), 2, "{status:?}");
        }
    }

    #[test]
    fn only_a_change_from_the_live_end_on_shows_as_one() {
        let turns: imbl::Vector<_> = history()
            .into_iter()
            .chain([
                user(10, UserTurnStatus::Done),
                assistant(11, TurnStatus::Streaming, vec![]),
            ])
            .collect();
        let then = LiveEnd::of(&turns);

        let mut older = turns.clone();
        older.set(1, finished(1));
        older.push_front(finished(-1));
        assert!(then.unchanged_in(&older));

        // It settled, so the live end moved past it, and the change still shows.
        let mut settled = turns.clone();
        settled.set(3, finished(11));
        assert!(!then.unchanged_in(&settled));

        let mut appended = turns.clone();
        appended.push_back(finished(12));
        assert!(!then.unchanged_in(&appended));

        let mut removed = turns.clone();
        removed.pop_back();
        assert!(!then.unchanged_in(&removed));

        assert!(LiveEnd::of(&imbl::Vector::new()).unchanged_in(&imbl::Vector::new()));
        assert!(!LiveEnd::of(&imbl::Vector::new()).unchanged_in(&turns));
    }
}
