//! A running root's MCP servers change: a reconnect between turns, what a turn and a Subagent see
//! of it, and that no process is left behind. Uses the fake server of `mcp_tests`.

use super::mcp_tests::{
    ECHO, Pids, alive, fixture, gone, offered, open, reload, request, settled, status, submit,
    tool_results, write_server,
};
use crate::sessions::Attached;
use crate::test_support::{
    Fixture, McpSetup, Script, answered, eventually, first_subagent, instant, snapshot,
    until_session,
};
use miso_core::mcp_permissions::ServerName;
use miso_core::protocol::{Action, Decision, McpServerChange, Rejection, Reply};
use miso_core::types::{McpServerState, McpStatus, Session};
use std::path::PathBuf;
use std::time::Duration;

/// `server.sh` under the control of files in the directory `CTL`. Each process writes `start PID`
/// to `life.log`, and `end PID` when it leaves by itself. While `hold` exists a start waits before
/// it reads, with `broken` it exits at once, `tools` names its tool list, and with `slow_end` it
/// takes a while to leave.
pub(super) const CONTROLLED: &str = r#"
echo $$ > "$CTL/$$.pid"
echo "start $$" >> "$CTL/life.log"
if [ -e "$CTL/broken" ]; then exit 1; fi
while [ -e "$CTL/hold" ]; do sleep 0.02; done
if [ -e "$CTL/tools" ]; then FAKE_TOOLS=$(cat "$CTL/tools"); fi
. "${0%/*}/server.sh"
if [ -e "$CTL/slow_end" ]; then sleep 0.5; fi
echo "end $$" >> "$CTL/life.log"
"#;

/// One server `fake`, controlled through the fixture's directory, with its tools allowed.
pub(super) const ONE: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }
"#,
    rules: &["fake/*"],
};

/// Like `ONE`, and a tool call waits until the file `answer` exists.
pub(super) const ONE_HELD: McpSetup = McpSetup {
    toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}", FAKE_HOLD = "{dir}/answer", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }
"#,
    rules: &["fake/*"],
};

/// A fixture with its root open, and the files that control the server `fake`.
pub(super) struct Rig {
    pub(super) f: Fixture,
    pub(super) root: Attached,
    pub(super) ctl: Control,
}

/// The directory of one controlled server. Dropping it kills what a failed test left behind.
pub(super) struct Control(pub(super) Pids);

impl Control {
    pub(super) fn path(&self, file: &str) -> PathBuf {
        self.0.0.join(file)
    }

    pub(super) fn set(&self, file: &str, text: &str) {
        std::fs::write(self.path(file), text).unwrap();
    }

    pub(super) fn clear(&self, file: &str) {
        std::fs::remove_file(self.path(file)).unwrap();
    }

    /// The lines of `life.log`: what happened to which pid, in order.
    pub(super) fn life(&self) -> Vec<(String, i32)> {
        std::fs::read_to_string(self.path("life.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let (what, pid) = line.split_once(' ').unwrap();
                (what.to_owned(), pid.parse().unwrap())
            })
            .collect()
    }

    pub(super) fn started(&self) -> Vec<i32> {
        self.life()
            .into_iter()
            .filter_map(|(what, pid)| (what == "start").then_some(pid))
            .collect()
    }

    pub(super) async fn until_started(&self, count: usize) -> Vec<i32> {
        eventually("the server has started", || self.started().len() >= count).await;
        let started = self.started();
        assert_eq!(started.len(), count, "{:?}", self.life());
        started
    }

    pub(super) async fn until_written(&self, file: &str) {
        eventually(file, || self.path(file).exists()).await;
    }
}

pub(super) async fn rig(script: Script, setup: McpSetup) -> Rig {
    let (f, pids) = fixture(script, setup).await;
    std::fs::write(f.tmp.path().join("controlled.sh"), CONTROLLED).unwrap();
    let root = open(&f).await;
    settled(&root).await;
    Rig {
        f,
        root,
        ctl: Control(pids),
    }
}

impl Rig {
    pub(super) async fn reconnect(&self, name: &str) {
        let reply = request(&self.root, self.root.session_id(), reconnect(name)).await;
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    }

    /// Waits until no change is pending and no server connects.
    pub(super) async fn until_steady(&self) -> Session {
        until_session(&self.root, |session| {
            let state = session.live().mcp().unwrap();
            state
                .servers
                .iter()
                .all(|server| !server.pending && server.status != McpStatus::Connecting)
        })
        .await
    }

    pub(super) async fn until_status(&self, name: &str, wanted: McpStatus) -> Session {
        until_session(&self.root, |session| {
            let server = server(session, name);
            !server.pending && server.status == wanted
        })
        .await
    }

    /// Submits `text` and waits until `turns` Assistant Turns have ended.
    pub(super) async fn run_turn(&self, text: &str, turns: usize) -> Session {
        submit(&self.root, text).await;
        until_session(&self.root, |session| ended_turns(session) == turns).await
    }

    pub(super) async fn end(self) {
        drop(self.root);
        self.f.settle().await;
        for pid in self.ctl.started() {
            gone("a server", pid).await;
        }
    }
}

pub(super) fn reconnect(name: &str) -> Action {
    Action::McpServer {
        name: ServerName::try_from(name.to_owned()).unwrap(),
        change: McpServerChange::Reconnect,
    }
}

pub(super) fn server<'a>(session: &'a Session, name: &str) -> &'a McpServerState {
    session
        .live()
        .mcp()
        .unwrap()
        .servers
        .iter()
        .find(|server| server.name.as_str() == name)
        .unwrap()
}

fn ended_turns(session: &Session) -> usize {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .filter(|turn| turn.ended_at().is_some())
        .count()
}

/// The tool names of every request the model got, in order.
pub(super) async fn offered_each(f: &Fixture) -> Vec<Vec<String>> {
    f.model
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_starts_a_new_process_after_the_old_one_ended_and_lists_its_tools_again() {
    let rig = rig(instant("hi"), ONE).await;
    rig.run_turn("hi", 1).await;
    let before = offered(&rig.f).await;
    rig.ctl.set("tools", "b");
    rig.ctl.set("slow_end", "");

    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    let session = rig.until_status("fake", McpStatus::Connected).await;
    rig.run_turn("again", 2).await;

    let life = rig.ctl.life();
    let (old, new) = (life[0].1, life[2].1);
    assert_ne!(old, new);
    assert_eq!(
        life,
        [
            ("start".to_owned(), old),
            ("end".to_owned(), old),
            ("start".to_owned(), new)
        ]
    );
    assert_eq!(server(&session, "fake").tools, ["b"]);
    // Only the server's own tool moved: the built-in and delegation tools are there once.
    let expected: Vec<String> = before
        .iter()
        .map(|name| name.replace(ECHO, "mcp__fake__b"))
        .collect();
    assert_eq!(offered(&rig.f).await, expected);
    assert_eq!(
        expected.iter().filter(|tool| *tool == "subagent").count(),
        1
    );
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_during_a_turn_waits_for_its_end_and_cuts_off_no_call() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;

    rig.reconnect("fake").await;

    let waiting = snapshot(&rig.root).await;
    assert!(server(&waiting, "fake").pending);
    assert_eq!(server(&waiting, "fake").status, McpStatus::Connected);
    assert_eq!(rig.ctl.started().len(), 1);
    rig.ctl.set("answer", "");
    let applied = until_session(&rig.root, |session| !server(session, "fake").pending).await;
    assert!(answered(&applied, "done"), "applied before the turn ended");
    assert_eq!(
        tool_results(&applied),
        [(ECHO.to_owned(), "echoed by fake".to_owned())]
    );
    let requests = offered_each(&rig.f).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1], "a turn sees one tool list");
    rig.until_status("fake", McpStatus::Connected).await;
    rig.ctl.until_started(2).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_waits_while_a_call_of_the_turn_awaits_approval() {
    let rig = rig(Script::McpCall(ECHO), McpSetup { rules: &[], ..ONE }).await;
    submit(&rig.root, "call it").await;
    let session = until_session(&rig.root, |session| {
        !session.awaiting_approvals().is_empty()
    })
    .await;
    let call = session.awaiting_approvals()[0].id();

    rig.reconnect("fake").await;
    assert!(server(&snapshot(&rig.root).await, "fake").pending);
    request(
        &rig.root,
        rig.root.session_id(),
        Action::ToolApproval {
            tool_item_id: call,
            decision: Decision::Approve { note: None },
        },
    )
    .await;

    let applied = until_session(&rig.root, |session| !server(session, "fake").pending).await;
    assert!(answered(&applied, "done"));
    assert_eq!(tool_results(&applied)[0].1, "echoed by fake");
    rig.ctl.until_started(2).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_while_a_provider_call_is_starting_waits_for_that_turn() {
    let slow = Script::Text {
        text: "hello",
        delay: Duration::from_secs(1),
    };
    let rig = rig(slow, ONE).await;
    submit(&rig.root, "hi").await;
    until_session(&rig.root, Session::has_submitting_user_turn).await;

    rig.reconnect("fake").await;

    assert!(server(&snapshot(&rig.root).await, "fake").pending);
    let applied = until_session(&rig.root, |session| !server(session, "fake").pending).await;
    assert!(answered(&applied, "hello"), "applied before the turn ended");
    rig.ctl.until_started(2).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_reconnect_publishes_the_reason_and_another_one_recovers_the_server() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("broken", "");

    rig.reconnect("fake").await;
    let failed = rig
        .until_status(
            "fake",
            McpStatus::Failed("did not complete the MCP handshake".into()),
        )
        .await;
    assert!(server(&failed, "fake").tools.is_empty());
    rig.run_turn("hi", 1).await;
    assert!(!offered(&rig.f).await.contains(&ECHO.to_owned()));

    rig.ctl.clear("broken");
    rig.reconnect("fake").await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.run_turn("again", 2).await;
    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_variable_is_missing_fails_again_with_that_reason() {
    let setup = McpSetup {
        toml: r#"
[mcp.servers.unset]
command = "/bin/sh"
env = { TOKEN = "${MISO_TEST_UNSET}" }
"#,
        rules: &[],
    };
    let rig = rig(instant("hi"), setup).await;
    let before = server(&snapshot(&rig.root).await, "unset").clone();
    let McpStatus::Failed(reason) = &before.status else {
        panic!("{before:?}");
    };
    assert!(reason.contains("MISO_TEST_UNSET"), "{reason}");

    rig.reconnect("unset").await;

    let session = rig.until_steady().await;
    assert_eq!(*server(&session, "unset"), before);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_sent_while_a_server_connects_runs_without_its_tools() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");

    rig.reconnect("fake").await;
    rig.until_status("fake", McpStatus::Connecting).await;
    let session = rig.run_turn("hi", 1).await;

    assert_eq!(server(&session, "fake").status, McpStatus::Connecting);
    let tools = offered(&rig.f).await;
    assert!(!tools.contains(&ECHO.to_owned()));
    assert!(tools.contains(&"subagent".to_owned()));
    rig.ctl.clear("hold");
    rig.until_status("fake", McpStatus::Connected).await;
    rig.run_turn("again", 2).await;
    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connect_that_ends_during_a_turn_is_taken_in_after_it_even_with_a_reload() {
    // The turn is held by a call to `fake` while `other` connects.
    let setup = McpSetup {
        toml: r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}", FAKE_HOLD = "{dir}/answer", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.other]
command = "/bin/sh"
args = ["{dir}/controlled.sh"]
env = { CTL = "{dir}/work", FAKE_LISTED = "{dir}/work/listed", FAKE_NAME = "other", PATH = "/usr/bin:/bin" }
"#,
        rules: &["fake/*"],
    };
    let rig = rig(Script::McpCall(ECHO), setup).await;
    let other = Control(Pids(rig.f.launch()));
    other.set("hold", "");
    rig.reconnect("other").await;
    other.until_started(2).await;
    other.clear("listed");
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;

    other.clear("hold");
    other.until_written("listed").await;
    reload(&rig.f).await;
    // Answered only after the loop has applied the reload.
    rig.reconnect("nobody").await;
    let during = snapshot(&rig.root).await;
    assert_eq!(server(&during, "other").status, McpStatus::Connecting);
    rig.ctl.set("answer", "");

    let session = rig.until_status("other", McpStatus::Connected).await;
    assert!(answered(&session, "done"), "taken in before the turn ended");
    let requests = offered_each(&rig.f).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1], "a turn sees one tool list");
    assert!(!requests[0].contains(&"mcp__other__echo".to_owned()));
    rig.run_turn("again", 2).await;
    assert!(
        offered(&rig.f)
            .await
            .contains(&"mcp__other__echo".to_owned())
    );
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_reconnect_while_connecting_leaves_one_process() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");

    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    rig.reconnect("fake").await;
    let pids = rig.ctl.until_started(3).await;
    rig.ctl.clear("hold");
    rig.until_status("fake", McpStatus::Connected).await;

    gone("the first server", pids[0]).await;
    gone("the server of the first reconnect", pids[1]).await;
    assert!(alive(pids[2]));
    assert_eq!(rig.ctl.started(), pids);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_reconnect_while_the_old_process_ends_still_waits_for_it() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("slow_end", "");

    rig.reconnect("fake").await;
    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;

    let life = rig.ctl.life();
    assert_eq!(life[1], ("end".to_owned(), life[0].1), "{life:?}");
    assert_eq!(rig.ctl.started().len(), 2);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_ends_the_call_a_running_subagent_has_in_flight() {
    let rig = rig(Script::McpFromChild(ECHO), ONE_HELD).await;
    submit(&rig.root, "delegate").await;
    rig.ctl.until_written("answer.called").await;
    let session = until_session(&rig.root, |session| answered(session, "root answer")).await;
    let child = first_subagent(&rig.root, &session).unwrap().id();

    let refused = request(&rig.root, child, reconnect("fake")).await;
    assert_eq!(
        refused,
        Reply::Rejected {
            reason: Rejection::ChildNotWaiting
        }
    );
    rig.reconnect("fake").await;

    let session = until_session(&rig.root, |session| {
        tool_results(&first_subagent(&rig.root, session).unwrap())
            .iter()
            .any(|(_, result)| !result.is_empty())
    })
    .await;
    let results = tool_results(&first_subagent(&rig.root, &session).unwrap());
    assert!(results[0].1.contains("mcp_unavailable"), "{results:?}");
    // Lets the old process see that its input ended.
    rig.ctl.set("answer", "");
    rig.until_status("fake", McpStatus::Connected).await;
    rig.ctl.until_started(2).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_started_after_a_reconnect_gets_the_new_tools() {
    let rig = rig(Script::McpFromChild("mcp__fake__b"), ONE).await;
    rig.ctl.set("tools", "b");

    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;
    submit(&rig.root, "delegate").await;

    let session = until_session(&rig.root, |session| {
        first_subagent(&rig.root, session).is_some_and(|child| {
            tool_results(&child)
                .iter()
                .any(|(_, result)| !result.is_empty())
        })
    })
    .await;
    assert_eq!(
        tool_results(&first_subagent(&rig.root, &session).unwrap()),
        [("mcp__fake__b".to_owned(), "echoed by fake".to_owned())]
    );
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_subagent_that_is_messaged_after_a_reconnect_gets_the_new_tools() {
    let rig = rig(Script::McpFromChild(ECHO), ONE).await;
    submit(&rig.root, "delegate").await;
    let session = until_session(&rig.root, |session| {
        first_subagent(&rig.root, session).is_some_and(|child| answered(&child, "child done"))
            && !session.is_executing()
            && !session.has_active_assistant_turn()
    })
    .await;
    let child = first_subagent(&rig.root, &session).unwrap().id();
    rig.ctl.set("tools", "b");
    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;
    let asked = offered_each(&rig.f).await.len();

    // No turn of the root runs between the reconnect and this.
    let message = Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "go on".into(),
    };
    let reply = request(&rig.root, child, message).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    until_session(&rig.root, |session| {
        ended_turns(&first_subagent(&rig.root, session).unwrap()) == 2
    })
    .await;

    let requests = offered_each(&rig.f).await;
    let tools = requests[asked..]
        .iter()
        .find(|tools| !tools.contains(&"subagent".to_owned()))
        .expect("the Subagent asked the model");
    assert!(tools.contains(&"mcp__fake__b".to_owned()), "{tools:?}");
    assert!(!tools.contains(&ECHO.to_owned()), "{tools:?}");
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_that_closes_while_a_server_reconnects_leaves_no_process() {
    let rig = rig(instant("hi"), ONE).await;
    rig.ctl.set("hold", "");
    rig.reconnect("fake").await;
    let pids = rig.ctl.until_started(2).await;
    assert!(alive(pids[1]));

    // Nobody holds the root any more, and it does not wait for the connect, which never ends.
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_pending_during_a_turn_still_happens_after_a_reload_in_that_turn() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;
    rig.reconnect("fake").await;

    reload(&rig.f).await;
    // Answered only after the loop has applied the reload.
    rig.reconnect("nobody").await;
    assert!(server(&snapshot(&rig.root).await, "fake").pending);
    assert_eq!(rig.ctl.started().len(), 1);
    rig.ctl.set("answer", "");

    let applied = until_session(&rig.root, |session| !server(session, "fake").pending).await;
    assert!(answered(&applied, "done"));
    assert_eq!(tool_results(&applied)[0].1, "echoed by fake");
    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_recovers_a_server_that_died() {
    let rig = rig(instant("hi"), ONE).await;
    let pids = rig.ctl.until_started(1).await;
    // SAFETY: the call takes two integers and touches no memory.
    unsafe { libc::kill(pids[0], libc::SIGKILL) };
    gone("the killed server", pids[0]).await;

    rig.reconnect("fake").await;
    // The dead server still reads as connected, so the second start comes first.
    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.run_turn("hi", 1).await;

    assert!(offered(&rig.f).await.contains(&ECHO.to_owned()));
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_pending_during_a_turn_happens_when_the_turn_is_cancelled() {
    let rig = rig(Script::McpCall(ECHO), ONE_HELD).await;
    submit(&rig.root, "call it").await;
    rig.ctl.until_written("answer.called").await;
    rig.reconnect("fake").await;
    let waiting = snapshot(&rig.root).await;
    assert!(server(&waiting, "fake").pending);
    assert_eq!(rig.ctl.started().len(), 1);

    let turn_id = waiting.turns().last().unwrap().id();
    let cancel = Action::Cancel { turn_id };
    let reply = request(&rig.root, rig.root.session_id(), cancel).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    // Lets the old process see that its input ended.
    rig.ctl.set("answer", "");

    rig.ctl.until_started(2).await;
    rig.until_status("fake", McpStatus::Connected).await;
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_tool_name_is_published_cut() {
    let rig = rig(instant("hi"), ONE).await;
    let long = "t".repeat(70);
    let script = std::fs::read_to_string(rig.ctl.path("server.sh")).unwrap();
    // A new file, because the running server may still read the old one.
    rig.ctl.clear("server.sh");
    let renamed = script.replace(r#""name":"echo""#, &format!(r#""name":"{long}""#));
    rig.ctl.set("server.sh", &renamed);

    rig.reconnect("fake").await;
    rig.ctl.until_started(2).await;
    let session = rig.until_status("fake", McpStatus::Connected).await;

    let cut = format!("{}…", "t".repeat(64));
    assert_eq!(server(&session, "fake").tools, [cut]);
    rig.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_or_disabled_server_is_accepted_and_changes_nothing() {
    let f = Fixture::with_mcp_saved(instant("hi"), ONE, |_, saved| {
        saved
            .disabled_servers
            .insert(ServerName::try_from("fake".to_owned()).unwrap());
    })
    .await;
    write_server(&f);
    let root = open(&f).await;
    let before = settled(&root).await;
    assert_eq!(*status(&before, "fake"), McpStatus::Disabled);

    for name in ["fake", "nobody"] {
        let reply = request(&root, root.session_id(), reconnect(name)).await;
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    }

    assert_eq!(**snapshot(&root).await.live().mcp().unwrap(), before);
    assert!(!f.tmp.path().join("life.log").exists(), "the server ran");
    drop(root);
    f.settle().await;
}
