use crate::agent::protocol::{AgentEvent, Command};
use crate::ui::realm::file_reference::FileReference;
use crate::ui::realm::footer::GitSnapshot;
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
    ModeLine,
    GlobalEvents,
    AgentInspector,
}

/// Which key asked to interrupt. Only Ctrl-C may open or confirm the Exit Confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptSource {
    CtrlC,
    Esc,
}

#[allow(clippy::large_enum_variant)] // carries an `AgentEvent`, see there
#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    ToggleTodos,
    PageTodos(bool),
    SubmitComposer(String),
    QuestionReply(crate::agent::protocol::QuestionResponse),
    /// Ctrl-O: move the keyboard between the composer and the prompt on screen.
    FocusPrompt,
    /// A key for the prompt that has the keyboard.
    PromptKey(tuirealm::event::KeyEvent),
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
    Agent(AgentEvent),
    Tick,
    /// A background git probe finished. `None` means it failed or timed out, and the
    /// previous Git Snapshot stays on screen.
    GitProbeFinished(Option<GitSnapshot>),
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

impl TurnSummary {
    /// The agent is working: a user turn is in flight or a tool response is awaited.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Streaming | Self::AwaitingToolResponse)
    }

    /// Replacing `self` with `next` ends active work, which is when files may have changed.
    /// A local error on an idle turn, or an error replacing an error, never started any work.
    pub fn ends_work_when_replaced_by(&self, next: &TurnSummary) -> bool {
        self.is_active() && !next.is_active()
    }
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
    use crate::agent::types::Session;

    #[test]
    fn only_streaming_and_awaiting_are_active() {
        assert!(TurnSummary::Streaming.is_active());
        assert!(TurnSummary::AwaitingToolResponse.is_active());
        assert!(!TurnSummary::Idle.is_active());
        assert!(!TurnSummary::Interrupted.is_active());
        assert!(!TurnSummary::Error("boom".into()).is_active());
    }

    #[test]
    fn replacing_active_work_with_anything_else_ends_it() {
        for active in [TurnSummary::Streaming, TurnSummary::AwaitingToolResponse] {
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Idle));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Interrupted));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Error("boom".into())));
        }
    }

    #[test]
    fn nothing_ends_unless_work_was_active_and_stops() {
        let streaming = TurnSummary::Streaming;
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::AwaitingToolResponse));
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::Streaming));
        // A local validation error on an idle turn never started any work.
        let idle = TurnSummary::Idle;
        assert!(!idle.ends_work_when_replaced_by(&TurnSummary::Error("too long".into())));
        let error = TurnSummary::Error("a".into());
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Error("b".into())));
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Idle));
        assert!(!TurnSummary::Interrupted.ends_work_when_replaced_by(&TurnSummary::Idle));
    }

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
