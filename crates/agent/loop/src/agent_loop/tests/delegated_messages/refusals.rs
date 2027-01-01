//! A message that cannot reach its Subagent: the Client is refused with the reason, main's
//! transcript says not delivered, and the Subagent is left as it was.

use super::*;
use miso_core::types::RunOutcome;

/// What the root lists for Subagent `child`, as `attach` does: the outcome of its Session while
/// the root follows or holds it, else of its latest Delegated Result.
fn listed_outcome(rig: &mut Rig, child: Uuid) -> Option<RunOutcome> {
    let session = rig.follower.session();
    if let Some(held) = rig.follower.child_feeds().session(child) {
        return held.session.delegation()?.outcome().cloned();
    }
    session.turns().iter().rev().find_map(|turn| {
        let Turn::DelegatedResult(result) = &**turn else {
            return None;
        };
        let result = result.attribution();
        (result.child_session_id == child).then(|| result.outcome.clone())
    })
}

/// A root whose only Subagent is idle, reopened with `setup` after `between` ran on the stopped one.
async fn idle_child_with(
    first: Setup,
    between: impl FnOnce(&Stopped),
    setup: Setup,
) -> (Rig, Uuid) {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        ..first.clone()
    });
    let definition = first.agents.first().copied().unwrap_or("general");
    let child = rig.spawn(definition).await;
    rig.follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    let stopped = rig.stop().await;
    between(&stopped);
    (stopped.resume(setup), child)
}

#[tokio::test]
async fn at_the_limit_the_message_is_refused_and_the_listed_outcome_stays() {
    let (mut rig, idle) = idle_child_with(
        Setup {
            limit: 1,
            ..Setup::default()
        },
        |_| {},
        Setup {
            limit: 1,
            ..Setup::default()
        },
    )
    .await;
    let before = listed_outcome(&mut rig, idle);
    assert!(
        matches!(before, Some(RunOutcome::Completed { .. })),
        "{before:?}"
    );
    rig.spawn("general").await;

    let (id, answer) = rig.text(idle, "one more");

    let limit = Rejection::SubagentLimit(1);
    assert_eq!(rejected(&reply(answer).await), Some(limit.clone()));
    let recorded = rig.recorded();
    assert_eq!(
        recorded[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: limit.to_string()
        }
    );
    assert_eq!(listed_outcome(&mut rig, idle), before, "nothing failed it");
    let stopped = rig.finish().await;
    assert_eq!(
        stopped.child_lines(idle, id),
        0,
        "the Subagent took nothing"
    );
}

#[tokio::test]
async fn a_missing_agent_definition_refuses_the_message() {
    let (mut rig, child) = idle_child_with(
        Setup {
            agents: vec!["temp"],
            ..Setup::default()
        },
        |stopped| {
            std::fs::remove_file(stopped.dir_path().join("config/agents/temp.md")).unwrap();
        },
        Setup::default(),
    )
    .await;
    let (id, answer) = rig.text(child, "again");

    let reason = rejected(&reply(answer).await).expect("refused");
    assert_eq!(reason, Rejection::DefinitionMissing("temp".into()));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: reason.to_string()
        }
    );
    let stopped = rig.finish().await;
    assert_eq!(stopped.child_lines(child, id), 0);
}

#[tokio::test]
async fn when_main_cannot_write_its_log_nothing_reaches_the_subagent() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    rig.follower.child_until(child, |_| true).await;
    rig.faults.fail_write_after(0);

    let (_, answer) = rig.text(child, "never sent");

    let Some(Rejection::DeliveryFailed(why)) = rejected(&reply(answer).await) else {
        panic!("refused for the write")
    };
    assert!(why.starts_with("main's log could not be written"), "{why}");
    // The failed log cannot take the settle either, so the transcript is left sending; the
    // message is never recorded as delivered.
    assert_ne!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );
    tokio::time::sleep(SETTLE).await;
    let seen = rig.follower.child_until(child, |_| true).await;
    assert!(!user_texts(&seen).contains(&"never sent".into()));
    rig.finish().await;
}
