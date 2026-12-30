//! User Shell Calls: a User Turn that holds one `shell` Tool Item the user ran from a Shell
//! Draft. The turn is Materializing while the call runs and Recorded once it settles.

use std::sync::Arc;

use uuid::Uuid;

use super::{Accumulation, UserItem, UserTurn, UserTurnStatus, UserTurnUpdateError, user_header};
use crate::types::decider::Decided;
use crate::types::event::SessionEvent;
use crate::types::tool_item::{Admitted, ToolItemLifecycle, ToolItemOrigin};
use crate::types::{Item, ItemId, Session, ToolItem, ToolItemStatus, TurnId};

impl UserTurn {
    /// The `shell` Tool Item this turn holds, if it is a User Shell Call turn.
    pub(in crate::types) fn shell_item(&self) -> Option<&ToolItem> {
        self.tool_items
            .iter()
            .map(|tool| &**tool)
            .find(|tool| tool.name == "shell" && tool.origin.is_user_context())
    }

    /// Whether this turn is Materializing by reading files, not by running a User Shell Call.
    pub fn is_reading_files(&self) -> bool {
        self.status == UserTurnStatus::Materializing && self.shell_item().is_none()
    }

    /// Whether this turn holds a settled User Shell Call: Recorded, then Submitting and Done once a
    /// call takes it. Its lines never change and it is never restored.
    pub fn holds_settled_user_shell_call(&self) -> bool {
        self.shell_item()
            .is_some_and(|tool| !tool.status().is_open())
    }

    /// Whether no Cancel or recovery ever puts this turn's text in the Composer: a User Shell
    /// Call, or an approved plan the user never typed.
    pub(in crate::types) fn is_never_restored(&self) -> bool {
        self.shell_item().is_some() || self.holds_approved_plan()
    }

    pub(in crate::types) fn holds_approved_plan(&self) -> bool {
        self.items.iter().any(|item| item.plan.is_some())
    }

    /// The status a Submitting turn returns to when its send never completed: Recorded for a
    /// User Shell Call, Ready for a prompt or an approved plan. A Cancel records a plan turn
    /// instead (`Session::restore_unsent_user_turns`). Derived from the content, never stored.
    pub(in crate::types) fn returned_status(&self) -> UserTurnStatus {
        if self.shell_item().is_some() {
            UserTurnStatus::Recorded
        } else {
            UserTurnStatus::Ready
        }
    }

    /// Whether `tool` is a legal `shell` Tool Item for this turn: settled with any result in
    /// any status, or still Running only while the turn is Materializing.
    pub(in crate::types) fn admits_shell_item(&self, tool: &ToolItem) -> bool {
        tool.name == "shell"
            && tool.origin.is_user_context()
            && tool.lifecycle_agrees_with_origin()
            && match tool.status() {
                ToolItemStatus::Running => self.status == UserTurnStatus::Materializing,
                status => !status.is_open(),
            }
    }
}

impl Session {
    /// Starts a User Shell Call: a new User Turn, Materializing from the start, holding the
    /// text `!command` and a Running `shell` Tool Item that needs no approval. It closes the
    /// Steering accumulation and is allowed beside a Pending turn. The value is the turn and
    /// the Tool Item.
    pub fn begin_user_shell_call(&self, command: &str) -> Decided<(TurnId, ItemId)> {
        let turn_id = Uuid::new_v4();
        let item_id = Uuid::new_v4();
        let now = chrono::Utc::now();
        let arguments = serde_json::json!({ "command": command });
        let tool = ToolItem::new(
            item_id,
            ToolItemOrigin::user_context(format!("call_miso_shell_{}", item_id.simple())),
            "shell".to_string(),
            ToolItemLifecycle::Running(Admitted::Ungated(arguments.clone())).into(),
            arguments.to_string(),
            None,
        );
        let turn = UserTurn {
            id: turn_id,
            started_at: now,
            ended_at: now,
            items: imbl::Vector::unit(Arc::new(UserItem {
                text: format!("!{command}"),
                skill_request: None,
                piped: None,
                plan: None,
            })),
            tool_items: imbl::Vector::new(),
            status: UserTurnStatus::Materializing,
        };
        let events = vec![
            user_header(self, turn),
            SessionEvent::ItemUpserted {
                turn_id,
                after: None,
                item: Box::new(Item::Tool(tool)),
            },
        ];
        Decided {
            value: (turn_id, item_id),
            events,
            accumulation: Some(Accumulation::Closed),
        }
    }

    /// Settles the running User Shell Call of Materializing turn `turn_id` with `result` and
    /// records the turn. A Denied result is refused: a User Shell Call has no approval to deny.
    pub fn settle_user_shell_call(
        &self,
        turn_id: TurnId,
        result: crate::tool::ToolResult,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        let user =
            self.user_turn_where(turn_id, |user| user.status == UserTurnStatus::Materializing)?;
        let tool = user
            .shell_item()
            .filter(|tool| tool.status() == ToolItemStatus::Running)
            .ok_or(UserTurnUpdateError::InvalidUserTurnStatus)?;
        let mut settled = tool.clone();
        settled.lifecycle = settled
            .lifecycle
            .settled(result)
            .map_err(|_| UserTurnUpdateError::InvalidUserTurnStatus)?;
        let after = user
            .tool_items
            .iter()
            .position(|item| item.id == settled.id)
            .and_then(|position| position.checked_sub(1))
            .map(|before| user.tool_items[before].id);
        Ok(Decided::new(
            (),
            vec![
                SessionEvent::ItemUpserted {
                    turn_id,
                    after,
                    item: Box::new(Item::Tool(settled)),
                },
                user_header(self, user.with_status(UserTurnStatus::Recorded)),
            ],
        ))
    }
}
