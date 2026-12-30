//! A Subagent that is already in a Provider Pause when the root's Feed joins it.

use super::*;
use miso_core::provider::types::ProviderPause;

async fn next_update(follow: &mut Follow) -> (Uuid, Update) {
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), follow.next())
        .await
        .expect("the follow sends the next message");
    match message {
        Some(ServerMessage::SessionUpdate { session_id, update }) => (session_id, update),
        other => panic!("expected a Session Update, got {other:?}"),
    }
}

#[tokio::test]
async fn a_follower_sees_the_provider_pause_a_subagent_began_before_it_was_joined() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    let mut root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let root_id = root.session().id();
    let children = ChildFeeds::default();
    let mut follow = Follow::new(root_id, children.clone(), store.clone());
    follow.watch(root.attach(None).await.unwrap());
    let child = child_of(root_id);
    let child_id = child.id();
    let mut running = LiveSession::start_child(store, child).unwrap();
    let pause: ProviderPause = serde_json::from_value(serde_json::json!({
        "reason": "RateLimited",
        "retry_at": "2030-01-01T00:00:00Z",
    }))
    .unwrap();

    running.change(|d| d.emit(LiveChange::ProviderPause(Some(pause))));
    children.insert(child_id, running.feed_handle());
    let delegation = running.session().delegation().unwrap().clone();
    root.change(|d| {
        d.emit(LiveChange::ChildStarted {
            session_id: child_id,
            delegation,
        })
    });

    let (id, update) = next_update(&mut follow).await;
    assert!(
        matches!(
            update,
            Update::Live {
                change: LiveChange::ChildStarted { .. },
                ..
            }
        ) && id == root_id,
        "{update:?}"
    );
    let (id, update) = next_update(&mut follow).await;
    let Update::Committed { lines } = update else {
        panic!("expected the child's lines, got {update:?}");
    };
    assert_eq!(id, child_id);
    let last_seq = lines.last().unwrap().seq;
    let (id, update) = next_update(&mut follow).await;
    assert!(
        matches!(
            update,
            Update::Live { after_seq, change: LiveChange::ProviderPause(Some(held)) }
                if after_seq == last_seq && held == pause
        ) && id == child_id,
        "{update:?}"
    );

    running.change(|d| d.emit(LiveChange::ProviderPause(None)));

    let (id, update) = next_update(&mut follow).await;
    assert!(
        matches!(
            update,
            Update::Live {
                change: LiveChange::ProviderPause(None),
                ..
            }
        ) && id == child_id,
        "{update:?}"
    );
}
