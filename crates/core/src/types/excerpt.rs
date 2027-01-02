//! What a Client reads of a Session of which it holds a Window: the Session's state and the turns
//! held. It is not a Session and cannot be made into one, so what needs all the turns cannot take
//! it. A whole Session reads as a Window that misses nothing. The Daemon reads a Session's state
//! the same way while its history is unloaded.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use uuid::Uuid;

use super::{
    ActivePlan, CallSettings, Continuation, DelegationMetadata, ItemId, LiveState, McpRules,
    PlanReview, Restorations, Session, SessionKind, SessionRuntime, SessionUsage, ShellRules,
    Todos, ToolItem, Turn, TurnId, Turns,
};
use crate::config::ModelId;
use crate::identity::Same;
use crate::question::ValidatedQuestionRequest;
use crate::turn::{SessionTurn, SessionTurns, is_settled_delegation};

#[derive(Debug, Clone, Default)]
pub struct Excerpt {
    held: Session,
    /// The held turns with turns that are not held just before them.
    gaps: Arc<BTreeSet<TurnId>>,
}

impl From<Session> for Excerpt {
    fn from(held: Session) -> Self {
        Self::new(held, Arc::default())
    }
}

impl From<&Session> for Excerpt {
    fn from(held: &Session) -> Self {
        Self::new(held.clone(), Arc::default())
    }
}

impl Same for Excerpt {
    fn same(&self, other: &Self) -> bool {
        self.gaps == other.gaps && self.held.same(&other.held)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Excerpt {
    /// Stages turns around the held ones, as loading more of the Session would.
    pub fn edit_for_test(&mut self, edit: impl FnOnce(&mut Session)) {
        edit(&mut self.held);
    }
}

impl Excerpt {
    /// `held` is the state with the turns held; `gaps` those of them that the Session has turns
    /// just before which are not held.
    pub fn new(held: Session, gaps: Arc<BTreeSet<TurnId>>) -> Self {
        Self { held, gaps }
    }

    /// This with the turns `live` holds now, up to the last one held here: one held here stays
    /// as it was, so what was read does not change while turns around it load and drop. `None`
    /// when the turns held and the gaps are the same.
    pub fn following(&self, live: &Excerpt) -> Option<Excerpt> {
        let mine: HashMap<TurnId, &Arc<Turn>> =
            self.turns().iter().map(|turn| (turn.id(), turn)).collect();
        let end = live
            .turns()
            .iter()
            .rposition(|turn| mine.contains_key(&turn.id()))
            .map_or(0, |at| at + 1);
        let turns: Turns = live
            .turns()
            .iter()
            .take(end)
            .map(|turn| Arc::clone(mine.get(&turn.id()).copied().unwrap_or(turn)))
            .collect();
        let gaps: BTreeSet<TurnId> = turns
            .iter()
            .map(|turn| turn.id())
            .filter(|id| live.gap_before(*id))
            .collect();
        let ids = |turns: &Turns| turns.iter().map(|turn| turn.id()).collect::<Vec<_>>();
        if gaps == *self.gaps && ids(&turns) == ids(self.turns()) {
            return None;
        }
        let oversized = |id| match mine.contains_key(&id) {
            true => self.is_oversized(id),
            false => live.is_oversized(id),
        };
        let held = self.held.clone().with_turns(turns, oversized);
        Some(Self::new(held, Arc::new(gaps)))
    }

    /// This without the turns `gone`.
    pub fn without(&self, gone: &HashSet<TurnId>) -> Excerpt {
        let turns: Turns = self
            .turns()
            .iter()
            .filter(|turn| !gone.contains(&turn.id()))
            .cloned()
            .collect();
        let held = self
            .held
            .clone()
            .with_turns(turns, |id| self.is_oversized(id));
        Self::new(held, Arc::clone(&self.gaps))
    }

    /// The turns held, in order. Turns are missing where `gap_before` says.
    pub fn turns(&self) -> &Turns {
        self.held.turns()
    }

    /// Whether the Session has turns before the first one held.
    pub fn missing_before(&self) -> bool {
        // With no turn held, the nil id (which no turn has) says there are turns.
        let first = self
            .held
            .turns()
            .front()
            .map_or_else(TurnId::nil, |t| t.id());
        self.gap_before(first)
    }

    /// Whether the Session has turns that are not held just before held turn `turn`.
    pub fn gap_before(&self, turn: TurnId) -> bool {
        self.gaps.contains(&turn)
    }

    pub fn id(&self) -> Uuid {
        self.held.id()
    }

    pub fn kind(&self) -> &SessionKind {
        self.held.kind()
    }

    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        self.held.delegation()
    }

    pub fn settings(&self) -> &CallSettings {
        self.held.settings()
    }

    pub fn live(&self) -> &LiveState {
        self.held.live()
    }

    pub fn usage(&self) -> &SessionUsage {
        self.held.usage()
    }

    pub fn open_assignment_usage(&self) -> Option<SessionUsage> {
        self.held.open_assignment_usage()
    }

    pub fn active_plan(&self) -> Option<&ActivePlan> {
        self.held.active_plan()
    }

    pub fn todos(&self) -> &Todos {
        self.held.todos()
    }

    pub fn pending_restorations(&self) -> &Restorations {
        self.held.pending_restorations()
    }

    pub fn continuation(&self) -> Continuation {
        self.held.continuation()
    }

    pub fn auto_approval(&self) -> bool {
        self.held.auto_approval()
    }

    pub fn yolo(&self) -> bool {
        self.held.yolo()
    }

    pub fn shell_rules(&self) -> &ShellRules {
        self.held.shell_rules()
    }

    pub fn mcp_rules(&self) -> &McpRules {
        self.held.mcp_rules()
    }

    /// Whether this is a root with no turn at all, which has no Session Log.
    pub fn is_root_without_turns(&self) -> bool {
        !self.missing_before() && self.held.is_root_without_turns()
    }

    pub fn runtime(&self) -> &SessionRuntime {
        self.held.runtime()
    }

    pub fn logged_mode(&self) -> Option<&str> {
        self.held.logged_mode()
    }

    /// The Model a root stored.
    pub fn stored_model(&self) -> Option<&ModelId> {
        crate::session_log::stored_model(&self.held)
    }

    /// Whether this is a root with no turns and no Pending Restorations, which has no Session Log.
    pub fn has_no_log(&self) -> bool {
        !self.missing_before() && self.held.has_no_log()
    }

    // What the live end says, which a Window always holds.

    /// See `Session::has_work_to_continue`.
    pub fn has_work_to_continue(&self, open_subagent: bool) -> bool {
        self.held.has_work_to_continue(open_subagent)
    }

    pub fn is_oversized(&self, turn: TurnId) -> bool {
        self.held.is_oversized(turn)
    }

    pub fn current_turn_id(&self) -> TurnId {
        self.held.current_turn_id()
    }

    pub fn last_taken_turn(&self) -> Option<TurnId> {
        self.held.last_taken_turn()
    }

    /// The held turns as a memo key.
    pub fn session_turns(&self) -> SessionTurns {
        SessionTurns::of(&self.held)
    }

    /// What the Session says about its turn on its own.
    pub fn session_turn(&self) -> SessionTurn {
        SessionTurn::of(&self.held)
    }

    pub fn is_settled_delegation(&self) -> bool {
        is_settled_delegation(&self.held)
    }

    pub fn has_active_assistant_turn(&self) -> bool {
        self.held.has_active_assistant_turn()
    }

    pub fn awaiting_approvals(&self) -> Vec<&ToolItem> {
        self.held.awaiting_approvals()
    }

    pub fn asked_questions(&self) -> Vec<(ItemId, ValidatedQuestionRequest)> {
        self.held.asked_questions()
    }

    pub fn plan_review(&self) -> Option<&PlanReview> {
        self.held.plan_review()
    }
}
