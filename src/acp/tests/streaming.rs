//! A thread follows its root: what any Client does to it reaches the editor.

use agent_client_protocol::v1::schema::SessionUpdate;
use chrono::Utc;
use uuid::Uuid;

use super::harness::{Daemon, Editor, chunk_text, submitted};
use crate::acp::threads::Threads;
use crate::agent::types::event::LiveDelta;
use crate::protocol::Update;

#[tokio::test]
async fn a_turn_from_another_client_streams_in() {
    let daemon = Daemon::start();
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    let id = editor
        .new_session(tempfile::tempdir().unwrap().path())
        .await;
    let mut conn = daemon.seated();

    let (_, lines) = submitted(conn.session(), 0, "fix the build");
    let last = lines.last().unwrap().seq;
    conn.update(Update::Committed { lines });
    let updates = editor.updates(2).await;
    assert!(
        matches!(updates[0].update, SessionUpdate::SessionInfoUpdate(_)),
        "{updates:?}"
    );
    assert_eq!(chunk_text(&updates[1].update), Some("fix the build"));

    let item_id = Uuid::new_v4();
    conn.update(Update::Delta {
        after_seq: last,
        delta: LiveDelta::AssistantTurnStarted {
            turn_id: Uuid::new_v4(),
            started_at: Utc::now(),
        },
    });
    for text in ["on ", "it"] {
        conn.update(Update::Delta {
            after_seq: last,
            delta: LiveDelta::TextChunk {
                item_id,
                text: text.into(),
            },
        });
    }
    let updates = editor.updates(2).await;
    assert!(
        updates
            .iter()
            .all(|notification| notification.session_id == id)
    );
    let streamed: Vec<_> = updates
        .iter()
        .map(|notification| chunk_text(&notification.update).unwrap())
        .collect();
    assert_eq!(
        streamed,
        ["on ", "it"],
        "each chunk is sent once, as it comes"
    );
}
