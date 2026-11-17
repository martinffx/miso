//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Model act on (the frame's phase, the submission awaiting an answer, the
//! Git Snapshot, the Model ID picked, the Exit Confirmation), each written by the event that
//! changes it.

use crate::agent::types::ItemId;
use crate::config::ModelId;
use crate::ui::realm::types::{AppliedPrompt, AwaitingSubmission, PromptQueue, WaitingSession};
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::theme::{self, UiTheme};
use crate::ui::views::footer::{ExitConfirmation, GitSnapshot};
use std::time::Instant;

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// The active theme: its canonical name and the resolved colours, shared by every themed
/// Component.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActiveTheme {
    pub name: String,
    pub theme: UiTheme,
}

impl ActiveTheme {
    /// The theme `name` resolves to, under its canonical name.
    pub(crate) fn named(name: &str) -> Self {
        Self {
            name: theme::canonical_name(name).to_string(),
            theme: theme::resolve(name),
        }
    }
}

impl Default for ActiveTheme {
    fn default() -> Self {
        Self::named("default")
    }
}

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub(crate) struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo, scrolled, instead of the compact few. The root layout
    /// needs it to size the Checklist, so it lives here; the scroll is the Checklist's own.
    pub checklist_expanded: bool,
    /// The animation phase of the current frame, written once at the start of each frame; 0
    /// before the first.
    pub phase: usize,
    /// A submission was sent and the Agent has not answered.
    pub awaiting: Option<AwaitingSubmission>,
    /// The latest Git Snapshot, once a probe has returned one.
    pub git: Option<GitSnapshot>,
    /// The Model ID picked and sent, shown until the Session carries it.
    pub pending_model: Option<ModelId>,
    /// Whether the Exit Confirmation window is open.
    pub exit: ExitConfirmation,
    /// The history-dependent state of the turn summary.
    pub turn: TurnState,
    /// The sessions with something waiting in first-waited order, and the decisions and replies
    /// already sent. Advanced once per new root: the order cannot be re-derived from a Session
    /// that no longer says when each began to wait.
    pub prompts: PromptQueue,
    /// The prompt head last applied to the screen.
    pub applied_prompt: AppliedPrompt,
    /// The active theme, written by `/theme`, the Themes picker and `/config`.
    pub theme: ActiveTheme,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
            phase: 0,
            awaiting: None,
            git: None,
            pending_model: None,
            exit: ExitConfirmation::Disarmed,
            turn: TurnState::default(),
            prompts: PromptQueue::default(),
            applied_prompt: AppliedPrompt::default(),
            theme: ActiveTheme::default(),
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
    /// A frame began in this animation phase.
    Phase(usize),
    /// A submission is awaiting the Agent's answer, or none is.
    Awaiting(Option<AwaitingSubmission>),
    /// A probe returned this Git Snapshot.
    Git(GitSnapshot),
    /// This Model ID was picked and sent, or none is pending.
    PendingModel(Option<ModelId>),
    /// The Exit Confirmation window opened at this time, or closed.
    Exit(Option<Instant>),
    /// The turn summary's history changed.
    Turn(TurnAction),
    /// The prompt queue changed.
    Prompts(PromptAction),
    /// This theme is now active.
    Theme(Box<ActiveTheme>),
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
        UiAction::Phase(phase) => UiState { phase, ..state },
        UiAction::Awaiting(awaiting) => UiState { awaiting, ..state },
        UiAction::Git(snapshot) => UiState {
            git: Some(snapshot),
            ..state
        },
        UiAction::PendingModel(pending_model) => UiState {
            pending_model,
            ..state
        },
        UiAction::Exit(now) => UiState {
            exit: now.map_or(ExitConfirmation::Disarmed, |now| {
                let mut exit = ExitConfirmation::Disarmed;
                exit.arm(now);
                exit
            }),
            ..state
        },
        UiAction::Turn(action) => UiState {
            turn: state.turn.reduce(action),
            ..state
        },
        UiAction::Theme(theme) => UiState {
            theme: *theme,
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

/// Selector: the animation phase of the current frame.
pub(crate) fn phase(state: &UiState) -> usize {
    state.phase
}

/// Selector: whether the Checklist is expanded.
pub(crate) fn checklist_expanded(state: &UiState) -> bool {
    state.checklist_expanded
}

/// Selector: the resolved theme.
pub(crate) fn theme(state: &UiState) -> UiTheme {
    state.theme.theme.clone()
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
    fn phase_git_and_exit_replace_what_was_there() {
        let mut store = UiStore::default();
        assert_eq!(store.select(phase), 0);
        store.dispatch(UiAction::Phase(3));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(phase), 3);
        store.dispatch(UiAction::Git(GitSnapshot::NoBranch));
        store.dispatch(UiAction::PendingModel(None));
        assert_eq!(
            store.select(|ui| ui.git.clone()),
            Some(GitSnapshot::NoBranch)
        );
        let now = Instant::now();
        store.dispatch(UiAction::Exit(Some(now)));
        assert!(store.select(|ui| ui.exit.is_armed(now)));
        store.dispatch(UiAction::Exit(None));
        assert!(!store.select(|ui| ui.exit.is_armed(now)));
    }

    #[test]
    fn theme_defaults_then_is_replaced() {
        let mut store = UiStore::default();
        assert_eq!(store.select(|ui| ui.theme.name.clone()), "default");
        assert_eq!(store.select(theme), theme::resolve("default"));
        store.dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(|ui| ui.theme.name.clone()), "dracula");
        assert_eq!(store.select(theme), theme::resolve("dracula"));
    }
}
