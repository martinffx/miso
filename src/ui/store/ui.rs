//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size and whether the Checklist is expanded; later tasks add more
//! facts.

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// What the UI Store knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo, scrolled, instead of the compact few. The root layout
    /// needs it to size the Checklist, so it lives here; the scroll is the Checklist's own.
    pub checklist_expanded: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
        }
    }
}

/// Everything that changes the UI Store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiAction {
    /// The terminal was read and has this `(width, height)`.
    Resized(u16, u16),
    /// Ctrl-T: expand a compact Checklist or collapse an expanded one.
    ToggleChecklist,
    /// The Checklist goes back to compact (a new Session, no todos, or a permission prompt).
    CollapseChecklist,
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
    }
}

/// Selector: the terminal's `(width, height)`.
pub(crate) fn terminal_size(state: &UiState) -> (u16, u16) {
    state.size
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
        self.state = reduce(self.state, action);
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
}
