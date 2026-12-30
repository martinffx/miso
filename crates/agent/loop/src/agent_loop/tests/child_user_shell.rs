//! The user's `!cmd` in a Subagent, as the Subagent sees it: delivered through the coordinator the
//! way a message is, it runs in the Subagent's own loop, joins or opens an Assignment, and is
//! answered by the Subagent's model. Commands write files in the workspace, so "ran" and "ran
//! once" are facts about the disk.

use super::delegated_messages::{
    Rig, SETTLE, Setup, WAIT, context, echo_sandbox_tools, shell_context,
};
use super::*;
use crate::subagents::LaunchContext;
use crate::subagents::delivery::Delivery;
use miso_core::config::{DirectoryTrust, SandboxMode};
use miso_core::project::ClientEnv;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::types::{RunOutcome, ToolItem, ToolItemStatus};
use std::path::Path;
use std::sync::atomic::Ordering;
use uuid::Uuid;

/// Waits until `check` holds.
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !check() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

fn lines_of(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

fn results(session: &Session) -> usize {
    session
        .turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::DelegatedResult(_)))
        .count()
}

/// The `shell` Tool Items of the User Turns of `session`.
fn shell_items(session: &Session) -> Vec<&ToolItem> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .flat_map(|user| user.tool_items().iter())
        .map(|tool| &**tool)
        .filter(|tool| tool.name() == "shell")
        .collect()
}

/// Lets main answer the call a Subagent's result woke it for.
async fn main_wakes(rig: &mut Rig) {
    let stream = tokio::time::timeout(WAIT, rig.streams.recv())
        .await
        .expect("main is woken")
        .unwrap();
    stream
        .send(ProviderEvent::TextDelta("noted".into()))
        .unwrap();
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
}

/// How many calls the Subagent's model has been sent.
fn calls(rig: &Rig) -> usize {
    rig.child_calls.load(Ordering::SeqCst)
}

fn last_outline(rig: &Rig) -> Vec<String> {
    rig.child_seen
        .lock()
        .unwrap()
        .last()
        .map(|seen| seen.outline.clone())
        .unwrap_or_default()
}

/// A Subagent that answered its first Assignment and is idle, with its result in main's log.
async fn idle_subagent(setup: Setup, mode: &str) -> (Rig, Uuid) {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        workspace_tools: true,
        ..setup
    });
    let context = shell_context(rig.dir.path(), mode);
    let child = rig.spawn_with("general", context).await;
    rig.follower.session_until(|s| results(s) == 1).await;
    main_wakes(&mut rig).await;
    (rig, child)
}

#[tokio::test]
async fn a_command_to_an_idle_subagent_opens_an_assignment_it_answers_and_the_result_wakes_main() {
    let (mut rig, child) = idle_subagent(Setup::default(), "code").await;
    let ran = rig.dir.path().join("ran");

    let delivery = rig
        .command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    assert!(
        matches!(delivery, Delivery::Started | Delivery::Held),
        "{delivery:?}"
    );
    rig.follower.session_until(|s| results(s) == 2).await;
    main_wakes(&mut rig).await;
    assert_eq!(lines_of(&ran), 1);
    let outline = last_outline(&rig);
    assert!(
        outline.ends_with(&["call: shell".into(), "output: x".into()]),
        "{outline:?}"
    );
    let stopped = rig.finish().await;
    let child_session = stopped.child(child);
    assert_eq!(
        child_session.delegation().unwrap().assignment_number(),
        1,
        "the command opened the second Assignment"
    );
    assert!(matches!(
        child_session.delegation().unwrap().outcome(),
        Some(RunOutcome::Completed { .. })
    ));
}

#[tokio::test]
async fn a_command_to_a_running_subagent_runs_at_once_and_reaches_its_model_at_the_next_call() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    until("the model to be called", || calls(&rig) == 1).await;

    let delivery = rig
        .command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    assert_eq!(delivery, Delivery::Steered);
    until("the command to run", || lines_of(&ran) == 1).await;
    // The model has not been asked again: it reads the output at its next call.
    assert_eq!(calls(&rig), 1);
    rig.open();
    rig.follower.session_until(|s| results(s) == 1).await;
    until("the next call", || calls(&rig) >= 2).await;
    let outline = last_outline(&rig);
    assert!(
        outline.ends_with(&["call: shell".into(), "output: x".into()]),
        "{outline:?}"
    );
    let stopped = rig.finish().await;
    assert_eq!(
        stopped
            .child(child)
            .delegation()
            .unwrap()
            .assignment_number(),
        0,
        "it joined the open Assignment"
    );
}

#[tokio::test]
async fn a_command_to_a_sandboxed_subagent_runs_outside_the_sandbox_with_no_approval() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let tools = echo_sandbox_tools(
        SandboxMode::On,
        DirectoryTrust::Untrusted,
        rig.dir.path(),
        ClientEnv::capture(),
    );
    let child = rig
        .spawn_with("general", LaunchContext { tools, ..context() })
        .await;
    let ran = rig.dir.path().join("ran");
    until("the model to be called", || calls(&rig) == 1).await;

    rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    // A sandboxed run is `echo`, which writes nothing, and a gated one would wait.
    until("the command to run", || lines_of(&ran) == 1).await;
    rig.open();
    rig.follower.session_until(|s| results(s) == 1).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_command_sent_as_the_loop_ends_starts_the_next_assignment_once() {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        hold_finished: true,
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    tokio::time::timeout(WAIT, rig.ended.notified())
        .await
        .expect("the Subagent is ending");
    let ran = rig.dir.path().join("ran");

    let delivery = rig
        .command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    assert_eq!(delivery, Delivery::Held);
    tokio::time::sleep(SETTLE).await;
    assert_eq!(lines_of(&ran), 0, "nothing runs while the loop is ending");
    rig.release();
    until("the command to run", || lines_of(&ran) == 1).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(lines_of(&ran), 1, "it ran once");
    until("the next call", || calls(&rig) == 2).await;
    let stopped = rig.finish().await;
    assert_eq!(
        stopped
            .child(child)
            .delegation()
            .unwrap()
            .assignment_number(),
        1
    );
}

#[tokio::test]
async fn an_assignment_does_not_end_while_a_commands_output_is_unanswered() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    until("the model to be called", || calls(&rig) == 1).await;
    rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;
    until("the command to run", || lines_of(&ran) == 1).await;

    // The model is silent, so nobody has answered the output.
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        results(&rig.follower.session()),
        0,
        "no result before the answer"
    );
    let session = rig.follower.child_until(child, |_| true).await;
    assert!(!session.delegation().unwrap().is_settled());

    rig.open();
    rig.follower.session_until(|s| results(s) == 1).await;
    let stopped = rig.finish().await;
    assert!(matches!(
        stopped.child(child).delegation().unwrap().outcome(),
        Some(RunOutcome::Completed { .. })
    ));
}

#[tokio::test]
async fn a_subagent_restarted_for_a_command_alone_does_not_end_before_it_runs_and_is_answered() {
    let (mut rig, child) = idle_subagent(Setup::default(), "code").await;
    // The restarted Subagent's model says nothing until it is told to.
    rig.close();
    let ran = rig.dir.path().join("ran");

    rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    until("the command to run", || lines_of(&ran) == 1).await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        results(&rig.follower.session()),
        1,
        "the Assignment is open"
    );
    let seen = rig
        .follower
        .child_until(child, |s| !shell_items(s).is_empty())
        .await;
    assert!(!seen.delegation().unwrap().is_settled());
    rig.open();
    rig.follower.session_until(|s| results(s) == 2).await;
    main_wakes(&mut rig).await;
    let stopped = rig.finish().await;
    assert!(
        matches!(
            stopped.child(child).delegation().unwrap().outcome(),
            Some(RunOutcome::Completed { .. })
        ),
        "answered, not cancelled"
    );
}

#[tokio::test]
async fn a_stop_while_a_command_runs_keeps_the_partial_output_settles_cancelled_and_does_not_wake_main()
 {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let started = rig.dir.path().join("started");
    rig.command(
        child,
        Uuid::new_v4(),
        "echo partial; touch started; sleep 30",
    )
    .await;
    until("the command to start", || started.exists()).await;
    let latest = rig
        .follower
        .child_until(child, |s| !shell_items(s).is_empty())
        .await;

    let (_, answer) = rig.request(child, super::harness::cancel_latest(&latest));
    assert!(matches!(
        super::delegated_messages::reply(answer).await,
        miso_core::protocol::Reply::Accepted { .. }
    ));

    let session = rig.follower.session_until(|s| results(s) == 1).await;
    assert_eq!(results(&session), 1, "the result is recorded");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rig.main_calls(), 0, "a stop does not wake main");
    let stopped = rig.finish().await;
    let child_session = stopped.child(child);
    let items = shell_items(&child_session);
    assert_eq!(items.len(), 1);
    assert!(
        format!("{:?}", items[0].result()).contains("partial"),
        "{:?}",
        items[0].result()
    );
    assert!(matches!(
        child_session.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
}

#[tokio::test]
async fn a_command_after_a_stop_before_the_models_first_event_is_answered_and_settles() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    until("the model to be called", || calls(&rig) == 1).await;
    // Stop it through the coordinator, as a drain does; a Client's Cancel names the nil turn id.
    rig.handle().stop(child).await.unwrap();
    rig.follower.session_until(|s| results(s) == 1).await;
    let ran = rig.dir.path().join("ran");

    rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    until("the command to run", || lines_of(&ran) == 1).await;
    rig.open();
    rig.follower.session_until(|s| results(s) == 2).await;
    let stopped = rig.finish().await;
    let child_session = stopped.child(child);
    assert_eq!(child_session.delegation().unwrap().assignment_number(), 1);
    assert!(
        matches!(
            child_session.delegation().unwrap().outcome(),
            Some(RunOutcome::Completed { .. })
        ),
        "answered, not stuck"
    );
}

#[tokio::test]
async fn a_command_runs_in_plan_mode_without_approval_and_the_models_tools_do_not_change() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "plan");
    let offered: Vec<String> = context
        .tools
        .for_child("plan", None)
        .eligible_definitions("plan")
        .map(|definition| definition.name.clone())
        .collect();
    assert!(offered.iter().any(|name| name == "shell"), "{offered:?}");
    assert!(!offered.iter().any(|name| name == "write"), "{offered:?}");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    until("the model to be called", || calls(&rig) == 1).await;

    rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
        .await;

    until("the command to run", || lines_of(&ran) == 1).await;
    // Nobody answered an approval, so the call was never gated.
    let session = rig
        .follower
        .child_until(child, |s| {
            shell_items(s)
                .iter()
                .any(|tool| tool.status() == ToolItemStatus::Completed)
        })
        .await;
    assert_eq!(shell_items(&session).len(), 1);
    rig.open();
    until("the next call", || calls(&rig) >= 2).await;
    {
        let seen = rig.child_seen.lock().unwrap();
        assert_eq!(seen[0].tools, offered);
        assert_eq!(seen[1].tools, offered);
        assert_eq!(seen[0].system, seen[1].system);
    }
    let stopped = rig.finish().await;
    assert!(
        shell_items(&stopped.child(child))
            .iter()
            .all(|tool| tool.status() == ToolItemStatus::Completed)
    );
}

#[tokio::test]
async fn a_retry_with_the_same_request_id_runs_the_command_once() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let ran = rig.dir.path().join("ran");
    until("the model to be called", || calls(&rig) == 1).await;
    let id = Uuid::new_v4();

    rig.command(child, id, "echo x | tee -a ran").await;
    until("the command to run", || lines_of(&ran) == 1).await;
    // The same id again, to the loop that took it.
    assert_eq!(
        rig.command(child, id, "echo x | tee -a ran").await,
        Delivery::Steered
    );

    tokio::time::sleep(SETTLE).await;
    assert_eq!(lines_of(&ran), 1, "the retry ran nothing");
    rig.open();
    rig.follower.session_until(|s| results(s) == 1).await;
    let stopped = rig.finish().await;
    assert_eq!(
        shell_items(&stopped.child(child)).len(),
        1,
        "one call, one turn"
    );
    let replies = stopped
        .store
        .child_request_replies(stopped.root, child)
        .unwrap();
    assert!(
        matches!(
            replies.get(&id),
            Some(miso_core::protocol::Reply::Accepted { .. })
        ),
        "the Subagent's log holds an Accepted reply for the id: {replies:?}"
    );
}

#[tokio::test]
async fn an_at_file_message_beside_a_running_command_does_not_join_its_turn() {
    let mut rig = Rig::start(Setup {
        workspace_tools: true,
        ..Setup::default()
    });
    std::fs::write(rig.dir.path().join("notes.txt"), "the notes").unwrap();
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    let started = rig.dir.path().join("started");
    rig.command(child, Uuid::new_v4(), "touch started; sleep 30")
        .await;
    until("the command to start", || started.exists()).await;

    let (_, answer) = rig.text(child, "see @notes.txt");
    assert!(super::delegated_messages::is_accepted(
        &super::delegated_messages::reply(answer).await
    ));

    let session = rig
        .follower
        .child_until(child, |s| {
            s.turns()
                .iter()
                .filter_map(|turn| turn.as_user())
                .filter(|user| {
                    user.items()
                        .iter()
                        .any(|item| item.text().contains("@notes.txt"))
                })
                .any(|user| {
                    !user.tool_items().is_empty()
                        && user.status() != miso_core::types::UserTurnStatus::Materializing
                })
        })
        .await;
    let command_turn = session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .find(|user| {
            user.items()
                .iter()
                .any(|item| item.text() == "!touch started; sleep 30")
        })
        .expect("the command's turn");
    assert_eq!(
        command_turn.items().len(),
        1,
        "nothing joined the command's turn"
    );
    drop(rig.finish().await);
}

#[tokio::test]
async fn texts_and_commands_held_together_are_not_kept_in_arrival_order() {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        hold_finished: true,
        workspace_tools: true,
        ..Setup::default()
    });
    let context = shell_context(rig.dir.path(), "code");
    let child = rig.spawn_with("general", context).await;
    tokio::time::timeout(WAIT, rig.ended.notified())
        .await
        .expect("the Subagent is ending");
    let ran = rig.dir.path().join("ran");

    // The command arrives first, then the text: both are held for the next Assignment.
    assert_eq!(
        rig.command(child, Uuid::new_v4(), "echo x | tee -a ran")
            .await,
        Delivery::Held
    );
    let (_, answer) = rig.text(child, "and then?");
    // Both are held before the Subagent's result is confirmed.
    tokio::time::sleep(SETTLE).await;
    rig.release();
    assert!(super::delegated_messages::is_accepted(
        &super::delegated_messages::reply(answer).await
    ));
    until("the command to run", || lines_of(&ran) == 1).await;
    until("the next call", || calls(&rig) >= 2).await;

    // The text opened the Assignment, the command ran at the loop's first look: the text is
    // first in the prompt whichever arrived first.
    let outline = last_outline(&rig);
    let at = |needle: &str| outline.iter().position(|line| line.contains(needle));
    assert!(
        at("and then?").unwrap() < at("call: shell").unwrap(),
        "{outline:?}"
    );
    drop(rig.finish().await);
}

#[tokio::test]
async fn a_crash_while_a_command_runs_records_it_interrupted_and_the_next_message_carries_it_without_rerunning()
 {
    use miso_core::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, apply_certain_decider,
    };
    use miso_session::LiveSession;
    let setup = || Setup {
        child_answers: true,
        workspace_tools: true,
        ..Setup::default()
    };
    let stopped = Rig::start(setup()).stop().await;
    // The Subagent's log as a crash left it: an open Assignment and a command still running.
    let mut crashed = Session::delegated(
        CallSettings::on_openai(),
        DelegationMetadata::new(
            stopped.root,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "inspection".into(),
        ),
    );
    apply_certain_decider(&mut crashed, |s| s.begin_user_shell_call("touch marker"));
    let child = crashed.id();
    LiveSession::start_child(stopped.store.clone(), crashed)
        .unwrap()
        .close()
        .await
        .unwrap();
    let marker = stopped.dir_path().join("marker");

    let rig = stopped.resume(setup());

    // Reopening settled it: interrupted, recorded for the next call, and its Assignment interrupted.
    let on_disk = rig.store.read_child(rig.root, child).unwrap().session;
    assert_eq!(
        shell_items(&on_disk)[0].status(),
        ToolItemStatus::Interrupted
    );
    assert!(matches!(
        on_disk.delegation().unwrap().outcome(),
        Some(RunOutcome::Interrupted { .. })
    ));
    let (_, answer) = rig.text(child, "go on");
    assert!(super::delegated_messages::is_accepted(
        &super::delegated_messages::reply(answer).await
    ));
    until("the Subagent's model to be called", || calls(&rig) >= 1).await;
    let outline = rig.child_seen.lock().unwrap()[0].outline.clone();
    assert!(
        outline.iter().any(|line| line == "call: shell"),
        "the call is sent with the next message: {outline:?}"
    );
    assert!(
        outline
            .iter()
            .any(|line| line.starts_with("output:") && line.contains("interrupted")),
        "{outline:?}"
    );
    assert!(!marker.exists(), "it never ran again");
    drop(rig.finish().await);
    assert!(!marker.exists());
}
