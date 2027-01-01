//! The UI attaches to a root that lists Subagents and leaves their Sessions to the Agent Store.

use super::*;
use miso_client::{ListedState, ListedSubagent};
use miso_core::types::RunOutcome;

#[test]
fn connecting_the_ui_asks_for_no_subagents_session() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.greet();
        conn.open();
        let attach = conn.read();
        let mut snapshot = Snapshot::of(0, conn.session.clone(), Vec::new());
        snapshot.subagents = vec![ListedSubagent {
            session_id: Uuid::new_v4(),
            definition: "general".into(),
            label: "done".into(),
            color: None,
            assignment_number: 1,
            state: ListedState::Ended {
                outcome: RunOutcome::Completed {
                    response: "done".into(),
                },
            },
        }];
        conn.answer_attach(attach.id, snapshot);
        // Closes if asked for the Subagent, so an attach that waits for it fails at once.
        conn.hold();
    });

    connect(&daemon, StartupSessionMode::New).unwrap();

    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    // The one `turns` call is the root's, which `answer_attach` answers.
    assert_eq!(methods, ["hello", "open", "attach", "turns"]);
}
