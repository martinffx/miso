//! `turns` about a followed Session: where the reply falls among the follow's updates.

use super::*;
use crate::server::turns::answer;
use futures::FutureExt;
use miso_client::{MAX_LINE_BYTES, ReplyTurn, ServerResult, TurnRange, TurnsParams, TurnsReply};
use miso_core::types::event::LiveDelta;
use std::num::NonZeroUsize;

const LAST: TurnRange = TurnRange::Last {
    n: NonZeroUsize::new(30).unwrap(),
};

/// A root with an open assistant turn, followed as `attach` follows it.
async fn streaming_root(dir: &tempfile::TempDir) -> (LiveSession, Uuid, Follow) {
    let store = store(dir);
    let mut root = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let id = root.session().id();
    let mut follow = follow_of(store, id, ChildFeeds::default());
    follow.watch(root.attach(None).await.unwrap());
    root.stream(LiveDelta::AssistantTurnStarted {
        turn_id: Uuid::new_v4(),
        started_at: Default::default(),
    })
    .unwrap();
    (root, id, follow)
}

fn stream_pieces(root: &mut LiveSession, item_id: Uuid, pieces: &str) {
    for piece in pieces.chars() {
        root.stream(LiveDelta::TextChunk {
            item_id,
            text: piece.into(),
        })
        .unwrap();
    }
}

/// Asks the follow for the last turns, as the Server does with what the loop read just now.
fn ask_last(follow: &mut Follow, root: &LiveSession, id: Uuid) -> Uuid {
    let request = Uuid::new_v4();
    let read = Read::Followed(Followed::new(root.feed_handle().follow().unwrap()));
    let params = TurnsParams {
        session_id: id,
        range: LAST,
    };
    let direct = answer(Some(follow), id, request, params, read, MAX_LINE_BYTES).unwrap();
    assert!(direct.is_none(), "the follow sends it");
    request
}

fn said(session_turns: &[ReplyTurn]) -> String {
    session_turns
        .iter()
        .filter_map(|turn| turn.whole()?.as_assistant())
        .flat_map(|turn| turn.items())
        .filter_map(|item| match &**item {
            miso_core::types::Item::Response(response) => Some(response.text().into_owned()),
            _ => None,
        })
        .collect()
}

/// What a Client does with all the follow has ready: a reply replaces its copy of the turns,
/// and a piece of text extends it. Returns the text after each message that changed it.
fn fold(follow: &mut Follow, text: &mut String) -> Vec<(bool, String)> {
    let mut seen = Vec::new();
    while let Some(message) = follow.next().now_or_never().flatten() {
        let reply = match message {
            ServerMessage::Result {
                result: ServerResult::Turns(reply),
                ..
            } => {
                let TurnsReply { turns, .. } = *reply;
                *text = said(&turns);
                true
            }
            ServerMessage::SessionUpdate {
                update:
                    Update::Delta {
                        delta: LiveDelta::TextChunk { text: piece, .. },
                        ..
                    },
                ..
            } => {
                text.push_str(&piece);
                false
            }
            _ => continue,
        };
        seen.push((reply, text.clone()));
    }
    seen
}

#[tokio::test]
async fn pieces_streamed_around_a_reply_at_one_log_position_arrive_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, id, mut follow) = streaming_root(&dir).await;
    let item = Uuid::new_v4();
    stream_pieces(&mut root, item, "ab");

    ask_last(&mut follow, &root, id);
    stream_pieces(&mut root, item, "cd");

    let mut text = String::new();
    let seen = fold(&mut follow, &mut text);
    let texts: Vec<(bool, &str)> = seen.iter().map(|(r, t)| (*r, t.as_str())).collect();
    assert_eq!(
        texts,
        [
            (false, "a"),
            (false, "ab"),
            (true, "ab"),
            (false, "abc"),
            (false, "abcd"),
        ]
    );
}

#[tokio::test]
async fn overlapping_requests_for_one_session_lose_and_repeat_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, id, mut follow) = streaming_root(&dir).await;
    let item = Uuid::new_v4();

    stream_pieces(&mut root, item, "a");
    let first = Read::Followed(Followed::new(root.feed_handle().follow().unwrap()));
    stream_pieces(&mut root, item, "b");
    let second = Read::Followed(Followed::new(root.feed_handle().follow().unwrap()));
    stream_pieces(&mut root, item, "c");
    // Answered in the order the loop read them, before the follow has sent anything.
    for read in [first, second] {
        let params = TurnsParams {
            session_id: id,
            range: LAST,
        };
        let request = Uuid::new_v4();
        answer(Some(&mut follow), id, request, params, read, MAX_LINE_BYTES).unwrap();
    }

    let mut text = String::new();
    let seen = fold(&mut follow, &mut text);
    let texts: Vec<(bool, &str)> = seen.iter().map(|(r, t)| (*r, t.as_str())).collect();
    assert_eq!(
        texts,
        [
            (false, "a"),
            (true, "a"),
            (false, "ab"),
            (true, "ab"),
            (false, "abc"),
        ]
    );
}

#[tokio::test]
async fn a_reply_still_waiting_when_the_follow_ends_is_sent_before_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let (mut root, id, mut follow) = streaming_root(&dir).await;
    stream_pieces(&mut root, Uuid::new_v4(), "a");
    let request = ask_last(&mut follow, &root, id);
    drop(root);

    let mut seen = Vec::new();
    while let Some(message) = follow.next().await {
        seen.push(message);
    }

    assert!(
        seen.iter().any(|message| matches!(
            message,
            ServerMessage::Result { id, .. } if *id == request
        )),
        "{seen:?}"
    );
}
