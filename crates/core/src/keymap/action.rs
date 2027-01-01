//! `KeyAction`: everything a key can be bound to, with its config ID, description and default keys.

use crate::command::registry::{SlashCommandId, commands};

use EditCommand as E;
use KeyAction::{Edit, OpenPicker};

/// A text-editing intent. The keymap's own enum, so it needs nothing from the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditCommand {
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    WordBack,
    WordForward,
    LineStart,
    LineEnd,
    DeleteForward,
    DeleteWordBack,
    DeleteWordForward,
    DeleteToEnd,
    DeleteToStart,
    Tab,
}

/// The pickers a key can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PickerKind {
    Commands,
    Help,
    Files,
}

/// Something a key sequence runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    /// A built-in slash command, run as the Command Picker would run it.
    Command(SlashCommandId),
    Submit,
    Newline,
    SendQueued,
    Interrupt,
    Cancel,
    CycleMode,
    ChecklistToggle,
    VerboseToggle,
    TranscriptSelect,
    TranscriptFind,
    OpenPicker(PickerKind),
    Edit(EditCommand),
}

/// A non-command action's row: config ID, description and default keys. In a default key,
/// `<leader>` stands for the leader chord.
struct Row {
    id: &'static str,
    action: KeyAction,
    description: &'static str,
    keys: &'static [&'static str],
}

const fn row(
    id: &'static str,
    action: KeyAction,
    description: &'static str,
    keys: &'static [&'static str],
) -> Row {
    Row {
        id,
        action,
        description,
        keys,
    }
}

const ROWS: &[Row] = &[
    row(
        "composer.submit",
        KeyAction::Submit,
        "Send the draft",
        &["enter"],
    ),
    row(
        "composer.newline",
        KeyAction::Newline,
        "Insert a newline",
        &["shift+enter", "alt+enter"],
    ),
    row(
        "composer.send_queued",
        KeyAction::SendQueued,
        "Send queued messages now",
        &["ctrl+enter"],
    ),
    row(
        "composer.interrupt",
        KeyAction::Interrupt,
        "Interrupt the running turn",
        &["esc"],
    ),
    row("composer.cancel", KeyAction::Cancel, "Cancel", &["ctrl+c"]),
    row(
        "composer.cycle_mode",
        KeyAction::CycleMode,
        "Cycle the prompt mode",
        &["shift+tab"],
    ),
    row(
        "checklist.toggle",
        KeyAction::ChecklistToggle,
        "Expand or collapse the checklist",
        &["ctrl+t"],
    ),
    row(
        "verbose.toggle",
        KeyAction::VerboseToggle,
        "Toggle detail between quiet and normal or normal and verbose",
        &["ctrl+o"],
    ),
    row(
        "transcript.select",
        KeyAction::TranscriptSelect,
        "Select transcript text with the keyboard",
        &["ctrl+space"],
    ),
    row(
        "transcript.find",
        KeyAction::TranscriptFind,
        "Find text in the transcript",
        &["f3"],
    ),
    row(
        "picker.commands",
        OpenPicker(PickerKind::Commands),
        "Open the command picker",
        &["/"],
    ),
    row(
        "picker.help",
        OpenPicker(PickerKind::Help),
        "Open the help picker",
        &["?"],
    ),
    row(
        "picker.files",
        OpenPicker(PickerKind::Files),
        "Open the file picker",
        &["@"],
    ),
    row(
        "editor.cursor.left",
        Edit(E::CursorLeft),
        "Move the cursor left",
        &["left", "ctrl+b"],
    ),
    row(
        "editor.cursor.right",
        Edit(E::CursorRight),
        "Move the cursor right",
        &["right", "ctrl+f"],
    ),
    row(
        "editor.cursor.up",
        Edit(E::CursorUp),
        "Move the cursor up",
        &["up", "ctrl+p"],
    ),
    row(
        "editor.cursor.down",
        Edit(E::CursorDown),
        "Move the cursor down",
        &["down", "ctrl+n"],
    ),
    row(
        "editor.line.start",
        Edit(E::LineStart),
        "Move to the start of the line",
        &["home", "ctrl+a"],
    ),
    row(
        "editor.line.end",
        Edit(E::LineEnd),
        "Move to the end of the line",
        &["end", "ctrl+e"],
    ),
    row(
        "editor.word.back",
        Edit(E::WordBack),
        "Move back a word",
        &["alt+b"],
    ),
    row(
        "editor.word.forward",
        Edit(E::WordForward),
        "Move forward a word",
        &["alt+f"],
    ),
    row(
        "editor.delete.forward",
        Edit(E::DeleteForward),
        "Delete the character after the cursor",
        &["delete", "ctrl+d"],
    ),
    row(
        "editor.delete.word_back",
        Edit(E::DeleteWordBack),
        "Delete the word before the cursor",
        &["ctrl+w", "alt+backspace"],
    ),
    row(
        "editor.delete.word_forward",
        Edit(E::DeleteWordForward),
        "Delete the word after the cursor",
        &["alt+d"],
    ),
    row(
        "editor.delete.to_end",
        Edit(E::DeleteToEnd),
        "Delete to the end of the line",
        &["ctrl+k"],
    ),
    row(
        "editor.delete.to_start",
        Edit(E::DeleteToStart),
        "Delete to the start of the line",
        &["ctrl+u"],
    ),
    row("editor.tab", Edit(E::Tab), "Insert a tab", &["tab"]),
];

/// Default keys of each `command.<name>` action.
const COMMAND_KEYS: &[(SlashCommandId, &[&str])] = &[
    (SlashCommandId::Help, &["<leader>h"]),
    (SlashCommandId::Clear, &["<leader>n"]),
    (SlashCommandId::Quit, &["<leader>q"]),
    (SlashCommandId::Model, &["<leader>m"]),
    (SlashCommandId::Theme, &["<leader>t"]),
    (SlashCommandId::Mode, &["<leader>o"]),
    (SlashCommandId::Plan, &["<leader>p"]),
    (SlashCommandId::Agents, &["<leader>a"]),
    (SlashCommandId::Usage, &["<leader>b"]),
    (SlashCommandId::Context, &["<leader>w"]),
    (SlashCommandId::Permissions, &["<leader>s"]),
    (SlashCommandId::Auto, &["<leader>u"]),
    (SlashCommandId::Yolo, &["<leader>y"]),
    (SlashCommandId::Config, &["<leader>c"]),
    (SlashCommandId::Mcp, &["<leader>i"]),
    (SlashCommandId::Trust, &["<leader>d"]),
    (SlashCommandId::Reload, &["<leader>e"]),
    (SlashCommandId::Update, &["<leader>g"]),
    (SlashCommandId::Restart, &["<leader>r"]),
    (SlashCommandId::Exit, &["<leader>x"]),
];

impl KeyAction {
    /// Every action: the built-in commands in registry order, then the rest in table order.
    pub fn all() -> impl Iterator<Item = KeyAction> {
        commands()
            .iter()
            .map(|command| KeyAction::Command(command.id))
            .chain(ROWS.iter().map(|row| row.action))
    }

    /// The action named by a config ID such as `command.model` or `composer.submit`.
    pub fn from_id(id: &str) -> Option<KeyAction> {
        if let Some(name) = id.strip_prefix("command.") {
            return commands()
                .iter()
                .find(|command| command.name == name)
                .map(|command| KeyAction::Command(command.id));
        }
        ROWS.iter().find(|row| row.id == id).map(|row| row.action)
    }

    /// The config ID, such as `command.model`.
    pub fn id(self) -> String {
        match self {
            KeyAction::Command(id) => format!("command.{}", command_name(id)),
            _ => self.row().map_or_else(String::new, |row| row.id.to_owned()),
        }
    }

    /// A short description for which-key.
    pub fn description(self) -> &'static str {
        match self {
            KeyAction::Command(id) => commands()
                .iter()
                .find(|command| command.id == id)
                .map_or("", |command| command.description),
            _ => self.row().map_or("", |row| row.description),
        }
    }

    /// The default key sequences as written in config (`<leader>` for the leader chord).
    pub fn default_keys(self) -> &'static [&'static str] {
        match self {
            KeyAction::Command(id) => COMMAND_KEYS
                .iter()
                .find(|(command, _)| *command == id)
                .map_or(&[], |(_, keys)| keys),
            _ => self.row().map_or(&[], |row| row.keys),
        }
    }

    fn row(self) -> Option<&'static Row> {
        ROWS.iter().find(|row| row.action == self)
    }
}

fn command_name(id: SlashCommandId) -> &'static str {
    commands()
        .iter()
        .find(|command| command.id == id)
        .map_or("", |command| command.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registry_command_has_a_command_action_with_its_description() {
        for command in commands() {
            let action = KeyAction::Command(command.id);
            assert_eq!(action.id(), format!("command.{}", command.name));
            assert_eq!(KeyAction::from_id(&action.id()), Some(action));
            assert_eq!(action.description(), command.description);
            assert_eq!(action.default_keys().len(), 1, "{}", command.name);
        }
    }

    #[test]
    fn ids_round_trip_and_are_unique() {
        let ids: Vec<String> = KeyAction::all().map(KeyAction::id).collect();
        for action in KeyAction::all() {
            assert_eq!(KeyAction::from_id(&action.id()), Some(action));
            assert!(!action.description().is_empty(), "{}", action.id());
            assert!(!action.default_keys().is_empty(), "{}", action.id());
        }
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
        assert_eq!(KeyAction::from_id("command.nope"), None);
        assert_eq!(KeyAction::from_id("composer.nope"), None);
    }
}
