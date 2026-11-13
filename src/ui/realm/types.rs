use crate::ui::realm::file_reference::FileReference;
use crate::ui::realm::slash::PickerKind;
use crate::ui::views::footer::GitSnapshot;
use tuirealm::application::Application;

pub(crate) use crate::ui::realm::prompts::{AppliedPrompt, PromptQueue, WaitingSession};

/// A Composer submission sent to the Agent and not yet answered. One value
/// carries what the UI needs to keep the Composer locked and to react to the
/// matching result.
#[derive(Debug, Clone)]
pub(crate) struct AwaitingSubmission {
    pub id: uuid::Uuid,
    pub source: SubmissionSource,
}

/// Where a submission's text came from, which decides what acceptance clears.
#[derive(Debug, Clone)]
pub(crate) enum SubmissionSource {
    /// Composer Enter. The exact text sent is cleared on acceptance, but only
    /// while the Composer still holds it.
    Composer { draft: String },
    /// A built-in chosen in the Command Picker. The Composer holds the draft
    /// the user had before opening the picker, which acceptance leaves alone.
    Picker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Composer,
    Checklist,
    StatusBar,
    ModeLine,
    ActivityRow,
    Stream,
    AgentBlocks,
    Approval,
    Question,
    Permissions,
    GlobalEvents,
    AgentInspector,
}

/// Which key asked to interrupt. Only Ctrl-C may open or confirm the Exit Confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptSource {
    CtrlC,
    Esc,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    ToggleTodos,
    PageTodos(bool),
    SubmitComposer(String),
    QuestionReply(crate::agent::protocol::QuestionResponse),
    /// One decision for a waiting call, from the shared prompt panel; it takes effect at once.
    Decide(
        crate::agent::types::ItemId,
        crate::agent::protocol::Decision,
    ),
    /// Add a rule to the root Session from the permissions panel.
    PermissionsAdd(crate::agent::shell_permissions::PermissionRule),
    /// Remove exactly this rule from the root Session.
    PermissionsRemove(crate::agent::shell_permissions::PermissionRule),
    PermissionsClose,
    ComposerChanged(usize),
    OpenPicker(PickerKind),
    /// Up at the first line of the draft.
    HistoryOlder,
    /// Down at the last line of the draft. `agents_shortcut` is set only for
    /// plain Down, which opens the Agents picker from an empty Composer.
    HistoryNewer {
        agents_shortcut: bool,
    },
    PickerAppend(char),
    PickerBackspace,
    FilePickerAppend {
        ch: char,
        line_count: usize,
    },
    FilePickerPaste {
        text: String,
        line_count: usize,
    },
    FilePickerBackspace {
        line_count: usize,
        trigger_removed: bool,
        query_changed: bool,
    },
    FileReferenceSearchFinished {
        generation: u64,
        files: Vec<FileReference>,
    },
    PickerMoveNext,
    PickerMovePrevious,
    PickerSelect,
    PickerClose,
    CycleMode,
    InspectKey(tuirealm::event::KeyEvent),
    Interrupt(InterruptSource),
    Tick,
    /// A background git probe finished. `None` means it failed or timed out, and the
    /// previous Git Snapshot stays on screen.
    GitProbeFinished(Option<GitSnapshot>),
    #[cfg(test)]
    Quit,
}

pub use crate::ui::store::agent::AgentCommandSink;
pub type RealmApp = Application<Id, UiMsg, tuirealm::event::NoUserEvent>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;

    #[test]
    fn component_ids_cover_initial_realm_components() {
        let ids = [
            Id::Approval,
            Id::Composer,
            Id::Permissions,
            Id::GlobalEvents,
        ];
        assert_eq!(ids.len(), 4);
    }

    #[test]
    fn command_sink_alias_targets_existing_agent_command_protocol() {
        let (tx, mut rx): (
            AgentCommandSink,
            tokio::sync::mpsc::UnboundedReceiver<Command>,
        ) = tokio::sync::mpsc::unbounded_channel();
        tx.send(Command::SubmitComposer {
            submission_id: uuid::Uuid::nil(),
            text: "hello".into(),
        })
        .unwrap();

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SubmitComposer {
                submission_id: uuid::Uuid::nil(),
                text: "hello".into(),
            }
        );
    }
}
