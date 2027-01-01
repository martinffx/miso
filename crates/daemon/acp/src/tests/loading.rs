//! Loading Subagents: the running ones at once, the finished ones one after another, and what waits
//! for them.

use agent_client_protocol::v1::schema::{
    SessionConfigKind, SessionConfigOption, SessionId, SessionNotification, SessionUpdate,
    StopReason,
};
use uuid::Uuid;

use super::follow::{ended, started, subagent};
use super::harness::{
    Daemon, Editor, Script, Seen, Stored, chunk_text, take_up, with_subagents, within,
};
use super::open::{Open, start_reply};
use crate::threads::Threads;
use miso_client::{
    ChildSnapshot, ListedSubagent, RpcError, ServerError, ServerMessage, Snapshot, Update,
};
use miso_core::todo::{TodoItem, TodoStatus};
use miso_core::types::event::SessionDraft;
use miso_core::types::{LiveChange, RunOutcome, Session};

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn say(draft: &mut SessionDraft, text: &str) {
    start_reply(draft);
    let delta = draft.session().response_text_delta(text).unwrap();
    draft.stream(&delta).unwrap();
}

/// A Subagent of `root` that has said `text`, and has finished when `finished`.
fn child(root: &Session, text: &str, finished: bool) -> ChildSnapshot {
    let mut script = Script::new(&subagent(root));
    script.commit(None, |draft| say(draft, text));
    if finished {
        script.commit(None, |draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap();
            draft
                .apply_decider(|s| s.settle_delegation(completed()))
                .unwrap();
        });
    }
    snapshot_of(&script)
}

fn snapshot_of(script: &Script) -> ChildSnapshot {
    ChildSnapshot {
        session_id: script.session().id(),
        seq: script.seq(),
        session: script.session().clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    }
}

/// The text chunks of `updates`, each with the Session it is about.
fn texts(updates: &[SessionNotification]) -> Vec<(String, String)> {
    updates
        .iter()
        .filter_map(|update| {
            let text = chunk_text(&update.update)?.to_owned();
            Some((update.session_id.to_string(), text))
        })
        .collect()
}

/// Reads what the editor is sent until Session `id` says `text`.
async fn until_said(editor: &mut Editor, id: Uuid, text: &str) -> Vec<SessionNotification> {
    let mut updates = Vec::new();
    loop {
        if let Seen::Update(update) = editor.next().await {
            let found = update.session_id.to_string() == id.to_string()
                && chunk_text(&update.update) == Some(text);
            updates.push(*update);
            if found {
                return updates;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_load_replays_every_finished_subagent_asking_for_one_at_a_time() {
    let root = Session::default();
    let first = child(&root, "first", true);
    let running = child(&root, "working", false);
    let unreadable = child(&root, "lost", true);
    let last = child(&root, "last", true);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![
            first.clone(),
            running.clone(),
            unreadable.clone(),
            last.clone(),
        ],
    }])
    .holding_subagents();
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    let mut opening = editor.start_load(&id, cwd.path());
    let mut conn = daemon.seated();

    let (ask_running, asked) = conn.next_subagent();
    assert_eq!(asked, running.session_id, "the running one comes at once");
    let (ask_first, asked) = conn.next_subagent();
    assert_eq!(asked, first.session_id);
    conn.nothing_sent();
    conn.answer_subagent(ask_running, running.clone());
    let mut replayed = until_said(&mut editor, running.session_id, "working").await;
    conn.nothing_sent();

    // The first is sent to the editor before the next one is asked for.
    conn.answer_subagent(ask_first, first.clone());
    replayed.extend(until_said(&mut editor, first.session_id, "first").await);
    let (ask_unreadable, asked) = conn.next_subagent();
    assert_eq!(asked, unreadable.session_id);
    conn.nothing_sent();
    let missing = ServerError::NotFound {
        message: "no log".into(),
    };
    conn.refuse(ask_unreadable, RpcError::Server(missing));
    let (ask_last, asked) = conn.next_subagent();
    assert_eq!(
        asked, last.session_id,
        "a refused one does not stop the next"
    );
    assert!(opening.still_open().await, "the history is not all sent");
    conn.answer_subagent(ask_last, last.clone());

    let (rest, answer) = editor.until_answer().await;
    assert!(matches!(answer, Seen::Opened(_)), "{answer:?}");
    replayed.extend(rest);
    assert_eq!(
        texts(&replayed),
        [
            (running.session_id.to_string(), "working".into()),
            (first.session_id.to_string(), "first".into()),
            (last.session_id.to_string(), "last".into()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_subagent_that_starts_again_sends_only_what_is_new() {
    for replayed in [true, false] {
        let root = Session::default();
        let done = child(&root, "old", true);
        let daemon = Daemon::storing(vec![Stored {
            session: root.clone(),
            children: vec![done.clone()],
        }]);
        let mut editor =
            Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
        let id = SessionId::new(root.id().to_string());
        let cwd = tempfile::tempdir().unwrap();
        if replayed {
            editor.load(&id, cwd.path()).await.unwrap();
        } else {
            editor.resume(&id, cwd.path()).await.unwrap();
        }
        let mut conn = daemon.seated();
        conn.tell("ready");
        let before = until_said_by_user(&mut editor, "ready").await;
        let old = (done.session_id.to_string(), "old".to_owned());
        assert_eq!(texts(&before).contains(&old), replayed, "{before:?}");

        let mut script = Script::new(&done.session);
        script.commit(None, |draft| {
            draft.apply_decider(Session::open_assignment).unwrap();
            say(draft, "new");
        });
        conn.update(started(script.session()));
        conn.update_of(done.session_id, script.created());

        let after = until_said(&mut editor, done.session_id, "new").await;
        assert_eq!(
            texts(&after),
            [(done.session_id.to_string(), "new".into())],
            "replayed: {replayed}"
        );
    }
}

/// Reads what the editor is sent until the root echoes another Client's `text`.
async fn until_said_by_user(editor: &mut Editor, text: &str) -> Vec<SessionNotification> {
    let mut updates = Vec::new();
    loop {
        if let Seen::Update(update) = editor.next().await {
            let found = chunk_text(&update.update) == Some(text);
            updates.push(*update);
            if found {
                return updates;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_does_not_end_while_a_running_subagent_is_loading() {
    let mut open = Open::new().await;
    let (mut prompted, request) = open.prompt("go");
    open.accept(request);
    open.type_in(Some(request), "go");
    open.take_up();
    let running = child(open.script.session(), "working", false);

    open.conn.update(Update::Lagged);
    open.conn.serve_attach(Snapshot {
        seq: open.script.seq(),
        session: open.script.session().clone(),
        live: Vec::new(),
        context_breakdown: None,
        subagents: vec![ListedSubagent::of(&running.session).expect("a Subagent")],
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    });
    let (ask, _) = open.conn.next_subagent();
    open.say("all done");
    open.finish();
    assert!(prompted.still_open().await, "it is running");
    // It ends before the answer arrives, which is still to be shown.
    open.conn.update(ended(&running.session, completed()));
    assert!(prompted.still_open().await, "it is still loading");

    open.conn.answer_subagent(ask, running);

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// The log of finished Subagent `done` as its next Assignment writes it: `again`, then "new".
fn restarted(done: &ChildSnapshot) -> Script {
    let mut script = Script::new(&done.session);
    script.commit(None, |draft| {
        draft.apply_decider(Session::open_assignment).unwrap();
        take_up(draft, "again");
        say(draft, "new");
    });
    script
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_subagent_that_starts_again_before_it_loads_sends_the_new_assignment() {
    let root = Session::default();
    let first = child(&root, "first", true);
    let second = child(&root, "old", true);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![first, second.clone()],
    }])
    .holding_subagents();
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    let _opening = editor.start_resume(&id, cwd.path());
    let mut conn = daemon.seated();
    conn.next_subagent();

    // The second is not asked for yet: the Daemon joins it without being asked.
    let mut script = restarted(&second);
    conn.update(started(script.session()));
    conn.update_of(second.session_id, script.created());

    conn.tell("marker");

    let after = until_said_by_user(&mut editor, "marker").await;
    let id = second.session_id.to_string();
    let of_second: Vec<_> = texts(&after)
        .into_iter()
        .filter(|(of, _)| *of == id)
        .collect();
    assert_eq!(
        of_second,
        [(id.clone(), "again".into()), (id, "new".into())]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_being_joined_again_sends_no_empty_plan() {
    let root = Session::default();
    let mut script = Script::new(&subagent(&root));
    script.commit(None, |draft| {
        let todo = TodoItem {
            content: "look".into(),
            status: TodoStatus::InProgress,
        };
        draft
            .apply_decider(|s| s.replace_todos(vec![todo]))
            .unwrap();
        say(draft, "old");
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
        draft
            .apply_decider(|s| s.settle_delegation(completed()))
            .unwrap();
    });
    let done = snapshot_of(&script);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![done.clone()],
    }]);
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    editor.load(&id, cwd.path()).await.unwrap();
    editor.until_answer().await;
    let mut conn = daemon.seated();

    // Announced, and its lines not here yet.
    conn.update(started(restarted(&done).session()));
    conn.tell("marker");

    let seen = until_said_by_user(&mut editor, "marker").await;
    let plans: Vec<_> = seen
        .iter()
        .filter(|update| {
            update.session_id.to_string() == done.session_id.to_string()
                && matches!(update.update, SessionUpdate::Plan(_))
        })
        .collect();
    assert!(plans.is_empty(), "{plans:?}");
}

/// `miso stop` while a thread is loading: no answer is coming for what it asked, so the editor's
/// load fails with why, and loading it again starts over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_a_thread_loads_fails_the_load_and_it_can_be_loaded_again() {
    let root = Session::default();
    let done = child(&root, "first", true);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![done.clone()],
    }])
    .holding_subagents();
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    let opening = editor.start_load(&id, cwd.path());
    let mut conn = daemon.seated();
    conn.next_subagent();

    conn.send(&ServerMessage::DaemonStopped);

    let error = opening.answer().await.unwrap_err();
    assert!(error.message.contains("the daemon stopped"), "{error:?}");

    let _again = editor.start_load(&id, cwd.path());
    let mut conn = daemon.seated();
    let (ask, asked) = conn.next_subagent();
    assert_eq!(asked, done.session_id);
    conn.answer_subagent(ask, done.clone());
    let (replayed, answer) = editor.until_answer().await;
    assert!(matches!(answer, Seen::Opened(_)), "{answer:?}");
    assert!(
        texts(&replayed).contains(&(done.session_id.to_string(), "first".into())),
        "{replayed:?}"
    );
}

fn mode_of_options(options: &[SessionConfigOption]) -> String {
    let mode = options.iter().find(|option| &*option.id.0 == "mode");
    match &mode.expect("a mode option").kind {
        SessionConfigKind::Select(select) => select.current_value.to_string(),
        _ => panic!("the mode is a choice"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_load_answers_with_the_options_as_they_are_once_the_subagents_are_in() {
    let root = Session::default();
    let done = child(&root, "first", true);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![done.clone()],
    }])
    .holding_subagents();
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    let answered = editor.start_load_options(&id, cwd.path());
    let mut conn = daemon.seated();
    let (ask, _) = conn.next_subagent();

    // Another Client picks a mode while the history is still coming.
    let mut script = Script::new(&root);
    conn.feed(script.commit(None, |draft| {
        draft.emit(LiveChange::Mode("plan".into()));
    }));
    loop {
        if let Seen::Update(update) = editor.next().await
            && let SessionUpdate::ConfigOptionUpdate(update) = update.update
        {
            assert_eq!(mode_of_options(&update.config_options), "plan");
            break;
        }
    }
    conn.answer_subagent(ask, done);

    let options = within("session/load", answered).await.unwrap();
    assert_eq!(mode_of_options(&options), "plan");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lag_while_a_thread_loads_answers_once_and_sends_each_text_once() {
    let root = Session::default();
    let first = child(&root, "first", true);
    let second = child(&root, "second", true);
    let daemon = Daemon::storing(vec![Stored {
        session: root.clone(),
        children: vec![first.clone(), second.clone()],
    }])
    .holding_subagents();
    let mut editor = Editor::connect_with(&Threads::new(daemon.target()), with_subagents()).await;
    let id = SessionId::new(root.id().to_string());
    let cwd = tempfile::tempdir().unwrap();
    let mut opening = editor.start_load(&id, cwd.path());
    let mut conn = daemon.seated();
    let (ask, _) = conn.next_subagent();
    conn.answer_subagent(ask, first.clone());
    let mut replayed = until_said(&mut editor, first.session_id, "first").await;
    conn.next_subagent();

    conn.update(Update::Lagged);
    let listed =
        [&first, &second].map(|child| ListedSubagent::of(&child.session).expect("a Subagent"));
    conn.serve_attach(Snapshot::of(0, root.clone(), listed.into()));
    for child in [&first, &second] {
        let (ask, asked) = conn.next_subagent();
        assert_eq!(asked, child.session_id);
        assert!(opening.still_open().await, "the history is not all sent");
        conn.answer_subagent(ask, child.clone());
    }

    let (rest, answer) = editor.until_answer().await;
    assert!(matches!(answer, Seen::Opened(_)), "{answer:?}");
    replayed.extend(rest);
    conn.tell("marker");
    loop {
        match editor.next().await {
            Seen::Update(update) => {
                let marker = chunk_text(&update.update) == Some("marker");
                replayed.push(*update);
                if marker {
                    break;
                }
            }
            seen => panic!("a second answer: {seen:?}"),
        }
    }
    let of_subagents: Vec<_> = texts(&replayed)
        .into_iter()
        .filter(|(of, _)| *of != root.id().to_string())
        .collect();
    assert_eq!(
        of_subagents,
        [
            (first.session_id.to_string(), "first".into()),
            (second.session_id.to_string(), "second".into()),
        ]
    );
}
