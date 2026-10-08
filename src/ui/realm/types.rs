use crate::agent::protocol::{AgentEvent, Command};
use crate::ui::realm::file_reference::FileReference;
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::text::SafeText;
use tokio::sync::mpsc;
use tuirealm::application::Application;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Activity,
    Composer,
    Approval,
    Question,
    Permissions,
    Stream,
    Status,
    GlobalEvents,
    AgentInspector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    ToggleTodos,
    PageTodos(bool),
    SubmitComposer(String),
    QuestionReply(crate::agent::protocol::QuestionResponse),
    ApprovalDecide(usize, bool),
    ApprovalConfirm,
    /// Approve call `index` and remember the rules it proposes ("don't ask again").
    ApprovalRemember(usize),
    /// Add a rule to the root Session from the permissions panel.
    PermissionsAdd(crate::agent::shell_permissions::PermissionRule),
    /// Remove exactly this rule from the root Session.
    PermissionsRemove(crate::agent::shell_permissions::PermissionRule),
    PermissionsClose,
    ComposerChanged(usize),
    OpenPicker(PickerKind),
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
    Interrupt,
    Agent(AgentEvent),
    Tick,
    Redraw,
    #[cfg(test)]
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TurnSummary {
    #[default]
    Idle,
    Streaming,
    AwaitingToolResponse,
    Interrupted,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenderProjection {
    pub live_text: SafeText,
    pub committed_line_count: usize,
}

pub type AgentCommandSink = mpsc::UnboundedSender<Command>;
pub type RealmApp = Application<Id, UiMsg, AgentEvent>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{AgentEvent, Command};
    use crate::agent::types::{Session, UserMessage};

    #[test]
    fn component_ids_cover_initial_realm_components() {
        let ids = [
            Id::Activity,
            Id::Approval,
            Id::Composer,
            Id::Stream,
            Id::Status,
            Id::GlobalEvents,
        ];
        assert_eq!(ids.len(), 6);
    }

    #[test]
    fn ui_messages_reuse_existing_agent_event_protocol() {
        let event = AgentEvent::SessionSnapshot(Session::default());
        let msg = UiMsg::Agent(event.clone());
        assert_eq!(msg, UiMsg::Agent(event));
    }

    #[test]
    fn command_sink_alias_targets_existing_agent_command_protocol() {
        let (tx, mut rx): (AgentCommandSink, mpsc::UnboundedReceiver<Command>) =
            tokio::sync::mpsc::unbounded_channel();
        tx.send(Command::Enqueue {
            submission_id: uuid::Uuid::nil(),
            message: UserMessage::new("hello"),
        })
        .unwrap();

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue {
                submission_id: uuid::Uuid::nil(),
                message: UserMessage::new("hello"),
            }
        );
    }
}
