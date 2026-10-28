use crate::agent::protocol::Command;
use crate::ui::realm::file_reference::FileReference;
use crate::ui::realm::slash::PickerKind;
use tokio::sync::mpsc;
use tuirealm::application::Application;

// The pieces the views read, gathered here so they import from one place.
pub(crate) use crate::ui::realm::agents::{
    OutcomeKind, header, header_for, last_non_blank_lines, running_tool_output,
    session_needs_tick_reprojection,
};
pub(crate) use crate::ui::realm::components::todos::TodoView;
#[cfg(test)]
pub(crate) use crate::ui::realm::footer::DiffStat;
pub(crate) use crate::ui::realm::footer::{GitSnapshot, mode_line_armed, status_bar_line};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Composer,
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
    /// A key for the permissions panel while it has the keyboard.
    PermissionsKey(tuirealm::event::KeyEvent),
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
    /// The Agent published a new Session.
    SessionChanged,
    /// The Agent is gone: its published Session will not change again.
    AgentClosed,
    /// A background task queued a `UiMsg` on the background channel.
    BackgroundReady,
    /// A background git probe finished. `None` means it failed or timed out, and the
    /// previous Git Snapshot stays on screen.
    GitProbeFinished(Option<GitSnapshot>),
    /// A draw finished: what it actually showed, for `update` to apply (ADR-0014).
    Drawn(DrawReport),
    #[cfg(test)]
    Quit,
}

/// The facts only a real draw knows. Each field is `None` when the draw did not show that
/// piece, so `DrawReport::default()` reports nothing and changes nothing when applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DrawReport {
    /// Rows the checklist was given, the page size for `PageTodos`.
    pub todo_height: Option<u16>,
    /// The greatest first row of the Agent Inspector's transcript that still fills its body,
    /// the extent its scroll is clamped to.
    pub inspector_max_scroll: Option<usize>,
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

/// Where background work (git probe, file search) posts its `UiMsg`. Every send also pokes a
/// watch channel, which a `WatchPort` turns into `AppEvent::Background` so the UI wakes to drain it.
#[derive(Debug, Clone)]
pub struct BackgroundSender {
    tx: mpsc::UnboundedSender<UiMsg>,
    notify: std::sync::Arc<tokio::sync::watch::Sender<()>>,
}

impl BackgroundSender {
    pub fn new(tx: mpsc::UnboundedSender<UiMsg>) -> Self {
        Self {
            tx,
            notify: std::sync::Arc::new(tokio::sync::watch::channel(()).0),
        }
    }

    /// The receiver whose changes mean a message is waiting.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.notify.subscribe()
    }

    pub fn send(&self, msg: UiMsg) {
        if self.tx.send(msg).is_ok() {
            self.notify.send_replace(());
        }
    }
}

pub type AgentCommandSink = mpsc::UnboundedSender<Command>;
pub type RealmApp = Application<Id, UiMsg, AppEvent>;

/// The wakes the UI receives besides keys and Ticks. Payload-free: the data is read from the
/// `SessionView` or the background channel, so a burst of sends is one wake of the latest value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    SessionChanged,
    AgentClosed,
    Background,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;

    #[test]
    fn a_background_send_queues_the_message_and_wakes_the_subscriber() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let sender = BackgroundSender::new(tx);
        let wake = sender.subscribe();
        assert!(!wake.has_changed().unwrap());

        sender.send(UiMsg::Tick);

        assert!(wake.has_changed().unwrap());
        assert_eq!(rx.try_recv().unwrap(), UiMsg::Tick);
    }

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
            Id::Approval,
            Id::Composer,
            Id::Permissions,
            Id::GlobalEvents,
        ];
        assert_eq!(ids.len(), 4);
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
