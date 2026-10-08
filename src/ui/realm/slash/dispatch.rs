use super::picker::PickerKind;
use super::registry::{RecognizedSlash, SlashCommandId, recognize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashOutcome {
    OpenPicker(PickerKind),
    NewSession,
    Quit,
    /// Open the permissions panel. Not a picker: the panel needs add/remove interaction.
    OpenPermissions,
}

pub fn dispatch(input: &str) -> Option<SlashOutcome> {
    match recognize(input) {
        RecognizedSlash::Empty => Some(SlashOutcome::OpenPicker(PickerKind::Commands)),
        RecognizedSlash::Command(resolved) => Some(match resolved.command.id {
            SlashCommandId::Agents => SlashOutcome::OpenPicker(PickerKind::Agents),
            SlashCommandId::Help => SlashOutcome::OpenPicker(PickerKind::Help),
            SlashCommandId::Clear => SlashOutcome::NewSession,
            SlashCommandId::Quit => SlashOutcome::Quit,
            SlashCommandId::Model => SlashOutcome::OpenPicker(PickerKind::Models),
            SlashCommandId::Theme => SlashOutcome::OpenPicker(PickerKind::Themes),
            SlashCommandId::Mode => SlashOutcome::OpenPicker(PickerKind::Modes),
            SlashCommandId::Permissions => SlashOutcome::OpenPermissions,
        }),
        RecognizedSlash::Text(_) | RecognizedSlash::Unknown(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_dispatches_to_help_picker() {
        assert_eq!(
            dispatch("/help"),
            Some(SlashOutcome::OpenPicker(PickerKind::Help))
        );
    }

    #[test]
    fn clear_dispatches_to_new_session() {
        assert_eq!(dispatch("/clear"), Some(SlashOutcome::NewSession));
    }

    #[test]
    fn empty_slash_dispatches_to_commands_picker() {
        assert_eq!(
            dispatch("/"),
            Some(SlashOutcome::OpenPicker(PickerKind::Commands))
        );
    }

    #[test]
    fn quit_alias_dispatches_to_quit() {
        assert_eq!(dispatch("/exit"), Some(SlashOutcome::Quit));
    }

    #[test]
    fn model_and_theme_dispatch_to_secondary_pickers() {
        assert_eq!(
            dispatch("/model"),
            Some(SlashOutcome::OpenPicker(PickerKind::Models))
        );
        assert_eq!(
            dispatch("/theme"),
            Some(SlashOutcome::OpenPicker(PickerKind::Themes))
        );
        assert_eq!(
            dispatch("/mode"),
            Some(SlashOutcome::OpenPicker(PickerKind::Modes))
        );
    }

    #[test]
    fn permissions_dispatches_to_permissions_panel() {
        assert_eq!(
            dispatch("/permissions"),
            Some(SlashOutcome::OpenPermissions)
        );
        // It is a panel with its own add/remove interaction, not a picker.
        assert_ne!(
            dispatch("/permissions"),
            Some(SlashOutcome::OpenPicker(PickerKind::Commands))
        );
    }

    #[test]
    fn unknown_slash_does_not_dispatch() {
        assert_eq!(dispatch("/unknown"), None);
    }
}
