use super::*;
use miso_core::config::ModelId;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata,
};

fn child() -> Session {
    let model: ModelId = "openai/gpt-a".parse().unwrap();
    let settings = CallSettings {
        model,
        ..CallSettings::default()
    };
    Session::delegated(
        settings,
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "label".into(),
        ),
    )
}

#[test]
fn an_unsettled_child_is_work_to_stop_and_keeps_the_root_open() {
    let children = ChildFeeds::default();
    assert!(!children.any_open() && !children.any_executing());

    let child = child();
    children.hold(child.clone());
    assert!(children.any_open() && children.any_executing());

    children.fail(child.id(), AgentError::Other("boom".into()));
    assert!(!children.any_open() && !children.any_executing());
}
