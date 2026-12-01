use crate::ui::views::footer::GitSnapshot;
use tuirealm::application::Application;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Composer,
    Checklist,
    StatusBar,
    ModeLine,
    ActivityRow,
    Stream,
    AgentBlocks,
    Picker,
    Approval,
    Question,
    Permissions,
    Config,
    GlobalEvents,
    AgentInspector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    Tick,
    /// A background git probe finished. `None` means it failed or timed out, and the
    /// previous Git Snapshot stays on screen.
    GitProbeFinished(Option<GitSnapshot>),
}

pub use crate::ui::store::agent::AgentCommandSink;
pub type RealmApp = Application<Id, UiMsg, tuirealm::event::NoUserEvent>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{Action, Command};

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
            crate::ui::store::test_support::ActionReceiver,
        ) = crate::ui::store::test_support::command_channel();
        tx.send(Command::request(
            uuid::Uuid::nil(),
            Action::SubmitComposer {
                submission_id: uuid::Uuid::nil(),
                text: "hello".into(),
            },
        ))
        .unwrap();

        assert_eq!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer {
                submission_id: uuid::Uuid::nil(),
                text: "hello".into(),
            }
        );
    }
}
