use super::*;
use crate::agent::types::{apply_decider, apply_start_assistant_turn};
use crate::tool::context::ToolProgress;

#[tokio::test]
async fn tool_progress_from_the_scheduler_is_published_to_the_view() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut session = view.observe();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("call", "call", "todo", "{}")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(id, crate::tool::GateRequest::new(serde_json::json!({})))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    runtime.replace_session_for_test(&session);

    let mut work = Work::new(
        Scheduler::new(),
        runtime.session(),
        Arc::new(crate::agent::projection::test_registry()),
        ToolLimits::default(),
        None,
    );
    work.reduce(
        &mut runtime,
        Some(crate::tool::SchedulerEvent::Progress {
            item_id: id,
            progress: ToolProgress {
                text: "50%".into(),
                data: None,
            },
        }),
    )
    .unwrap();

    let observed = view.observe();
    assert_eq!(
        observed
            .live()
            .tool_progress()
            .get(&id)
            .map(|progress| progress.text.as_str()),
        Some("50%")
    );
}
