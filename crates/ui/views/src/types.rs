use tuirealm::application::Application;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Composer,
    Checklist,
    StatusBar,
    WhichKey,
    ModeLine,
    ActivityRow,
    McpStatusRows,
    AgentRows,
    Picker,
    Approval,
    Question,
    PlanReview,
    UsageContext,
    Permissions,
    Config,
    Trust,
    ProjectServers,
    Update,
    GlobalEvents,
    Transcript,
    FooterSelection,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiMsg {
    Tick,
}

pub type RealmApp = Application<Id, UiMsg, tuirealm::event::NoUserEvent>;

#[cfg(test)]
mod tests {
    use super::*;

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
}
