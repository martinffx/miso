//! The user's `!cmd` addressed to a Subagent, through main's real loop: what main's transcript
//! records, what the Client is answered, and the refusals and retries that go with it. How the
//! Subagent runs it is `child_user_shell`.

use super::*;
use miso_core::protocol::Reply;

fn shell(command: &str) -> Action {
    Action::SubmitShell {
        submission_id: Uuid::new_v4(),
        command: command.into(),
    }
}

fn with_tools(setup: Setup) -> Setup {
    Setup {
        workspace_tools: true,
        ..setup
    }
}

fn lines_of(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

async fn until_ran(path: &std::path::Path, lines: usize) {
    tokio::time::timeout(WAIT, async {
        while lines_of(path) < lines {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the command ran");
}

#[tokio::test]
async fn main_records_the_command_as_the_users_and_never_its_output() {
    let mut rig = Rig::start(with_tools(Setup::default()));
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    let command = "echo out-$((1+1)) | tee -a ran";

    let (id, answer) = rig.request(child, shell(command));

    assert!(is_accepted(&reply(answer).await));
    until_ran(&ran, 1).await;
    let recorded = rig.recorded();
    assert_eq!(recorded_ids(&recorded), [id]);
    assert_eq!(
        recorded[0].content(),
        &MessageContent::UserShellCall(command.into())
    );
    assert_eq!(recorded[0].delivery(), &DelegatedMessageStatus::Delivered);
    rig.follower
        .child_until(child, |s| format!("{s:?}").contains("out-2"))
        .await;
    assert!(
        !format!("{:?}", rig.follower.session()).contains("out-2"),
        "the output stays in the Subagent"
    );
    assert_eq!(rig.main_calls(), 0, "recording it wakes nothing");
    rig.finish().await;
}

#[tokio::test]
async fn over_the_limit_the_command_is_refused_recorded_not_delivered_and_never_run() {
    let mut rig = Rig::start(with_tools(Setup {
        child_answers: true,
        limit: 1,
        ..Setup::default()
    }));
    let idle = rig.spawn("general").await;
    rig.follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    let mut rig = rig
        .reopen(with_tools(Setup {
            limit: 1,
            ..Setup::default()
        }))
        .await;
    // A second Subagent, running, holds the only slot.
    rig.spawn("general").await;
    let ran = rig.dir.path().join("ran");

    let (id, answer) = rig.request(idle, shell("touch ran"));

    let limit = Rejection::SubagentLimit(1);
    assert_eq!(rejected(&reply(answer).await), Some(limit.clone()));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: limit.to_string()
        }
    );
    tokio::time::sleep(SETTLE).await;
    assert!(!ran.exists());
    let stopped = rig.finish().await;
    assert_eq!(
        stopped.child_lines(idle, id),
        0,
        "the Subagent took nothing"
    );
}

#[tokio::test]
async fn a_retry_in_flight_and_after_it_settled_runs_the_command_once_and_gets_the_same_reply() {
    let mut rig = Rig::start(with_tools(Setup {
        paused: true,
        ..Setup::default()
    }));
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    let id = Uuid::new_v4();

    // Main's log is held, so the first is still being written when its retry arrives.
    let original = rig.request_as(id, child, shell("echo x | tee -a ran"));
    tokio::time::sleep(SETTLE).await;
    let retry = rig.request_as(id, child, shell("echo x | tee -a ran"));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        lines_of(&ran),
        0,
        "nothing runs before the record is on disk"
    );
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Sending
    );
    rig.resume_writer();

    let (original, retry) = (reply(original).await, reply(retry).await);
    assert!(is_accepted(&original), "{original:?}");
    assert_eq!(retry, original);
    let later = reply(rig.request_as(id, child, shell("echo x | tee -a ran"))).await;
    assert_eq!(later, original);
    until_ran(&ran, 1).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(lines_of(&ran), 1);
    assert_eq!(rig.recorded().len(), 1);
    let stopped = rig.finish().await;
    let replies = stopped
        .store
        .child_request_replies(stopped.root, child)
        .unwrap();
    assert!(matches!(replies.get(&id), Some(Reply::Accepted { .. })));
    assert_eq!(
        stopped
            .child(child)
            .turns()
            .iter()
            .filter_map(|turn| turn.as_user())
            .count(),
        1,
        "one command, one turn"
    );
}

#[tokio::test]
async fn ctrl_c_while_mains_log_flush_is_held_refuses_the_command_and_starts_nothing() {
    let mut rig = Rig::start(with_tools(Setup {
        paused: true,
        ..Setup::default()
    }));
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");

    let (_, message) = rig.request(child, shell("touch ran"));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Sending
    );
    let stop = rig.ctrl_c();
    tokio::time::sleep(SETTLE).await;
    rig.resume_writer();

    let message = reply(message).await;
    assert_eq!(rejected(&message), Some(main_stopped()));
    assert!(matches!(reply(stop).await, Reply::Accepted { .. }));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: main_stopped().to_string()
        }
    );
    tokio::time::sleep(SETTLE).await;
    assert!(!ran.exists(), "nothing started");

    // A later command works.
    let (_, later) = rig.request(child, shell("echo x | tee -a ran"));
    assert!(is_accepted(&reply(later).await));
    until_ran(&ran, 1).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_blank_command_to_a_subagent_is_refused_and_not_recorded() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (_, answer) = rig.request(
        child,
        Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "  ".into(),
        },
    );
    assert_eq!(rejected(&reply(answer).await), Some(Rejection::Blank));
    assert!(rig.recorded().is_empty());
    rig.finish().await;
}
