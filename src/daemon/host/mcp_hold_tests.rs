//! The turn that a prompt starts uses what the user changed in the MCP servers before it: a prompt
//! that waits for a save, for the first connects or for the turn it was sent in. Uses the roots of
//! `mcp_follow_tests`.

use super::mcp_control_tests::{Control, ONE, ONE_HELD, Rig, offered_each, reconnect, rig, server};
use super::mcp_follow_tests::{
    Repo, SANDBOX_OFF, enabled, listed, published, saved_off, set, until_listed,
};
use super::mcp_tests::{ECHO, Pids, gone, offered, open, request, submit};
use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::protocol::{Action, Command, Decision, Outcome, Reply, ReplySender};
use crate::agent::types::{LiveChange, McpStatus, Session};
use crate::config::{Config, ServerAnswer, Setting, SettingKey};
use crate::daemon::sessions::Attached;
use crate::daemon::test_support::{
    McpSetup, Script, answered, eventually, instant, snapshot, until_session,
};
use std::sync::mpsc;
use std::time::Duration;

/// A `miso.toml` server `slow`, controlled through the launch directory, so that a root's first
/// connects can be held while the repo's server `fake` is answered for.
const SLOW: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.slow]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}/work", FAKE_NAME = "slow", PATH = "/usr/bin:/bin" }
"#,
    rules: &["fake/*", "slow/*"],
};

/// Queues `action` on a root that may not serve commands yet, without waiting for the reply.
fn queue(root: &Attached, action: Action) {
    let (reply, _answered) = ReplySender::channel();
    root.send(Command::Request {
        request_id: uuid::Uuid::new_v4(),
        session_id: root.session_id(),
        reply,
        action,
    })
    .unwrap();
}

fn prompt(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    }
}

/// A root with the server `slow`, on a folder whose `.mcp.json` nobody has answered.
async fn slow_repo(script: Script) -> Repo {
    let repo = Repo::new(script, SLOW).await;
    let miso = format!("model = \"openai/gpt-6.2-sol\"\n{SANDBOX_OFF}");
    std::fs::write(repo.rig.f.tmp.path().join("miso.toml"), miso).unwrap();
    until_listed(&repo.rig.root, 1).await;
    repo
}

/// A second root on the folder, whose first connects wait until `hold` of `slow` is cleared.
async fn connecting_root(repo: &Repo) -> (Attached, Control) {
    let slow = Control(Pids(repo.rig.f.launch()));
    slow.set("hold", "");
    let root = open(&repo.rig.f).await;
    slow.until_started(2).await;
    (root, slow)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_queued_before_a_decline_does_not_start_the_declined_servers() {
    for with_prompt in [false, true] {
        // Slow enough for a server that was started wrongly to run during the turn.
        let script = Script::Text {
            text: "hi",
            delay: Duration::from_secs(1),
        };
        let repo = slow_repo(script).await;
        let file = repo.file("first");
        let (second, slow) = connecting_root(&repo).await;
        repo.approve(&file).await;
        until_listed(&repo.rig.root, 2).await;
        repo.rig
            .f
            .registry
            .apply_reload(repo.rig.f.reloaded(Config::on_openai()))
            .await
            .unwrap();
        if with_prompt {
            queue(&second, prompt("hi"));
        }
        repo.answer(ServerAnswer::Declined, &file).await;
        until_listed(&repo.rig.root, 1).await;
        let mut updates = second.feed().attach(None).await.unwrap().updates;

        slow.clear("hold");
        // Answered only after the loop has applied the reload.
        request(&second, second.session_id(), reconnect("nobody")).await;
        let session = until_session(&second, |session| {
            published(session) == Some(Some(ServerAnswer::Declined))
                && (!with_prompt || answered(session, "hi"))
        })
        .await;

        assert_eq!(listed(&session), ["slow"], "with_prompt={with_prompt}");
        // Also not for a moment, in which a server would be started and stopped again.
        while let Ok(update) = updates.try_recv() {
            if let SessionUpdate::Live { change, .. } = &update
                && let LiveChange::ProjectServers(Some(summary)) = change
            {
                assert_eq!(summary.answer, Some(ServerAnswer::Declined));
            }
        }
        let life = repo.rig.ctl.life();
        assert_eq!(repo.rig.ctl.started().len(), 1, "{with_prompt}: {life:?}");
        drop(second);
        repo.rig.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_sent_before_a_prompt_while_connecting_holds_for_that_prompt() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");
    let starting = open(&rig.f).await;
    rig.ctl.until_started(2).await;

    queue(&starting, Action::SetSetting(enabled("fake", false)));
    queue(&starting, prompt("hi"));
    rig.ctl.clear("hold");

    until_session(&starting, |session| answered(session, "hi")).await;
    let tools = offered(&rig.f).await;
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    drop(starting);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decline_by_another_root_while_connecting_holds_for_the_queued_prompt() {
    let repo = slow_repo(instant("hi")).await;
    let file = repo.file("first");
    repo.approve(&file).await;
    until_listed(&repo.rig.root, 2).await;
    let (second, slow) = connecting_root(&repo).await;
    repo.rig.ctl.until_started(2).await;
    repo.answer(ServerAnswer::Declined, &file).await;
    until_listed(&repo.rig.root, 1).await;

    queue(&second, prompt("hi"));
    slow.clear("hold");

    until_session(&second, |session| answered(session, "hi")).await;
    let tools = offered(&repo.rig.f).await;
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    drop(second);
    repo.rig.end().await;
}

/// A save of another root that holds the config file until it is dropped, so the saves of this root
/// wait.
struct BusySave {
    release: Option<mpsc::Sender<()>>,
    saving: Option<std::thread::JoinHandle<()>>,
}

impl BusySave {
    fn start(rig: &Rig) -> Self {
        let owner = rig.f.registry.config_owner_for_test().clone();
        let (release, released) = mpsc::channel();
        let (started, has_started) = mpsc::channel();
        let saving = std::thread::spawn(move || {
            let now = (*owner.follow().current().saved).clone();
            owner.save(SettingKey::Theme, |_, _| {
                started.send(()).unwrap();
                let _ = released.recv();
                Ok(now)
            });
        });
        has_started.recv().unwrap();
        Self {
            release: Some(release),
            saving: Some(saving),
        }
    }
}

impl Drop for BusySave {
    fn drop(&mut self) {
        drop(self.release.take());
        let _ = self.saving.take().unwrap().join();
    }
}

/// Asks for `setting`, whose save has to wait, and then submits a prompt. Returns once the loop has
/// had its chance to start the turn.
async fn prompt_behind_a_save(rig: &Rig, setting: Setting) -> Session {
    set(&rig.root, setting).await;
    submit(&rig.root, "hi").await;
    request(&rig.root, rig.root.session_id(), reconnect("nobody")).await;
    snapshot(&rig.root).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_waits_for_the_save_of_a_disable_sent_before_it() {
    let rig = rig(instant("hi"), ONE).await;
    let busy = BusySave::start(&rig);

    let waiting = prompt_behind_a_save(&rig, enabled("fake", false)).await;
    assert!(waiting.has_ready_user_turn(), "the turn started");
    drop(busy);

    let session = until_session(&rig.root, |session| answered(session, "hi")).await;
    assert_eq!(server(&session, "fake").status, McpStatus::Disabled);
    let tools = offered(&rig.f).await;
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_waits_for_a_save_runs_also_when_the_save_fails() {
    let rig = rig(instant("hi"), ONE).await;
    std::fs::write(rig.f.tmp.path().join("miso.toml"), "not toml [").unwrap();
    let busy = BusySave::start(&rig);

    let waiting = prompt_behind_a_save(&rig, enabled("fake", false)).await;
    assert!(waiting.has_ready_user_turn(), "the turn started");
    drop(busy);

    let session = until_session(&rig.root, |session| answered(session, "hi")).await;
    assert!(session.live().config().unwrap().save_error.is_some());
    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_gives_back_a_prompt_that_waits_for_a_save() {
    let rig = rig(instant("hi"), ONE).await;
    let busy = BusySave::start(&rig);
    let waiting = prompt_behind_a_save(&rig, enabled("fake", false)).await;
    assert!(waiting.has_ready_user_turn(), "the turn started");

    let turn_id = waiting.turns().last().unwrap().id();
    let cancel = Action::Cancel { turn_id };
    let reply = request(&rig.root, rig.root.session_id(), cancel).await;

    let Reply::Accepted { outcome, .. } = &reply else {
        panic!("{reply:?}");
    };
    assert_eq!(
        *outcome,
        Some(Outcome::Restored {
            turn_ids: vec![turn_id]
        })
    );
    drop(busy);
    rig.until_status("fake", McpStatus::Disabled).await;
    let session = rig.run_turn("again", 1).await;
    assert_eq!(session.turns().len(), 2, "only the second prompt ran");
    assert_eq!(offered_each(&rig.f).await.len(), 1);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_turn_goes_on_while_a_save_waits() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;
    let busy = BusySave::start(&rig);

    set(&rig.root, enabled("fake", false)).await;
    rig.ctl.set("answer", "");

    let session = until_session(&rig.root, |session| answered(session, "done")).await;
    assert!(!saved_off(&session, "fake"), "the save has not finished");
    drop(busy);
    rig.until_status("fake", McpStatus::Disabled).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_waits_for_a_save_runs_after_the_last_client_left() {
    let rig = rig(instant("hi"), ONE).await;
    let id = rig.root.session_id();
    let busy = BusySave::start(&rig);
    prompt_behind_a_save(&rig, enabled("fake", false)).await;

    let Rig { f, root, ctl } = rig;
    drop(root);
    // Long enough for a root with nothing to do to close.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.roots(), [id], "the root closed over a waiting prompt");
    drop(busy);
    eventually("the root closes", || f.roots().is_empty()).await;

    let tools = offered(&f).await;
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    gone("the server", ctl.started()[0]).await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_queued_behind_a_denied_call_follows_a_disable_made_during_that_turn() {
    let rig = rig(Script::HeldShell, ONE).await;
    submit(&rig.root, "run it").await;
    let asked = until_session(&rig.root, |session| {
        !session.awaiting_approvals().is_empty()
    })
    .await;
    set(&rig.root, enabled("fake", false)).await;
    let waiting = until_session(&rig.root, |session| saved_off(session, "fake")).await;
    assert!(server(&waiting, "fake").pending);

    submit(&rig.root, "do this instead").await;
    let deny = Action::ToolApproval {
        tool_item_id: asked.awaiting_approvals()[0].id(),
        decision: Decision::Deny { note: None },
    };
    request(&rig.root, rig.root.session_id(), deny).await;

    until_session(&rig.root, |session| answered(session, "done")).await;
    let requests = offered_each(&rig.f).await;
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains(&ECHO.to_owned()));
    assert!(!requests[1].contains(&ECHO.to_owned()), "{:?}", requests[1]);
    gone("the disabled server", rig.ctl.started()[0]).await;
    rig.end().await;
}
