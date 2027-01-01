//! Subagents as child threads: announced before anything else they send, each its own thread
//! with its own updates, set idle when they end, and their approvals asked on them. An editor that
//! shows no child threads sees the Subagent as the tool call it is, and is asked on the parent.

use agent_client_protocol::v1::schema::{
    ClientCapabilities, SessionId, SessionNotification, SessionUpdate,
};
use uuid::Uuid;

use super::approvals::{await_response, gate, shell_approval};
use super::follow::{ended, started, subagent};
use super::harness::{
    Conn, Daemon, Editor, Script, Seen, Stored, chunk_text, take_up, with_subagents,
};
use super::open::{Open, start_reply};
use crate::threads::Threads;
use miso_client::{ChildSnapshot, ListedSubagent, Snapshot, Update};
use miso_core::protocol::{Action, Decision};
use miso_core::types::event::{LiveDelta, SessionDraft};
use miso_core::types::{Approver, ItemId, RunOutcome, Session};

/// A Subagent of the Open's root, and what its feed writes.
struct Child {
    id: Uuid,
    script: Script,
}

impl Child {
    fn of(root: &Session) -> Self {
        let session = subagent(root);
        Self {
            id: session.id(),
            script: Script::new(&session),
        }
    }

    /// The root announces it and its feed starts.
    fn start(&mut self, conn: &mut Conn) {
        let session = self.script.session().clone();
        conn.update(started(&session));
        conn.update_of(self.id, self.script.created());
    }

    /// It says `text` in an Assistant Turn of its own.
    fn say(&mut self, conn: &mut Conn, text: &str) {
        let updates = self.script.commit(None, |draft| {
            start_reply(draft);
            let delta = draft.session().response_text_delta(text).unwrap();
            draft.stream(&delta).unwrap();
        });
        self.feed(conn, updates);
    }

    /// One of its calls waits on the user.
    fn wait(&mut self, conn: &mut Conn, command: &str) -> ItemId {
        let mut call = None;
        let updates = self.script.commit(None, |draft| {
            start_reply(draft);
            call = Some(gate(draft, "child", shell_approval(command, &[], None)));
            await_response(draft);
        });
        self.feed(conn, updates);
        call.unwrap()
    }

    fn feed(&self, conn: &mut Conn, updates: Vec<Update>) {
        for update in updates {
            conn.update_of(self.id, update);
        }
    }

    /// It settles with `outcome`, and then the root ends it.
    fn end(&mut self, conn: &mut Conn, outcome: RunOutcome) {
        let settled = outcome.clone();
        let updates = self.script.commit(None, |draft| {
            draft
                .apply_decider(|s| s.settle_delegation(settled))
                .unwrap();
        });
        self.feed(conn, updates);
        conn.update(ended(self.script.session(), outcome));
    }
}

fn done() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

/// What the editor was sent, as (session, what) with only what these tests are about: the
/// Subagent updates with their state, and the text of chunks.
fn shown(updates: &[SessionNotification]) -> Vec<(String, String)> {
    updates
        .iter()
        .filter_map(|notification| {
            let json = serde_json::to_value(&notification.update).unwrap();
            let what = match &notification.update {
                SessionUpdate::SubagentUpdate(_) => {
                    let state = json["state"]["state"].as_str().unwrap_or("-");
                    let reason = json["state"]["stopReason"].as_str().unwrap_or("-");
                    format!("subagent {} {state} {reason}", json["sessionId"].as_str()?)
                }
                other => format!("text {}", chunk_text(other)?),
            };
            Some((notification.session_id.to_string(), what))
        })
        .collect()
}

/// Reads what the editor is sent up to the root's chunk `marker`, which the Daemon sends.
async fn until(editor: &mut Editor, marker: &str) -> Vec<SessionNotification> {
    let mut updates = Vec::new();
    loop {
        match editor.next().await {
            Seen::Update(update) => {
                let last = chunk_text(&update.update) == Some(marker);
                updates.push(*update);
                if last {
                    return updates;
                }
            }
            Seen::Opened(_) => {}
            other => panic!("expected updates, saw {other:?}"),
        }
    }
}

fn session_of(id: Uuid) -> String {
    id.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_is_announced_before_anything_it_sends() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    let parent = open.id.to_string();

    child.start(&mut open.conn);
    child.say(&mut open.conn, "found it");
    open.tell("marker");

    let shown = shown(&until(&mut open.editor, "marker").await);
    let id = session_of(child.id);
    assert_eq!(
        shown,
        [
            (parent.clone(), format!("subagent {id} running -")),
            (id, "text found it".into()),
            (parent, "text marker".into()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_that_ends_is_set_idle_after_its_last_update() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    let parent = open.id.to_string();
    child.start(&mut open.conn);
    child.say(&mut open.conn, "all quiet");

    child.end(&mut open.conn, done());
    open.tell("marker");

    let shown = shown(&until(&mut open.editor, "marker").await);
    let id = session_of(child.id);
    assert_eq!(
        shown,
        [
            (parent.clone(), format!("subagent {id} running -")),
            (id.clone(), "text all quiet".into()),
            (parent.clone(), format!("subagent {id} idle end_turn")),
            (parent, "text marker".into()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_that_failed_or_was_cancelled_says_so_when_idle() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let parent = open.id.to_string();
    let mut cancelled = Child::of(open.script.session());
    let mut failed = Child::of(open.script.session());
    cancelled.start(&mut open.conn);
    failed.start(&mut open.conn);

    cancelled.end(
        &mut open.conn,
        RunOutcome::Cancelled {
            incomplete_response: String::new(),
        },
    );
    failed.end(
        &mut open.conn,
        RunOutcome::Failed {
            error: "no network".into(),
            incomplete_response: String::new(),
        },
    );
    open.tell("marker");

    let shown = shown(&until(&mut open.editor, "marker").await);
    let (stopped, broke) = (session_of(cancelled.id), session_of(failed.id));
    assert!(shown.contains(&(parent.clone(), format!("subagent {stopped} idle cancelled"))));
    assert!(shown.contains(&(parent, format!("subagent {broke} idle error"))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_subagents_stay_separate() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut one = Child::of(open.script.session());
    let mut two = Child::of(open.script.session());
    let parent = open.id.to_string();

    one.start(&mut open.conn);
    two.start(&mut open.conn);
    two.say(&mut open.conn, "from two");
    one.say(&mut open.conn, "from one");
    open.tell("marker");

    let shown = shown(&until(&mut open.editor, "marker").await);
    let (a, b) = (session_of(one.id), session_of(two.id));
    assert_eq!(
        shown,
        [
            (parent.clone(), format!("subagent {a} running -")),
            (parent.clone(), format!("subagent {b} running -")),
            (b, "text from two".into()),
            (a, "text from one".into()),
            (parent, "text marker".into()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_a_session_loaded_while_it_runs_is_replayed_and_followed() {
    let root = Session::default();
    let mut child = Child::of(&root);
    child.script.commit(None, |draft| {
        take_up(draft, "look around");
    });
    let mut working = Script::new(child.script.session());
    working.commit(None, |draft| {
        start_reply(draft);
        let delta = draft.session().response_text_delta("so far").unwrap();
        draft.stream(&delta).unwrap();
    });
    let listed = ChildSnapshot {
        session_id: child.id,
        seq: 7,
        session: working.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![listed],
    }]);
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());

    editor
        .load(&id, tempfile::tempdir().unwrap().path())
        .await
        .unwrap();
    let mut conn = daemon.seated();
    let (replayed, _) = editor.until_answer().await;
    let (parent, a) = (id.to_string(), session_of(child.id));
    let replayed = shown(&replayed);
    assert_eq!(
        replayed.first(),
        Some(&(parent.clone(), format!("subagent {a} running -"))),
        "announced first: {replayed:?}"
    );
    assert!(replayed.contains(&(a.clone(), "text look around".into())));
    assert!(replayed.contains(&(a.clone(), "text so far".into())));

    // What the child writes next arrives as it does for a thread that was always open.
    let mut more = Script::new(working.session());
    let rest = more.commit(None, |draft| {
        let delta = draft.session().response_text_delta(" and more").unwrap();
        draft.stream(&delta).unwrap();
    });
    for update in rest {
        conn.update_of(child.id, update);
    }
    conn.tell("marker");
    let shown = shown(&until(&mut editor, "marker").await);
    assert_eq!(
        shown,
        [(a, "text  and more".into()), (parent, "text marker".into())]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_a_session_resumed_while_it_runs_is_announced_and_followed_without_history() {
    let root = Session::default();
    let mut child = Child::of(&root);
    child.script.commit(None, |draft| {
        take_up(draft, "look around");
    });
    let listed = ChildSnapshot {
        session_id: child.id,
        seq: 7,
        session: child.script.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![listed],
    }]);
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());

    editor
        .resume(&id, tempfile::tempdir().unwrap().path())
        .await
        .unwrap();
    let mut conn = daemon.seated();
    let mut more = Script::new(child.script.session());
    let next = more.commit(None, |draft| {
        start_reply(draft);
        let delta = draft.session().response_text_delta("news").unwrap();
        draft.stream(&delta).unwrap();
    });
    for update in next {
        conn.update_of(child.id, update);
    }
    conn.tell("marker");

    let shown = shown(&until(&mut editor, "marker").await);
    let (parent, a) = (id.to_string(), session_of(child.id));
    assert_eq!(
        shown,
        [
            (parent.clone(), format!("subagent {a} running -")),
            (a, "text news".into()),
            (parent, "text marker".into()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_loaded_with_finished_subagents_replays_each_and_shows_them_idle() {
    let root = Session::default();
    let mut ended = Vec::new();
    let mut listed = Vec::new();
    for text in ["first result", "second result"] {
        let mut child = Child::of(&root);
        child.script.commit(None, |draft| {
            start_reply(draft);
            let delta = draft.session().response_text_delta(text).unwrap();
            draft.stream(&delta).unwrap();
        });
        child.script.commit(None, |draft| {
            draft
                .apply_decider(|s| s.settle_delegation(done()))
                .unwrap();
        });
        listed.push(ChildSnapshot {
            session_id: child.id,
            seq: 3,
            session: child.script.session().clone(),
            live: Vec::new(),
            provider_pause: None,
            context_breakdown: None,
        });
        ended.push((child.id, text));
    }
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: listed,
    }]);
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());

    editor
        .load(&id, tempfile::tempdir().unwrap().path())
        .await
        .unwrap();
    let (replayed, _) = editor.until_answer().await;

    let replayed = shown(&replayed);
    let parent = id.to_string();
    for (child, text) in ended {
        let a = session_of(child);
        let announced = replayed
            .iter()
            .position(|shown| *shown == (parent.clone(), format!("subagent {a} idle end_turn")))
            .unwrap_or_else(|| panic!("{a} is shown idle: {replayed:?}"));
        let said = replayed
            .iter()
            .position(|shown| *shown == (a.clone(), format!("text {text}")))
            .unwrap_or_else(|| panic!("{a} is replayed: {replayed:?}"));
        assert!(announced < said, "announced first: {replayed:?}");
        let elsewhere = replayed
            .iter()
            .any(|(session, what)| *what == format!("text {text}") && *session != a);
        assert!(!elsewhere, "children stay separate: {replayed:?}");
    }
}

// ---- Approvals

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagents_approval_is_asked_on_the_subagent_and_decided_there() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    child.start(&mut open.conn);
    let call = child.wait(&mut open.conn, "cargo build");

    let (updates, asked) = open.editor.asked().await;

    let id = session_of(child.id);
    assert_eq!(asked.request.session_id.to_string(), id);
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        call.to_string()
    );
    // The Subagent was announced, and the call shown on it, before it was asked about.
    let shown = shown(&updates);
    assert_eq!(
        shown.first(),
        Some(&(open.id.to_string(), format!("subagent {id} running -")))
    );
    assert!(
        updates
            .iter()
            .any(|u| u.session_id.to_string() == id
                && matches!(u.update, SessionUpdate::ToolCall(_)))
    );

    asked.select("allow_once");
    let (to, _, action) = open.conn.next_request_to();
    assert_eq!(to, child.id);
    assert_eq!(
        action,
        Action::ToolApproval {
            tool_item_id: call,
            decision: Decision::Approve { note: None },
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_child_threads_a_subagents_approval_is_asked_on_the_parent() {
    let mut open = Open::with_capabilities(ClientCapabilities::new()).await;
    let mut child = Child::of(open.script.session());
    child.start(&mut open.conn);
    let call = child.wait(&mut open.conn, "cargo build");

    let (updates, asked) = open.editor.asked().await;

    assert_eq!(asked.request.session_id, open.id);
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        call.to_string()
    );
    assert!(
        updates.is_empty(),
        "nothing is shown of the child: {updates:?}"
    );
    asked.select("reject_once");
    let (to, _, action) = open.conn.next_request_to();
    assert_eq!(to, child.id, "the decision still goes to the Subagent");
    assert_eq!(
        action,
        Action::ToolApproval {
            tool_item_id: call,
            decision: Decision::Deny { note: None },
        }
    );
    // Its work is not shown, though what the root does is.
    let mut other = Child::of(open.script.session());
    other.start(&mut open.conn);
    other.say(&mut open.conn, "hidden");
    open.tell("marker");
    let shown = shown(&until(&mut open.editor, "marker").await);
    assert_eq!(shown, [(open.id.to_string(), "text marker".into())]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagents_request_is_withdrawn_when_its_call_is_decided_elsewhere() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    child.start(&mut open.conn);
    let call = child.wait(&mut open.conn, "cargo build");
    let (_, asked) = open.editor.asked().await;

    let decided = child.script.commit(None, |draft: &mut SessionDraft| {
        draft
            .apply_decider(|s| s.approve_provider_tool(call, Approver::Auto))
            .unwrap();
    });
    child.feed(&mut open.conn, decided);

    asked.withdrawn().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagents_request_is_withdrawn_when_the_subagent_ends() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    child.start(&mut open.conn);
    child.wait(&mut open.conn, "cargo build");
    let (_, asked) = open.editor.asked().await;

    child.end(
        &mut open.conn,
        RunOutcome::Interrupted {
            incomplete_response: String::new(),
        },
    );

    asked.withdrawn().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagents_call_the_loop_is_about_to_review_is_not_asked() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    // Auto Approval is the root's: a Subagent's own flag is always off.
    open.commit(|draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    });
    let mut child = Child::of(open.script.session());
    child.start(&mut open.conn);
    child.wait(&mut open.conn, "cargo build");
    open.tell("marker");

    open.editor.nothing_before("marker").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_whose_feed_does_not_fold_attaches_again_and_the_thread_goes_on() {
    let mut open = Open::with_capabilities(with_subagents()).await;
    let mut child = Child::of(open.script.session());
    let parent = open.id.to_string();
    // A feed that joined mid-turn: a chunk with no turn before it.
    open.conn.update(started(child.script.session()));
    open.conn.update_of(
        child.id,
        Update::Delta {
            after_seq: 1,
            delta: LiveDelta::TextChunk {
                item_id: Uuid::new_v4(),
                text: "midway".into(),
            },
        },
    );
    let loaded = ChildSnapshot {
        session_id: child.id,
        seq: child.script.seq(),
        session: child.script.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    };
    open.conn.serve_attach_loaded(
        Snapshot {
            seq: open.script.seq(),
            session: open.script.session().clone(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: vec![ListedSubagent::of(&loaded.session).expect("a Subagent")],
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        },
        vec![loaded],
    );
    child.end(&mut open.conn, done());
    open.tell("marker");

    let shown = shown(&until(&mut open.editor, "marker").await);
    let a = session_of(child.id);
    assert_eq!(
        shown,
        [
            (parent.clone(), format!("subagent {a} running -")),
            (parent.clone(), format!("subagent {a} idle end_turn")),
            (parent, "text marker".into()),
        ]
    );
}
