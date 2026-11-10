//! The Screen: what the UI shows and who receives keys, derived from the published Session and
//! the UI Store, never stored. The prompt band's stored focus decides whether a waiting prompt has
//! the keys, so deleting a draft while a prompt waits does not move them.

use crate::agent::types::Session;
use crate::ui::store::ui::UiState;

/// Which prompt is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptKind {
    Approval,
    Question,
}

/// The one prompt band, the rows it wants at the terminal's width, and whether it has the keys.
/// Focus is set when a prompt arrives over an empty, idle composer with no picker open, on
/// Ctrl-O, and when a key types through to the composer; never recomputed from the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptBand {
    pub kind: PromptKind,
    pub rows: u16,
    pub focused: bool,
}

/// What fills the frame under the prompt band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Base {
    /// The root layout: stream, composer and footer.
    Root,
    /// A Viewed Agent's inspector.
    Inspector(uuid::Uuid),
    /// The permissions panel.
    Permissions,
}

/// Who receives keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keys {
    Composer,
    Inspector,
    Permissions,
    Prompt(PromptKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Screen {
    pub base: Base,
    pub prompt: Option<PromptBand>,
    pub keys: Keys,
}

impl Screen {
    /// Whether the prompt has the keys.
    pub(crate) fn prompt_has_keys(&self) -> bool {
        matches!(self.keys, Keys::Prompt(_))
    }

    /// Whether a permission prompt that has the keys takes the whole frame: the root layout leaves
    /// it `room` rows, fewer than it needs (`min_rows`, or what it wants if that is less), so the
    /// command it asks about could not be read. A question only needs its first line, and over the
    /// permissions panel the prompt keeps its bottom band.
    pub(crate) fn prompt_fills_frame(&self, room: u16, min_rows: u16) -> bool {
        self.base == Base::Root
            && self.keys == Keys::Prompt(PromptKind::Approval)
            && self
                .prompt
                .is_some_and(|band| room < min_rows.min(band.rows))
    }
}

/// Selector: the Screen for the published Session (`None` before the first publish) and the UI
/// Store. An inspector whose child the Session no longer lists is the root.
pub(crate) fn screen(session: Option<&Session>, ui: &UiState) -> Screen {
    let base = match ui.inspecting {
        Some(child) if lists_child(session, child) => Base::Inspector(child),
        _ if ui.permissions_open => Base::Permissions,
        _ => Base::Root,
    };
    let keys = match ui.prompt {
        Some(PromptBand {
            kind,
            focused: true,
            ..
        }) => Keys::Prompt(kind),
        _ => match base {
            Base::Permissions => Keys::Permissions,
            Base::Inspector(_) => Keys::Inspector,
            Base::Root => Keys::Composer,
        },
    };
    Screen {
        base,
        prompt: ui.prompt,
        keys,
    }
}

fn lists_child(session: Option<&Session>, child: uuid::Uuid) -> bool {
    session.is_some_and(|session| session.live().children().iter().any(|(id, _)| *id == child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::ui::{UiAction, UiStore};

    fn band(kind: PromptKind) -> PromptBand {
        PromptBand {
            kind,
            rows: 6,
            focused: false,
        }
    }

    fn store() -> UiStore {
        UiStore::default()
    }

    fn derive(store: &UiStore) -> Screen {
        store.select(|ui| screen(None, ui))
    }

    #[test]
    fn nothing_open_is_the_root_with_the_composer_keys() {
        let screen = derive(&store());
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.prompt, None);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_waiting_prompt_has_the_keys_only_once_prompt_focused_is_stored() {
        let mut store = store();
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Approval)));
        assert_eq!(derive(&store).keys, Keys::Composer);
        store.dispatch(UiAction::PromptFocused(true));
        assert_eq!(derive(&store).keys, Keys::Prompt(PromptKind::Approval));
        // Nothing else about the draft or the frame moves the keys back.
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(derive(&store).keys, Keys::Prompt(PromptKind::Approval));
    }

    #[test]
    fn a_question_over_an_open_permissions_panel_is_one_screen() {
        let mut store = store();
        store.dispatch(UiAction::PermissionsOpen(true));
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Question)));
        store.dispatch(UiAction::PromptRows(3));
        let screen = derive(&store);
        assert_eq!(screen.base, Base::Permissions);
        assert_eq!(
            screen.prompt,
            Some(PromptBand {
                rows: 3,
                ..band(PromptKind::Question)
            })
        );
        assert_eq!(screen.keys, Keys::Permissions);
        store.dispatch(UiAction::PromptFocused(true));
        assert_eq!(derive(&store).keys, Keys::Prompt(PromptKind::Question));
    }

    #[test]
    fn an_inspector_whose_child_is_not_listed_is_the_root() {
        let mut store = store();
        store.dispatch(UiAction::Inspecting(Some(uuid::Uuid::new_v4())));
        let screen = derive(&store);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn only_a_focused_approval_over_the_root_fills_a_squeezed_frame() {
        let mut store = store();
        store.dispatch(UiAction::PromptShown(Some(PromptKind::Approval)));
        store.dispatch(UiAction::PromptRows(8));
        assert!(
            !derive(&store).prompt_fills_frame(1, 4),
            "composer has the keys"
        );
        store.dispatch(UiAction::PromptFocused(true));
        assert!(derive(&store).prompt_fills_frame(3, 4));
        assert!(!derive(&store).prompt_fills_frame(4, 4));
        store.dispatch(UiAction::PermissionsOpen(true));
        assert!(
            !derive(&store).prompt_fills_frame(0, 4),
            "keeps its bottom band"
        );
    }
}
