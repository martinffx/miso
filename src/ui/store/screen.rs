//! The Screen: what the UI shows and who receives keys, derived from the published Session and
//! what the Model owns (the permissions panel, the inspector, the prompt band), never stored. A prompt on screen has the keys and replaces the Composer.

use crate::agent::types::Session;

/// Which prompt is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptKind {
    Approval,
    Question,
    Config,
}

/// The one prompt band and the rows it wants at the terminal's width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptBand {
    pub kind: PromptKind,
    pub rows: u16,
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
    /// Whether a prompt over the root layout takes the whole frame: the layout leaves it `room`
    /// rows, fewer than it needs (`min_rows`, or what it wants if that is less), so what it asks
    /// about could not be read. Over the permissions panel or the inspector the prompt keeps its
    /// bottom band.
    pub(crate) fn prompt_fills_frame(&self, room: u16, min_rows: u16) -> bool {
        self.base == Base::Root
            && self
                .prompt
                .is_some_and(|band| room < min_rows.min(band.rows))
    }
}

/// Selector: the Screen for the published Session (`None` before the first publish), the child
/// the inspector views, whether the permissions panel is open and the prompt band. An inspector
/// whose child the Session no longer lists is the root.
pub(crate) fn screen(
    session: Option<&Session>,
    inspecting: Option<uuid::Uuid>,
    permissions_open: bool,
    prompt: Option<PromptBand>,
) -> Screen {
    let base = match inspecting {
        Some(child) if lists_child(session, child) => Base::Inspector(child),
        _ if permissions_open => Base::Permissions,
        _ => Base::Root,
    };
    let keys = match (prompt, base) {
        (Some(band), _) => Keys::Prompt(band.kind),
        (None, Base::Permissions) => Keys::Permissions,
        (None, Base::Inspector(_)) => Keys::Inspector,
        (None, Base::Root) => Keys::Composer,
    };
    Screen { base, prompt, keys }
}

fn lists_child(session: Option<&Session>, child: uuid::Uuid) -> bool {
    session.is_some_and(|session| session.live().children().iter().any(|(id, _)| *id == child))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(kind: PromptKind, rows: u16) -> Option<PromptBand> {
        Some(PromptBand { kind, rows })
    }

    #[test]
    fn nothing_open_is_the_root_with_the_composer_keys() {
        let screen = screen(None, None, false, None);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.prompt, None);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_prompt_has_the_keys_over_any_base() {
        let approval = band(PromptKind::Approval, 6);
        assert_eq!(
            screen(None, None, false, approval).keys,
            Keys::Prompt(PromptKind::Approval)
        );
        assert_eq!(screen(None, None, false, None).keys, Keys::Composer);
    }

    #[test]
    fn a_question_over_an_open_permissions_panel_is_one_screen() {
        let screen = screen(None, None, true, band(PromptKind::Question, 3));
        assert_eq!(screen.base, Base::Permissions);
        assert_eq!(screen.prompt, band(PromptKind::Question, 3));
        assert_eq!(screen.keys, Keys::Prompt(PromptKind::Question));
    }

    #[test]
    fn an_inspector_whose_child_is_not_listed_is_the_root() {
        let screen = screen(None, Some(uuid::Uuid::new_v4()), false, None);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_prompt_over_the_root_fills_a_squeezed_frame() {
        for kind in [PromptKind::Approval, PromptKind::Question] {
            let prompt = band(kind, 8);
            let root = screen(None, None, false, prompt);
            assert!(root.prompt_fills_frame(3, 4));
            assert!(!root.prompt_fills_frame(4, 4));
            assert!(
                !screen(None, None, true, prompt).prompt_fills_frame(0, 4),
                "keeps its bottom band"
            );
        }
    }
}
