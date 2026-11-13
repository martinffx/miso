//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the footer and
//! activity facts the Model still owns and publishes for the Status Bar, Mode Line and Activity
//! Row to select, and the facts the Screen is derived from; later tasks add more facts.

use crate::agent::types::ItemId;
use crate::ui::realm::types::{AppliedPrompt, PromptQueue, WaitingSession};
use crate::ui::store::screen::{PromptBand, PromptKind};
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::views::footer::GitSnapshot;

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// What the Status Bar and Mode Line need from the Model: a Model ID chosen but not yet in force,
/// the Git Snapshot, and whether the Exit Confirmation window is open.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FooterFacts {
    /// The Model ID picked and sent, shown until the Session carries it.
    pub pending_model: Option<String>,
    pub git: Option<GitSnapshot>,
    pub exit_armed: bool,
}

/// What the Activity Row needs from the Model besides the turn, which it derives itself (see
/// `store::turn`). The Model still owns each of these.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ActivityFacts {
    pub disconnected: bool,
    /// A submission was sent and the Agent has not answered.
    pub awaiting: bool,
    pub tick: usize,
}

/// What the agent blocks need from the Model, which still owns launch order and delivery.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct AgentBlocksFacts {
    /// Running children the user hid.
    pub hidden: imbl::HashSet<uuid::Uuid>,
    /// Children whose result already landed in the root's turns, or that were first seen already
    /// settled.
    pub delivered: imbl::HashSet<uuid::Uuid>,
    pub tick: usize,
}

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub(crate) struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo, scrolled, instead of the compact few. The root layout
    /// needs it to size the Checklist, so it lives here; the scroll is the Checklist's own.
    pub checklist_expanded: bool,
    pub footer: FooterFacts,
    pub activity: ActivityFacts,
    pub agent_blocks: AgentBlocksFacts,
    /// The history-dependent state of the turn summary.
    pub turn: TurnState,
    /// The permissions panel is open.
    pub permissions_open: bool,
    /// The child the inspector views, when it is open.
    pub inspecting: Option<uuid::Uuid>,
    /// The prompt on screen, the rows it wants and whether it has the keys. Dropping the band
    /// drops its focus.
    pub prompt: Option<PromptBand>,
    /// The sessions with something waiting in first-waited order, and the decisions and replies
    /// already sent. Advanced once per new root: the order cannot be re-derived from a Session
    /// that no longer says when each began to wait.
    pub prompts: PromptQueue,
    /// The prompt head last applied to the screen.
    pub applied_prompt: AppliedPrompt,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
            footer: FooterFacts::default(),
            activity: ActivityFacts::default(),
            agent_blocks: AgentBlocksFacts::default(),
            turn: TurnState::default(),
            permissions_open: false,
            inspecting: None,
            prompt: None,
            prompts: PromptQueue::default(),
            applied_prompt: AppliedPrompt::default(),
        }
    }
}

/// What can happen to the prompt queue.
#[derive(Debug, Clone)]
pub(crate) enum PromptAction {
    /// A new root lists these sessions as waiting.
    Observed(Vec<WaitingSession>),
    /// The decision or reply for this item was sent.
    Sent(ItemId),
    /// The Agent rejected the decision or reply for this item.
    Rejected(ItemId),
    /// This head is now on screen.
    Applied(AppliedPrompt),
    /// A new Session starts with nothing waiting.
    Cleared,
}

/// Everything that changes the UI Store.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    /// The terminal was read and has this `(width, height)`.
    Resized(u16, u16),
    /// Ctrl-T: expand a compact Checklist or collapse an expanded one.
    ToggleChecklist,
    /// The Checklist goes back to compact (a new Session, no todos, or a permission prompt).
    CollapseChecklist,
    /// The footer facts changed.
    FooterChanged(FooterFacts),
    /// The activity facts changed.
    ActivityChanged(ActivityFacts),
    /// The agent blocks' facts changed.
    AgentBlocksChanged(AgentBlocksFacts),
    /// The turn summary's history changed.
    Turn(TurnAction),
    /// The permissions panel opened or closed.
    PermissionsOpen(bool),
    /// The inspector views this child, or is closed.
    Inspecting(Option<uuid::Uuid>),
    /// This prompt is on screen, or none is. A newly shown band starts without the keys; a change
    /// of kind forgets the rows and keeps the focus.
    PromptShown(Option<PromptKind>),
    /// The prompt on screen wants this many rows at the current width.
    PromptRows(u16),
    /// The prompt on screen has the keys, or the composer does. Nothing happens with no prompt.
    PromptFocused(bool),
    /// The prompt queue changed.
    Prompts(PromptAction),
}

/// The pure reducer: `fn(state, action) -> state`.
pub(crate) fn reduce(state: UiState, action: UiAction) -> UiState {
    match action {
        UiAction::Resized(width, height) => UiState {
            size: (width, height),
            ..state
        },
        UiAction::ToggleChecklist => UiState {
            checklist_expanded: !state.checklist_expanded,
            ..state
        },
        UiAction::CollapseChecklist => UiState {
            checklist_expanded: false,
            ..state
        },
        UiAction::FooterChanged(footer) => UiState { footer, ..state },
        UiAction::ActivityChanged(activity) => UiState { activity, ..state },
        UiAction::AgentBlocksChanged(agent_blocks) => UiState {
            agent_blocks,
            ..state
        },
        UiAction::Turn(action) => UiState {
            turn: state.turn.reduce(action),
            ..state
        },
        UiAction::PermissionsOpen(permissions_open) => UiState {
            permissions_open,
            ..state
        },
        UiAction::Inspecting(inspecting) => UiState {
            inspecting,
            ..state
        },
        UiAction::PromptShown(kind) => UiState {
            prompt: match (kind, state.prompt) {
                (Some(kind), Some(band)) if band.kind == kind => Some(band),
                (Some(kind), Some(band)) => Some(PromptBand {
                    kind,
                    rows: 0,
                    focused: band.focused,
                }),
                (Some(kind), None) => Some(PromptBand {
                    kind,
                    rows: 0,
                    focused: false,
                }),
                (None, _) => None,
            },
            ..state
        },
        UiAction::PromptRows(rows) => UiState {
            prompt: state.prompt.map(|band| PromptBand { rows, ..band }),
            ..state
        },
        UiAction::PromptFocused(focused) => UiState {
            prompt: state.prompt.map(|band| PromptBand { focused, ..band }),
            ..state
        },
        UiAction::Prompts(action) => {
            let mut state = state;
            match action {
                PromptAction::Observed(waiting) => state.prompts.observe(waiting),
                PromptAction::Sent(id) => state.prompts.mark_sent(id),
                PromptAction::Rejected(id) => state.prompts.reject(id),
                PromptAction::Applied(applied) => state.applied_prompt = applied,
                PromptAction::Cleared => {
                    state.prompts = PromptQueue::default();
                    state.applied_prompt = AppliedPrompt::default();
                }
            }
            state
        }
    }
}

/// Selector: the terminal's `(width, height)`.
pub(crate) fn terminal_size(state: &UiState) -> (u16, u16) {
    state.size
}

/// Selector: the footer facts.
pub(crate) fn footer_facts(state: &UiState) -> FooterFacts {
    state.footer.clone()
}

/// Selector: the activity facts.
pub(crate) fn activity_facts(state: &UiState) -> ActivityFacts {
    state.activity.clone()
}

/// Selector: the agent blocks' facts.
pub(crate) fn agent_blocks_facts(state: &UiState) -> AgentBlocksFacts {
    state.agent_blocks.clone()
}

/// Selector: whether the Checklist is expanded.
pub(crate) fn checklist_expanded(state: &UiState) -> bool {
    state.checklist_expanded
}

#[derive(Debug, Default)]
pub struct UiStore {
    state: UiState,
}

impl UiStore {
    pub(crate) fn select<T>(&self, selector: impl FnOnce(&UiState) -> T) -> T {
        selector(&self.state)
    }

    pub(crate) fn dispatch(&mut self, action: UiAction) {
        self.state = reduce(std::mem::take(&mut self.state), action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_the_fallback_until_resized() {
        let store = UiStore::default();
        assert_eq!(store.select(terminal_size), FALLBACK_TERMINAL_SIZE);
    }

    #[test]
    fn resized_replaces_the_size() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(120, 40));
        assert_eq!(store.select(terminal_size), (120, 40));
        store.dispatch(UiAction::Resized(30, 10));
        assert_eq!(store.select(terminal_size), (30, 10));
    }

    #[test]
    fn the_checklist_toggles_and_collapses() {
        let mut store = UiStore::default();
        assert!(!store.select(checklist_expanded));
        store.dispatch(UiAction::ToggleChecklist);
        assert!(store.select(checklist_expanded));
        store.dispatch(UiAction::Resized(10, 10));
        assert!(store.select(checklist_expanded));
        store.dispatch(UiAction::CollapseChecklist);
        assert!(!store.select(checklist_expanded));
        store.dispatch(UiAction::CollapseChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        assert!(!store.select(checklist_expanded));
    }

    #[test]
    fn footer_and_activity_facts_replace_what_was_there() {
        let mut store = UiStore::default();
        assert_eq!(store.select(footer_facts), FooterFacts::default());
        assert_eq!(store.select(activity_facts), ActivityFacts::default());
        let footer = FooterFacts {
            pending_model: Some("m".into()),
            git: Some(GitSnapshot::NoBranch),
            exit_armed: true,
        };
        store.dispatch(UiAction::FooterChanged(footer.clone()));
        let activity = ActivityFacts {
            awaiting: true,
            tick: 3,
            ..ActivityFacts::default()
        };
        store.dispatch(UiAction::ActivityChanged(activity.clone()));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(footer_facts), footer);
        assert_eq!(store.select(activity_facts), activity);
        store.dispatch(UiAction::FooterChanged(FooterFacts::default()));
        assert_eq!(store.select(footer_facts), FooterFacts::default());
        assert_eq!(store.select(activity_facts), activity);
    }

    fn prompt_focused(state: &UiState) -> Option<bool> {
        state.prompt.map(|band| band.focused)
    }

    #[test]
    fn hiding_the_prompt_drops_its_focus_and_a_later_band_starts_without_it() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::PromptFocused(true));
        assert_eq!(
            store.select(prompt_focused),
            None,
            "no band, nothing to focus"
        );
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Approval)));
        assert_eq!(store.select(prompt_focused), Some(false));
        store.dispatch(UiAction::PromptFocused(true));
        assert_eq!(store.select(prompt_focused), Some(true));
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Question)));
        assert_eq!(
            store.select(prompt_focused),
            Some(true),
            "a change of kind keeps it"
        );
        store.dispatch(UiAction::PromptShown(None));
        assert_eq!(store.select(prompt_focused), None);
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Approval)));
        assert_eq!(store.select(prompt_focused), Some(false));
        store.dispatch(UiAction::PromptFocused(true));
        assert_eq!(store.select(prompt_focused), Some(true));
    }
}
