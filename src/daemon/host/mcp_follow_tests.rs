//! A running root follows the saved config: servers disabled and enabled, a repo's `.mcp.json`
//! answered, trust withdrawn and `/reload`. Every change goes through the root's own actions and a
//! real `miso.toml`. Uses the controlled server of `mcp_control_tests`.

use super::mcp_control_tests::{
    CONTROLLED, Control, ONE, ONE_HELD, Rig, offered_each, reconnect, rig, server,
};
use super::mcp_tests::{
    ECHO, Pids, alive, fixture, gone, offered, open, request, submit, tool_results,
};
use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::protocol::{Action, Command, Outcome, Reply, ReplySender};
use crate::agent::types::{LiveChange, McpStatus, Session};
use crate::config::mcp::ServerSource;
use crate::config::{
    Config, DirectoryTrust, FileHash, ModelNames, ProjectServerDecision, ServerAnswer, Setting,
    SettingKey, TrustKey,
};
use crate::daemon::sessions::Attached;
use crate::daemon::test_support::{
    McpSetup, Script, answered, eventually, instant, snapshot, until_session,
};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

/// No server in `miso.toml`, and the tools of `fake` allowed.
const NONE: McpSetup = McpSetup {
    toml: "",
    rules: &["fake/*"],
};

/// What `miso.toml` holds before the first save: the settings the fixture started with.
const SANDBOX_OFF: &str = "[sandbox]\nmode = \"off\"\n";

async fn set(root: &Attached, setting: Setting) {
    let reply = request(root, root.session_id(), Action::SetSetting(setting)).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
}

fn enabled(name: &str, on: bool) -> Setting {
    Setting::McpServerEnabled(ServerName::try_from(name.to_owned()).unwrap(), on)
}

/// Whether the config the root has published says that the server `name` is off.
fn saved_off(session: &Session, name: &str) -> bool {
    let config = session.live().config().unwrap();
    let mut disabled = config.saved.disabled_servers.iter();
    disabled.any(|server| server.as_str() == name)
}

/// The repo's `.mcp.json` with the server `name`, whose answers say `says`. Its control files are
/// in the fixture's directory.
fn repo_file(dir: &Path, name: &str, says: &str) -> String {
    let dir = dir.display();
    format!(
        r#"{{"mcpServers":{{"{name}":{{"command":"/bin/sh","args":["{dir}/controlled.sh"],
        "env":{{"CTL":"{dir}","FAKE_NAME":"{says}","FAKE_HOLD":"{dir}/answer","PATH":"/usr/bin:/bin"}}}}}}}}"#
    )
}

/// A root whose folder has a `.mcp.json` with the server `fake`, which nobody has answered yet. The file
/// `answer` exists, so calls are answered at once.
struct Repo {
    rig: Rig,
    key: TrustKey,
}

impl Repo {
    async fn new(script: Script, setup: McpSetup) -> Self {
        let (f, pids) = fixture(script, setup).await;
        std::fs::write(f.tmp.path().join("controlled.sh"), CONTROLLED).unwrap();
        std::fs::write(f.tmp.path().join("miso.toml"), SANDBOX_OFF).unwrap();
        let file = repo_file(f.tmp.path(), "fake", "first");
        std::fs::write(f.launch().join(".mcp.json"), file).unwrap();
        let key = TrustKey::new(&f.launch()).unwrap();
        let root = open(&f).await;
        let ctl = Control(pids);
        ctl.set("answer", "");
        Self {
            rig: Rig { f, root, ctl },
            key,
        }
    }

    fn write(&self, text: &str) {
        std::fs::write(self.rig.f.launch().join(".mcp.json"), text).unwrap();
    }

    fn file(&self, says: &str) -> String {
        repo_file(self.rig.f.tmp.path(), "fake", says)
    }

    /// Answers for the version of the file that holds `shown`.
    async fn answer(&self, answer: ServerAnswer, shown: &str) {
        let decision = ProjectServerDecision {
            answer,
            hash: FileHash::of(shown.as_bytes()),
        };
        set(
            &self.rig.root,
            Setting::ProjectServers(self.key.clone(), decision),
        )
        .await;
    }

    async fn approve(&self, shown: &str) {
        self.answer(ServerAnswer::Approved, shown).await;
    }

    async fn trust(&self, trust: DirectoryTrust) {
        set(
            &self.rig.root,
            Setting::ProjectTrust(self.key.clone(), trust),
        )
        .await;
    }
}

/// The answer published for the root's file; the outer `None` is a root with nothing to answer.
fn published(session: &Session) -> Option<Option<ServerAnswer>> {
    session
        .live()
        .project_servers()
        .map(|summary| summary.answer)
}

/// The names of the servers the root lists.
fn listed(session: &Session) -> Vec<&str> {
    session
        .live()
        .mcp()
        .iter()
        .flat_map(|state| &state.servers)
        .map(|server| server.name.as_str())
        .collect()
}

/// Waits until `count` servers are listed and none of them is pending or connecting.
async fn until_listed(root: &Attached, count: usize) -> Session {
    until_session(root, |session| {
        listed(session).len() == count
            && session.live().mcp().is_none_or(|state| {
                state
                    .servers
                    .iter()
                    .all(|server| !server.pending && server.status != McpStatus::Connecting)
            })
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_server_stops_and_loses_its_tools_and_an_enabled_one_starts() {
    let rig = rig(instant("hi"), ONE).await;

    set(&rig.root, enabled("fake", false)).await;
    let off = rig.until_status("fake", McpStatus::Disabled).await;
    assert!(server(&off, "fake").tools.is_empty());
    gone("the disabled server", rig.ctl.started()[0]).await;
    rig.run_turn("hi", 1).await;
    assert!(!offered(&rig.f).await.contains(&ECHO.to_owned()));

    set(&rig.root, enabled("fake", true)).await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.ctl.until_started(2).await;
    rig.run_turn("again", 2).await;
    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_disabled_and_enabled_at_once_never_has_two_processes() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("slow_end", "");

    set(&rig.root, enabled("fake", false)).await;
    rig.until_status("fake", McpStatus::Disabled).await;
    set(&rig.root, enabled("fake", true)).await;
    rig.ctl.until_started(2).await;

    let life = rig.ctl.life();
    assert_eq!(life[1], ("end".to_owned(), life[0].1), "{life:?}");
    rig.until_status("fake", McpStatus::Connected).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_disabled_while_it_connects_leaves_no_process() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");
    rig.reconnect("fake").await;
    let pids = rig.ctl.until_started(2).await;

    set(&rig.root, enabled("fake", false)).await;
    rig.until_status("fake", McpStatus::Disabled).await;

    for pid in pids {
        gone("a server", pid).await;
    }
    assert_eq!(rig.ctl.started().len(), 2);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_during_a_turn_is_pending_until_it_ends_and_cuts_off_no_call() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;

    set(&rig.root, enabled("fake", false)).await;
    let waiting = until_session(&rig.root, |session| saved_off(session, "fake")).await;
    assert!(server(&waiting, "fake").pending);
    assert_eq!(server(&waiting, "fake").status, McpStatus::Connected);
    assert!(alive(rig.ctl.started()[0]));
    rig.ctl.set("answer", "");

    let applied = rig.until_status("fake", McpStatus::Disabled).await;
    assert!(answered(&applied, "done"), "applied before the turn ended");
    assert_eq!(tool_results(&applied)[0].1, "echoed by fake");
    let requests = offered_each(&rig.f).await;
    assert_eq!(requests[0], requests[1], "a turn sees one tool list");
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_and_enable_within_one_turn_change_nothing_but_a_reconnect_asked_there_stays() {
    for with_reconnect in [false, true] {
        let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
        submit(&rig.root, "call it").await;
        rig.ctl.until_written("answer.called").await;
        if with_reconnect {
            rig.reconnect("fake").await;
        }

        set(&rig.root, enabled("fake", false)).await;
        until_session(&rig.root, |session| saved_off(session, "fake")).await;
        set(&rig.root, enabled("fake", true)).await;
        let back = until_session(&rig.root, |session| !saved_off(session, "fake")).await;
        assert_eq!(server(&back, "fake").pending, with_reconnect);
        rig.ctl.set("answer", "");

        until_session(&rig.root, |session| answered(session, "done")).await;
        rig.ctl.until_started(1 + usize::from(with_reconnect)).await;
        rig.until_status("fake", McpStatus::Connected).await;
        rig.run_turn("again", 2).await;
        assert_eq!(rig.ctl.started().len(), 1 + usize::from(with_reconnect));
        rig.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_wins_over_a_reconnect_that_waits_for_the_same_turn() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;

    rig.reconnect("fake").await;
    set(&rig.root, enabled("fake", false)).await;
    until_session(&rig.root, |session| saved_off(session, "fake")).await;
    rig.ctl.set("answer", "");

    rig.until_status("fake", McpStatus::Disabled).await;
    assert_eq!(rig.ctl.started().len(), 1);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_ends_the_call_a_running_subagent_has_in_flight_and_the_process() {
    let rig = rig(Script::McpFromChild(ECHO), ONE_HELD).await;
    submit(&rig.root, "delegate").await;
    rig.ctl.until_written("answer.called").await;
    until_session(&rig.root, |session| answered(session, "root answer")).await;

    set(&rig.root, enabled("fake", false)).await;

    let session = until_session(&rig.root, |session| {
        tool_results(&session.live().children()[0].1)
            .iter()
            .any(|(_, result)| !result.is_empty())
    })
    .await;
    let results = tool_results(&session.live().children()[0].1);
    assert!(results[0].1.contains("mcp_unavailable"), "{results:?}");
    gone("the disabled server", rig.ctl.started()[0]).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_fails_changes_nothing() {
    let rig = rig(instant("hi"), ONE).await;
    // A config that does not parse cannot be edited, so the save fails.
    std::fs::write(rig.f.tmp.path().join("miso.toml"), "not toml [").unwrap();
    let before = server(&snapshot(&rig.root).await, "fake").clone();

    set(&rig.root, enabled("fake", false)).await;
    let failed = until_session(&rig.root, |session| {
        session.live().config().unwrap().save_error.is_some()
    })
    .await;

    assert_eq!(*server(&failed, "fake"), before);
    let session = rig.run_turn("hi", 1).await;
    assert_eq!(*server(&session, "fake"), before);
    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    assert_eq!(rig.ctl.started().len(), 1);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_open_session_follows_a_disable() {
    let rig = rig(instant("hi"), ONE).await;
    let second = open(&rig.f).await;
    until_listed(&second, 1).await;
    let pids = rig.ctl.until_started(2).await;

    set(&rig.root, enabled("fake", false)).await;

    until_session(&second, |session| {
        server(session, "fake").status == McpStatus::Disabled
    })
    .await;
    for pid in pids {
        gone("a server", pid).await;
    }
    drop(second);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disable_saved_while_a_session_first_connects_is_followed_once_it_has() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");
    let starting = open(&rig.f).await;
    let pids = rig.ctl.until_started(2).await;

    // Saved by the other Session, since the starting one serves no command yet.
    set(&rig.root, enabled("fake", false)).await;
    rig.until_status("fake", McpStatus::Disabled).await;
    let connecting = snapshot(&starting).await;
    assert_eq!(server(&connecting, "fake").status, McpStatus::Connecting);
    rig.ctl.clear("hold");

    until_session(&starting, |session| {
        server(session, "fake").status == McpStatus::Disabled
    })
    .await;
    for pid in pids {
        gone("a server", pid).await;
    }
    drop(starting);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_starts_the_repos_servers_and_a_decline_stops_them() {
    let repo = Repo::new(instant("hi"), NONE).await;
    let file = repo.file("first");
    assert_eq!(published(&snapshot(&repo.rig.root).await), Some(None));

    repo.approve(&file).await;
    let started = until_listed(&repo.rig.root, 1).await;
    assert_eq!(server(&started, "fake").status, McpStatus::Connected);
    assert_eq!(server(&started, "fake").source, ServerSource::McpJson);
    assert_eq!(published(&started), Some(Some(ServerAnswer::Approved)));
    repo.rig.run_turn("hi", 1).await;
    assert!(offered(&repo.rig.f).await.contains(&ECHO.to_owned()));

    repo.answer(ServerAnswer::Declined, &file).await;
    let stopped = until_listed(&repo.rig.root, 0).await;
    assert_eq!(published(&stopped), Some(Some(ServerAnswer::Declined)));
    gone("the declined server", repo.rig.ctl.started()[0]).await;
    repo.rig.run_turn("again", 2).await;
    assert!(!offered(&repo.rig.f).await.contains(&ECHO.to_owned()));
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_declined_and_approved_again_waits_for_its_old_process() {
    let repo = Repo::new(instant("hi"), NONE).await;
    let file = repo.file("first");
    repo.approve(&file).await;
    until_listed(&repo.rig.root, 1).await;
    repo.rig.ctl.set("slow_end", "");

    repo.answer(ServerAnswer::Declined, &file).await;
    until_listed(&repo.rig.root, 0).await;
    repo.approve(&file).await;
    repo.rig.ctl.until_started(2).await;

    let life = repo.rig.ctl.life();
    assert_eq!(life[1], ("end".to_owned(), life[0].1), "{life:?}");
    until_listed(&repo.rig.root, 1).await;
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_during_a_turn_shows_at_once_and_starts_the_servers_after_it() {
    let repo = Repo::new(Script::HeldShell, NONE).await;
    let root = &repo.rig.root;
    submit(root, "run it").await;
    let asked = until_session(root, |session| !session.awaiting_approvals().is_empty()).await;

    repo.approve(&repo.file("first")).await;
    let during = until_session(root, |session| {
        published(session) == Some(Some(ServerAnswer::Approved))
    })
    .await;
    assert!(during.has_active_assistant_turn());
    assert!(listed(&during).is_empty());
    assert!(repo.rig.ctl.started().is_empty(), "started during a turn");

    let allow = Action::ToolApproval {
        tool_item_id: asked.awaiting_approvals()[0].id(),
        decision: crate::agent::protocol::Decision::Approve { note: None },
    };
    request(root, root.session_id(), allow).await;
    std::fs::write(repo.rig.f.launch().join("release"), "").unwrap();
    let applied = until_listed(root, 1).await;
    assert!(answered(&applied, "done"), "applied before the turn ended");
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changed_since_it_was_shown_starts_nothing_and_is_published_unanswered() {
    let repo = Repo::new(instant("hi"), NONE).await;
    let (shown, now) = (repo.file("first"), repo.file("second"));
    repo.write(&now);

    repo.approve(&shown).await;
    let session = until_session(&repo.rig.root, |session| {
        let summary = session.live().project_servers().unwrap();
        summary.hash == FileHash::of(now.as_bytes())
    })
    .await;

    assert_eq!(published(&session), Some(None));
    let session = repo.rig.run_turn("hi", 1).await;
    assert!(listed(&session).is_empty());
    assert!(repo.rig.ctl.started().is_empty());
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_definition_changed_under_its_name_is_replaced_after_the_old_one_ended() {
    let repo = Repo::new(Script::McpCall(ECHO), NONE).await;
    repo.approve(&repo.file("first")).await;
    until_listed(&repo.rig.root, 1).await;
    repo.rig.ctl.set("slow_end", "");
    let changed = repo.file("second");
    repo.write(&changed);

    repo.approve(&changed).await;
    let pids = repo.rig.ctl.until_started(2).await;
    let life = repo.rig.ctl.life();
    assert_eq!(life[1], ("end".to_owned(), pids[0]), "{life:?}");
    until_listed(&repo.rig.root, 1).await;

    let session = repo.rig.run_turn("call it", 1).await;
    assert_eq!(tool_results(&session)[0].1, "echoed by second");
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_was_removed_is_published_as_gone_and_its_servers_stop() {
    let repo = Repo::new(instant("hi"), NONE).await;
    let file = repo.file("first");
    repo.approve(&file).await;
    until_listed(&repo.rig.root, 1).await;

    std::fs::remove_file(repo.rig.f.launch().join(".mcp.json")).unwrap();
    repo.answer(ServerAnswer::Declined, &file).await;

    let session = until_listed(&repo.rig.root, 0).await;
    assert_eq!(published(&session), None);
    gone("the server", repo.rig.ctl.started()[0]).await;
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn marking_the_root_untrusted_stops_its_repo_servers_and_trusting_it_starts_them() {
    let repo = Repo::new(instant("hi"), NONE).await;
    repo.approve(&repo.file("first")).await;
    until_listed(&repo.rig.root, 1).await;

    repo.trust(DirectoryTrust::Untrusted).await;
    let session = until_listed(&repo.rig.root, 0).await;
    assert_eq!(published(&session), None);
    gone("the repo's server", repo.rig.ctl.started()[0]).await;

    repo.trust(DirectoryTrust::Trusted).await;
    let session = until_listed(&repo.rig.root, 1).await;
    assert_eq!(published(&session), Some(Some(ServerAnswer::Approved)));
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_miso_toml_server_still_blocks_a_repo_server_of_its_name_once() {
    let repo = Repo::new(instant("hi"), ONE).await;
    let root = &repo.rig.root;
    until_listed(root, 1).await;
    set(root, enabled("fake", false)).await;
    repo.rig.until_status("fake", McpStatus::Disabled).await;

    for _ in 0..2 {
        repo.answer(ServerAnswer::Declined, &repo.file("first"))
            .await;
        until_session(root, |session| {
            published(session) == Some(Some(ServerAnswer::Declined))
                && session.live().mcp().unwrap().problems.is_empty()
        })
        .await;
        repo.approve(&repo.file("first")).await;
        let session = until_session(root, |session| {
            published(session) == Some(Some(ServerAnswer::Approved))
        })
        .await;

        let state = session.live().mcp().unwrap();
        assert_eq!(listed(&session), ["fake"]);
        assert_eq!(server(&session, "fake").source, ServerSource::MisoToml);
        assert_eq!(server(&session, "fake").status, McpStatus::Disabled);
        assert_eq!(state.problems.len(), 1, "{state:?}");
    }
    assert_eq!(repo.rig.ctl.started().len(), 1);
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_mcp_servers_publishes_no_state_for_an_unrelated_save() {
    let repo = Repo::new(instant("hi"), NONE).await;

    set(&repo.rig.root, Setting::Theme("dracula".into())).await;
    let session = until_session(&repo.rig.root, |session| {
        session.live().config().unwrap().saved.theme == "dracula"
    })
    .await;

    assert!(session.live().mcp().is_none());
    assert_eq!(published(&session), Some(None));
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_after_the_server_was_disabled_by_hand_stops_it_and_drops_no_reconnect() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}", FAKE_HOLD = "{dir}/answer", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.other]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}/work", FAKE_NAME = "other", PATH = "/usr/bin:/bin" }
"#,
        rules: &["fake/*"],
    };
    let rig = rig(Script::McpCall(ECHO), setup).await;
    let path = rig.f.tmp.path().join("miso.toml");
    let other = Control(Pids(rig.f.launch()));
    until_listed(&rig.root, 2).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;
    rig.reconnect("other").await;

    let by_hand = format!("{SANDBOX_OFF}[mcp.servers.fake]\ncommand = \"sh\"\nenabled = false\n");
    std::fs::write(&path, by_hand).unwrap();
    let mut reload = rig.f.reloaded(Config::on_openai());
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    reload.loaded.saved = loaded.saved;
    rig.f.registry.apply_reload(reload).await.unwrap();
    // Answered only after the loop has applied the reload.
    request(&rig.root, rig.root.session_id(), reconnect("nobody")).await;
    let waiting = snapshot(&rig.root).await;
    assert!(server(&waiting, "fake").pending && server(&waiting, "other").pending);
    rig.ctl.set("answer", "");

    let session = rig.until_status("fake", McpStatus::Disabled).await;
    assert!(answered(&session, "done"), "applied before the turn ended");
    gone("the disabled server", rig.ctl.started()[0]).await;
    other.until_started(2).await;
    rig.until_status("other", McpStatus::Connected).await;
    rig.run_turn("again", 2).await;
    let tools = offered(&rig.f).await;
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    assert!(tools.contains(&"mcp__other__echo".to_owned()), "{tools:?}");
    eventually("one process each", || rig.ctl.started().len() == 1).await;
    rig.end().await;
    for pid in other.started() {
        gone("the other server", pid).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_was_disabled_stays_off_when_its_entry_is_deleted_by_hand() {
    let rig = rig(instant("hi"), ONE).await;
    set(&rig.root, enabled("fake", false)).await;
    rig.until_status("fake", McpStatus::Disabled).await;
    let by_hand = format!("model = \"openai/gpt-6.2-sol\"\n{SANDBOX_OFF}");
    std::fs::write(rig.f.tmp.path().join("miso.toml"), by_hand).unwrap();

    set(&rig.root, Setting::Theme("dracula".into())).await;
    until_session(&rig.root, |session| {
        session.live().config().unwrap().saved.theme == "dracula"
    })
    .await;
    rig.f
        .registry
        .apply_reload(rig.f.reloaded(Config::on_openai()))
        .await
        .unwrap();
    // Answered only after the loop has applied the reload.
    request(&rig.root, rig.root.session_id(), reconnect("nobody")).await;
    let second = open(&rig.f).await;

    let new = until_session(&second, |session| {
        listed(session).len() == 1 && server(session, "fake").status != McpStatus::Connecting
    })
    .await;
    for session in [new, snapshot(&rig.root).await] {
        assert_eq!(server(&session, "fake").status, McpStatus::Disabled);
        assert!(!server(&session, "fake").pending);
    }
    assert_eq!(rig.ctl.started().len(), 1);

    drop(second);
    eventually("the second root closes", || rig.f.roots().len() == 1).await;
    set(&rig.root, enabled("fake", true)).await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.ctl.until_started(2).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_read_before_a_decline_does_not_start_the_declined_servers() {
    let repo = Repo::new(instant("hi"), NONE).await;
    let (root, file) = (&repo.rig.root, repo.file("first"));
    repo.approve(&file).await;
    let approved = until_listed(root, 1).await;
    let mut older = repo.rig.f.reloaded(Config::on_openai());
    older.loaded.saved = (*approved.live().config().unwrap().saved).clone();
    repo.answer(ServerAnswer::Declined, &file).await;
    until_listed(root, 0).await;

    repo.rig.f.registry.apply_reload(older).await.unwrap();
    // Answered only after the loop has applied the reload.
    request(root, root.session_id(), reconnect("nobody")).await;

    let session = snapshot(root).await;
    assert_eq!(published(&session), Some(Some(ServerAnswer::Declined)));
    assert!(listed(&session).is_empty());
    assert_eq!(repo.rig.ctl.started().len(), 1);
    repo.rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_read_before_a_disable_does_not_start_the_disabled_server() {
    let rig = rig(instant("hi"), ONE).await;
    let mut older = rig.f.reloaded(Config::on_openai());
    older.loaded.saved = (*snapshot(&rig.root).await.live().config().unwrap().saved).clone();
    set(&rig.root, enabled("fake", false)).await;
    rig.until_status("fake", McpStatus::Disabled).await;

    rig.f.registry.apply_reload(older).await.unwrap();
    // Answered only after the loop has applied the reload.
    request(&rig.root, rig.root.session_id(), reconnect("nobody")).await;

    let session = snapshot(&rig.root).await;
    assert_eq!(server(&session, "fake").status, McpStatus::Disabled);
    assert!(!server(&session, "fake").pending);
    assert_eq!(rig.ctl.started().len(), 1);
    rig.end().await;
}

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
