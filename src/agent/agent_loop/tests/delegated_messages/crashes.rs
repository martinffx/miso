//! A crash while a message was sending, built from the logs the real path wrote and cut where the
//! crash would have: reopening settles the message from the Subagent's own log, resends nothing,
//! and leaves the Subagent able to be messaged.

use super::*;
use std::path::Path;

const REASON: &str = "Miso stopped before it was delivered";

/// Cuts the log at `path` where a crash would have: back to the lines before the first that carries
/// Request ID `id`, or, with `through`, after the last one that does.
fn cut(path: &Path, id: Uuid, through: bool) {
    let text = std::fs::read_to_string(path).unwrap();
    let carries_id = format!("\"request_id\":\"{id}\"");
    let mut lines: Vec<&str> = text.lines().collect();
    let keep = if through {
        lines
            .iter()
            .rposition(|line| line.contains(&carries_id))
            .unwrap()
            + 1
    } else {
        lines
            .iter()
            .position(|line| line.contains(&carries_id))
            .unwrap()
    };
    lines.truncate(keep);
    std::fs::write(path, lines.join("\n") + "\n").unwrap();
}

/// A root whose Subagent took `text` and whose own settle of it was lost, or, with `taken` false,
/// whose Subagent never took it, reopened as Miso does after a crash.
async fn crashed_sending(text: &str, taken: bool, setup: Setup) -> (Rig, Uuid, Uuid) {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (id, answer) = rig.text(child, text);
    assert!(is_accepted(&reply(answer).await));
    let stopped = rig.stop().await;
    cut(&stopped.store.log_path(stopped.root), id, false);
    let child_log = stopped.store.child_log_path(stopped.root, child);
    cut(&child_log, id, taken);
    (stopped.resume(setup), child, id)
}

/// How often `text` is in what the Subagent's model was last sent, once it has been.
async fn sent_to_the_model(rig: &Rig, text: &str) -> usize {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(last) = rig.child_prompts.lock().unwrap().last() {
                return last.iter().map(|user| user.matches(text).count()).sum();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the Subagent's model is called")
}

#[tokio::test]
async fn a_crash_after_the_subagent_took_it_gives_delivered_and_the_model_sees_it_once() {
    let first = "fix the parser";
    let (mut rig, child, id) = crashed_sending(
        first,
        true,
        Setup {
            child_answers: true,
            ..Setup::default()
        },
    )
    .await;

    assert_eq!(rig.recorded().len(), 1);
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );
    assert_eq!(
        rig.recorded()[0].content(),
        &MessageContent::Text(first.into())
    );
    // The Client's retry gets the original answer and nothing is sent again.
    let retry = reply(rig.text_as(id, child, first)).await;
    assert!(is_accepted(&retry), "{retry:?}");
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 0);
    assert_eq!(rig.recorded().len(), 1);

    // The Subagent was cut off before it read the text. Messaged next, it has it, once.
    let (_, next) = rig.text(child, "then the lexer");
    assert!(is_accepted(&reply(next).await));
    assert_eq!(sent_to_the_model(&rig, first).await, 1);
    assert_eq!(sent_to_the_model(&rig, "then the lexer").await, 1);
    rig.finish().await;
}

#[tokio::test]
async fn a_crash_before_the_subagent_took_it_gives_not_delivered_with_its_text_visible() {
    let lost = "fix the parser";
    let (mut rig, child, id) = crashed_sending(
        lost,
        false,
        Setup {
            child_answers: true,
            ..Setup::default()
        },
    )
    .await;

    let recorded = rig.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: REASON.into()
        }
    );
    assert_eq!(recorded[0].content(), &MessageContent::Text(lost.into()));
    // Its retry is refused with the same reason: it is never delivered after the fact.
    let retry = reply(rig.text_as(id, child, lost)).await;
    assert_eq!(
        rejected(&retry),
        Some(Rejection::DeliveryFailed(REASON.into())),
        "{retry:?}"
    );
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 0);

    // The interrupted Subagent can be messaged, and never saw the lost text.
    let (_, next) = rig.text(child, "then the lexer");
    assert!(is_accepted(&reply(next).await));
    assert_eq!(sent_to_the_model(&rig, "then the lexer").await, 1);
    assert_eq!(sent_to_the_model(&rig, lost).await, 0);
    assert_eq!(rig.recorded().len(), 2);
    rig.finish().await;
}
