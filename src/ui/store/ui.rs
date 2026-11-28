//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Model act on (the frame's phase, the Git Snapshot, the Exit
//! Confirmation, whether to quit, the active theme), each written by the event that changes it.

use crate::agent::protocol::ProviderEntry;
use crate::agent::types::ItemId;
use crate::ui::realm::types::{AppliedPrompt, PromptQueue, WaitingSession};
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::theme::{self, UiTheme};
use crate::ui::views::footer::{ExitConfirmation, GitSnapshot};
use std::time::Instant;
use uuid::Uuid;

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// The active theme: its canonical name and the resolved colours, shared by every themed
/// Component.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActiveTheme {
    pub name: &'static str,
    pub theme: UiTheme,
}

impl ActiveTheme {
    /// The theme `name` resolves to, under its canonical name.
    pub(crate) fn named(name: &str) -> Self {
        Self {
            name: theme::canonical_name(name),
            theme: theme::resolve(name),
        }
    }
}

impl Default for ActiveTheme {
    fn default() -> Self {
        Self::named("default")
    }
}

/// What was asked of the Checklist's scroll, as counts the Checklist compares with the ones it
/// last applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChecklistScroll {
    /// How many times it was sent back to the top (toggled or collapsed).
    pub tops: u64,
    /// Pages down less pages up since the last top.
    pub pages: i64,
}

impl ChecklistScroll {
    fn to_top(self) -> Self {
        Self {
            tops: self.tops + 1,
            pages: 0,
        }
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
    /// The latest Git Snapshot, once a probe has returned one.
    pub git: Option<GitSnapshot>,
    /// Whether the Exit Confirmation window is open.
    pub exit: ExitConfirmation,
    /// The run loop ends: something asked Miso to quit.
    pub quit: bool,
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
    /// Running children the user hid from the agent blocks.
    pub hidden_children: imbl::HashSet<Uuid>,
    /// The child the inspector is showing, if it is open.
    pub inspected: Option<Uuid>,
    /// What was asked of the Checklist's scroll; the Checklist answers the difference from what it
    /// last applied.
    pub checklist_scroll: ChecklistScroll,
    /// The Config Prompt is open and lists these providers.
    pub config: Option<Vec<ProviderEntry>>,
    /// How many times the Config Prompt was opened from closed: the prompt resets its drafts
    /// when this moves.
    pub config_opens: u64,
    /// The `/permissions` panel is open.
    pub permissions_open: bool,
    /// How many times the panel was opened from closed.
    pub permissions_opens: u64,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
            phase: 0,
            git: None,
            exit: ExitConfirmation::Disarmed,
            quit: false,
            turn: TurnState::default(),
            prompts: PromptQueue::default(),
            applied_prompt: AppliedPrompt::default(),
            theme: ActiveTheme::default(),
            hidden_children: imbl::HashSet::new(),
            inspected: None,
            checklist_scroll: ChecklistScroll::default(),
            config: None,
            config_opens: 0,
            permissions_open: false,
            permissions_opens: 0,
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
    /// A probe returned this Git Snapshot.
    Git(GitSnapshot),
    /// The Exit Confirmation window opened at this time, or closed.
    Exit(Option<Instant>),
    /// Miso is to quit, or not.
    Quit(bool),
    /// The turn summary's history changed.
    Turn(TurnAction),
    /// The prompt queue changed.
    Prompts(PromptAction),
    /// This theme is now active.
    Theme(Box<ActiveTheme>),
    /// Child `id` is hidden from the agent blocks if it was shown, shown if it was hidden.
    ToggleChildHidden(Uuid),
    /// The inspector shows this child, or is closed.
    Inspect(Option<Uuid>),
    /// A new Session has no children to hide and none to inspect.
    ForgetChildren,
    /// PgUp or PgDn: the Checklist moves a page. Ignored unless it is expanded.
    PageChecklist { down: bool },
    /// `/config`: the Config Prompt opens listing these providers, or refreshes them if open.
    OpenConfig(Vec<ProviderEntry>),
    /// The Config Prompt closed.
    CloseConfig,
    /// `/permissions`: the panel opens.
    OpenPermissions,
    /// The panel closed.
    ClosePermissions,
}

/// The pure reducer: `fn(state, action) -> state`.
pub(crate) fn reduce(state: UiState, action: UiAction) -> UiState {
    match action {
        UiAction::Resized(width, height) => UiState {
            size: (width, height),
            ..state
        },
        UiAction::ToggleChecklist => {
            let mut state = state;
            state.checklist_expanded = !state.checklist_expanded;
            state.checklist_scroll = state.checklist_scroll.to_top();
            state
        }
        UiAction::CollapseChecklist => {
            let mut state = state;
            state.checklist_expanded = false;
            state.checklist_scroll = state.checklist_scroll.to_top();
            state
        }
        UiAction::PageChecklist { down } => {
            let mut state = state;
            if state.checklist_expanded {
                state.checklist_scroll.pages += if down { 1 } else { -1 };
            }
            state
        }
        UiAction::OpenConfig(providers) => UiState {
            config_opens: state.config_opens + u64::from(state.config.is_none()),
            config: Some(providers),
            ..state
        },
        UiAction::CloseConfig => UiState {
            config: None,
            ..state
        },
        UiAction::OpenPermissions => UiState {
            permissions_opens: state.permissions_opens + u64::from(!state.permissions_open),
            permissions_open: true,
            ..state
        },
        UiAction::ClosePermissions => UiState {
            permissions_open: false,
            ..state
        },
        UiAction::Phase(phase) => UiState { phase, ..state },
        UiAction::Git(snapshot) => UiState {
            git: Some(snapshot),
            ..state
        },
        UiAction::Quit(quit) => UiState { quit, ..state },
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
        UiAction::ToggleChildHidden(id) => {
            let mut state = state;
            if state.hidden_children.remove(&id).is_none() {
                state.hidden_children.insert(id);
            }
            state
        }
        UiAction::Inspect(inspected) => UiState { inspected, ..state },
        UiAction::ForgetChildren => UiState {
            hidden_children: imbl::HashSet::new(),
            inspected: None,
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

/// Selector: whether Miso is to quit.
pub(crate) fn quit(state: &UiState) -> bool {
    state.quit
}

/// Selector: whether the Checklist is expanded.
pub(crate) fn checklist_expanded(state: &UiState) -> bool {
    state.checklist_expanded
}

/// Selector: the resolved theme.
pub(crate) fn theme(state: &UiState) -> UiTheme {
    state.theme.theme.clone()
}

/// Selector: the running children the user hid.
pub(crate) fn hidden_children(state: &UiState) -> imbl::HashSet<Uuid> {
    state.hidden_children.clone()
}

/// Selector: the child the inspector is showing, if it is open.
pub(crate) fn inspected(state: &UiState) -> Option<Uuid> {
    state.inspected
}

/// Selector: what was asked of the Checklist's scroll.
pub(crate) fn checklist_scroll(state: &UiState) -> ChecklistScroll {
    state.checklist_scroll
}

/// Selector: how many times the Config Prompt was opened, and the providers it lists while open.
pub(crate) fn config_opening(state: &UiState) -> (u64, Option<Vec<ProviderEntry>>) {
    (state.config_opens, state.config.clone())
}

/// Selector: whether the Config Prompt is open.
pub(crate) fn config_open(state: &UiState) -> bool {
    state.config.is_some()
}

/// Selector: whether the `/permissions` panel is open.
pub(crate) fn permissions_open(state: &UiState) -> bool {
    state.permissions_open
}

/// Selector: how many times the panel was opened from closed.
pub(crate) fn permissions_opens(state: &UiState) -> u64 {
    state.permissions_opens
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
    fn quit_is_off_until_asked_then_stays_on_until_withdrawn() {
        let mut store = UiStore::default();
        assert!(!store.select(quit));
        store.dispatch(UiAction::Resized(10, 10));
        assert!(!store.select(quit));
        store.dispatch(UiAction::Quit(true));
        store.dispatch(UiAction::Phase(1));
        assert!(store.select(quit));
        store.dispatch(UiAction::Quit(false));
        assert!(!store.select(quit));
    }

    #[test]
    fn theme_defaults_then_is_replaced() {
        let mut store = UiStore::default();
        assert_eq!(store.select(|ui| ui.theme.name), "default");
        assert_eq!(store.select(theme), theme::resolve("default"));
        store.dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(|ui| ui.theme.name), "dracula");
        assert_eq!(store.select(theme), theme::resolve("dracula"));
    }

    #[test]
    fn hiding_toggles_inspecting_replaces_and_a_new_session_forgets_both() {
        let mut store = UiStore::default();
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        store.dispatch(UiAction::ToggleChildHidden(first));
        store.dispatch(UiAction::ToggleChildHidden(second));
        store.dispatch(UiAction::ToggleChildHidden(first));
        let hidden = store.select(hidden_children);
        assert!(hidden.contains(&second) && !hidden.contains(&first));

        assert_eq!(store.select(inspected), None);
        store.dispatch(UiAction::Inspect(Some(first)));
        store.dispatch(UiAction::Inspect(Some(second)));
        assert_eq!(store.select(inspected), Some(second));

        store.dispatch(UiAction::ForgetChildren);
        assert!(store.select(hidden_children).is_empty());
        assert_eq!(store.select(inspected), None);
    }

    #[test]
    fn a_top_zeroes_the_pages_before_it_and_a_page_needs_an_expanded_checklist() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::PageChecklist { down: true });
        assert_eq!(store.select(checklist_scroll), ChecklistScroll::default());
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::PageChecklist { down: true });
        store.dispatch(UiAction::PageChecklist { down: true });
        store.dispatch(UiAction::PageChecklist { down: false });
        assert_eq!(
            store.select(checklist_scroll),
            ChecklistScroll { tops: 1, pages: 1 }
        );
        store.dispatch(UiAction::CollapseChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::PageChecklist { down: true });
        assert_eq!(
            store.select(checklist_scroll),
            ChecklistScroll { tops: 3, pages: 1 }
        );
    }

    #[test]
    fn config_counts_an_opening_from_closed_and_a_reopen_while_open_only_refreshes() {
        let mut store = UiStore::default();
        assert_eq!(store.select(config_opening), (0, None));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        assert_eq!(store.select(config_opening), (1, Some(Vec::new())));
        assert!(store.select(config_open));
        store.dispatch(UiAction::CloseConfig);
        assert!(!store.select(config_open));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        assert_eq!(store.select(config_opening).0, 2);
    }

    #[test]
    fn permissions_counts_an_opening_from_closed() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::OpenPermissions);
        store.dispatch(UiAction::OpenPermissions);
        assert!(store.select(permissions_open));
        assert_eq!(store.select(permissions_opens), 1);
        store.dispatch(UiAction::ClosePermissions);
        assert!(!store.select(permissions_open));
        store.dispatch(UiAction::OpenPermissions);
        assert_eq!(store.select(permissions_opens), 2);
    }
}
