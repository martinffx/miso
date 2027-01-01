//! `session/list`, `session/load` and `session/resume`: stored Sessions seen from the editor, against
//! a scripted Daemon.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate,
    StopReason,
};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::approvals::{await_response, gate, shell_approval};
use super::follow::subagent;
use super::harness::{
    Conn, Daemon, Editor, HeldChild, Script, Seen, Stored, submitted, with_subagents,
};
use super::open::start_reply;
use crate::threads::Threads;
use miso_client::{
    ClientCall, OpenStart, RpcError, ServerError, SessionEntry, SessionsParams, Update,
};
use miso_core::protocol::{Action, Outcome, Reply, RequestId};
use miso_core::types::event::SessionDraft;
use miso_core::types::{RunOutcome, Session, UserMessage, UserTurnStatus};

/// What the next `n` updates tell the editor.
async fn told_next(editor: &mut Editor, n: usize) -> Vec<String> {
    editor.updates(n).await.iter().map(told).collect()
}

fn cwd() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn asked_with(session: &Session) -> SessionId {
    SessionId::new(session.id().to_string())
}

/// A Session with a user message and the assistant's finished reply.
fn conversation() -> Session {
    let (session, _) = submitted(&Session::default(), 0, "fix the build");
    let mut draft = SessionDraft::new(session);
    let started = draft.session().start_assistant_turn().unwrap();
    draft.stream(&started).unwrap();
    let text = draft.session().response_text_delta("on it").unwrap();
    draft.stream(&text).unwrap();
    draft
        .apply_decider(Session::finalize_assistant_turn)
        .unwrap();
    draft.into_parts().0
}

/// The same, with the reply half streamed.
fn streaming() -> Session {
    let (session, _) = submitted(&Session::default(), 0, "fix the build");
    let mut draft = SessionDraft::new(session);
    let started = draft.session().start_assistant_turn().unwrap();
    draft.stream(&started).unwrap();
    let text = draft.session().response_text_delta("on ").unwrap();
    draft.stream(&text).unwrap();
    draft.into_parts().0
}

fn stored(session: &Session) -> Daemon {
    Daemon::storing(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }])
}

/// What one update tells the editor, in a word and its text.
fn told(update: &SessionNotification) -> String {
    let text = |chunk: &ContentChunk| match &chunk.content {
        ContentBlock::Text(text) => text.text.clone(),
        other => format!("{other:?}"),
    };
    match &update.update {
        SessionUpdate::UserMessageChunk(chunk) => format!("user: {}", text(chunk)),
        SessionUpdate::AgentMessageChunk(chunk) => format!("agent: {}", text(chunk)),
        SessionUpdate::SessionInfoUpdate(info) => {
            format!("title: {}", info.title.value().cloned().unwrap_or_default())
        }
        other => format!("{other:?}"),
    }
}

fn entry(title: Option<&str>, directory: &str, updated_at: DateTime<Utc>) -> SessionEntry {
    SessionEntry {
        id: Uuid::new_v4(),
        launch_directory: directory.into(),
        title: title.map(str::to_owned),
        updated_at,
    }
}

// ---- session/load

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_replays_the_whole_session_before_it_answers() {
    let session = conversation();
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    let cwd = cwd();

    editor.load(&id, cwd.path()).await.unwrap();

    let (updates, answer) = editor.until_answer().await;
    assert!(matches!(answer, Seen::Opened(answered) if answered == id));
    assert!(updates.iter().all(|update| update.session_id == id));
    let told: Vec<_> = updates.iter().map(told).collect();
    assert_eq!(
        told,
        [
            "title: fix the build",
            "user: fix the build",
            "agent: on it"
        ]
    );
    let seat = stub.seated();
    assert_eq!(
        seat.opened_with.start,
        OpenStart::Resume { id: session.id() }
    );
    assert_eq!(seat.opened_with.cwd, cwd.path().canonicalize().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_follows_what_comes_next_without_repeating_the_replay() {
    let session = conversation();
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    editor.load(&id, cwd().path()).await.unwrap();
    editor.until_answer().await;
    let mut seat = stub.seated();

    let (_, lines) = submitted(&session, 0, "from the tui");
    seat.feed(vec![Update::Committed { lines }]);

    assert_eq!(told_next(&mut editor, 1).await, ["user: from the tui"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_streaming_in_a_tui_follows_the_replay_with_no_gap_and_no_duplicate() {
    let session = streaming();
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    editor.load(&id, cwd().path()).await.unwrap();
    let (replayed, _) = editor.until_answer().await;
    let mut seat = stub.seated();

    let mut script = Script::new(&session);
    seat.feed(script.commit(None, |draft| {
        let delta = draft.session().response_text_delta("the build").unwrap();
        draft.stream(&delta).unwrap();
    }));
    let followed = told_next(&mut editor, 1).await;

    let agent_text: String = replayed
        .iter()
        .map(told)
        .chain(followed)
        .filter_map(|line| line.strip_prefix("agent: ").map(str::to_owned))
        .collect();
    assert_eq!(agent_text, "on the build");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thread_keeps_the_id_the_editor_asked_with() {
    let session = conversation();
    let asked = SessionId::new(session.id().to_string().to_uppercase());
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;

    editor.load(&asked, cwd().path()).await.unwrap();

    let (updates, answer) = editor.until_answer().await;
    assert!(matches!(answer, Seen::Opened(answered) if answered == asked));
    assert!(updates.iter().all(|update| update.session_id == asked));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_session_is_resource_not_found_naming_it() {
    let stub = Daemon::storing(Vec::new());
    let editor = Editor::connect(&Threads::new(stub.target())).await;
    let unknown = Uuid::new_v4();
    let id = SessionId::new(unknown.to_string());

    let load = editor.load(&id, cwd().path()).await.unwrap_err();
    let resume = editor.resume(&id, cwd().path()).await.unwrap_err();

    for error in [load, resume] {
        assert_eq!(error.code, ErrorCode::RESOURCE_NOT_FOUND, "{error:?}");
        assert!(error.message.contains(&unknown.to_string()), "{error:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_id_that_is_not_a_uuid_or_a_relative_cwd_is_invalid_params_and_opens_nothing() {
    let session = conversation();
    let stub = stored(&session);
    let editor = Editor::connect(&Threads::new(stub.target())).await;
    let cwd = cwd();

    let not_a_uuid = SessionId::new("not-a-uuid");
    let relative = std::path::Path::new("relative/dir");
    let errors = [
        editor.load(&not_a_uuid, cwd.path()).await,
        editor.resume(&not_a_uuid, cwd.path()).await,
        editor.load(&asked_with(&session), relative).await,
        editor.resume(&asked_with(&session), relative).await,
    ];

    for error in errors {
        let error = error.unwrap_err();
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS, "{error:?}");
    }
    assert!(stub.asked().is_empty(), "no Daemon call was made");
}

// ---- session/resume

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_sends_only_new_content_and_the_state_after_it_answers() {
    let session = conversation();
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;

    editor.resume(&id, cwd().path()).await.unwrap();

    // No history before the answer. What is state, not history, follows it.
    let (before, answer) = editor.until_answer().await;
    assert!(before.is_empty(), "{before:?}");
    assert!(matches!(answer, Seen::Opened(answered) if answered == id));
    let mut seat = stub.seated();
    assert_eq!(
        seat.opened_with.start,
        OpenStart::Resume { id: session.id() }
    );
    assert_eq!(told_next(&mut editor, 1).await, ["title: fix the build"]);

    let (_, lines) = submitted(&session, 0, "from the tui");
    seat.feed(vec![Update::Committed { lines }]);
    assert_eq!(told_next(&mut editor, 1).await, ["user: from the tui"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_session_asks_with_the_call_title_and_sends_no_call_first() {
    let command = "ls \u{202e}txt.sh\u{200b}\u{7}\ttab\ncargo build";
    let (session, _) = submitted(&Session::default(), 0, "build it");
    let mut draft = SessionDraft::new(session);
    start_reply(&mut draft);
    let call = gate(&mut draft, "a", shell_approval(command, &[], None));
    await_response(&mut draft);
    let session = draft.into_parts().0;
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;

    editor.resume(&id, cwd().path()).await.unwrap();
    let (replayed, asked) = editor.asked().await;

    // Nothing of the call is replayed, so the request names it itself: one escaped line.
    assert!(
        !replayed
            .iter()
            .any(|update| matches!(update.update, SessionUpdate::ToolCall(_))),
        "{replayed:?}"
    );
    assert_eq!(
        asked.request.tool_call.fields.title.as_deref(),
        Some("ls \\u{202e}txt.sh\\u{200b}\\u{7} tab cargo build")
    );
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        call.to_string()
    );
    assert_eq!(asked.request.session_id, id);
    let content = asked.request.tool_call.fields.content.as_deref().unwrap();
    let first = match &content[0] {
        agent_client_protocol::v1::schema::ToolCallContent::Content(content) => {
            match &content.content {
                ContentBlock::Text(text) => text.text.clone(),
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(
        first,
        "```\nls \\u{202e}txt.sh\\u{200b}\\u{7}\ttab\ncargo build\n```"
    );
    let names: Vec<_> = asked
        .request
        .options
        .iter()
        .map(|option| option.name.as_str())
        .collect();
    assert_eq!(names, ["Allow once", "Deny"]);
}

// ---- opening a Session again

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_session_again_ends_the_first_thread_without_cancelling_its_work() {
    let session = conversation();
    let id = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    editor.load(&id, cwd().path()).await.unwrap();
    editor.until_answer().await;
    let mut first = stub.seated();
    let running = editor.prompt(&id, "keep going");
    let (_, action) = first.next_request();
    assert!(matches!(action, Action::SubmitComposer { .. }));

    editor.load(&id, cwd().path()).await.unwrap();

    // The prompt of the thread that was replaced is answered with why, not left open.
    let answer = running.answer().await;
    let error = answer.unwrap_err();
    assert!(error.message.contains("opened again"), "{error:?}");
    // Its connection closes, and the Daemon was never asked to stop what it ran.
    let unread = tokio::task::block_in_place(|| first.until_closed());
    assert!(unread.iter().all(|message| !matches!(
        &message.call,
        ClientCall::Request(request) if matches!(request.action, Action::Cancel { .. })
    )));
    // The new thread replays and works.
    let (mut replayed, mut created) = (0, false);
    while !created {
        match editor.next().await {
            Seen::Update(_) => replayed += 1,
            Seen::Opened(answered) => created = answered == id,
            Seen::Answered(_) | Seen::Asked(_) | Seen::Form(_) => {}
        }
    }
    assert_eq!(replayed, 3);
    let mut second = stub.seated();
    let finished = editor.prompt(&id, "again");
    let (request, _) = second.next_request();
    answer_prompt(&mut second, &session, request, "again", "ok");
    assert_eq!(finished.answer().await.unwrap(), StopReason::EndTurn);
}

// ---- Subagents

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loaded_session_with_a_finished_subagent_answers_a_later_prompt() {
    // An editor with child threads, so that the finished Subagent is loaded.
    prompt_after_loading_a_finished_subagent(with_subagents()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_without_child_threads_prompts_after_loading_a_finished_subagent() {
    prompt_after_loading_a_finished_subagent(ClientCapabilities::new()).await;
}

async fn prompt_after_loading_a_finished_subagent(capabilities: ClientCapabilities) {
    let session = conversation();
    let id = asked_with(&session);
    let child = {
        let running = subagent(&session);
        let mut draft = SessionDraft::new(running);
        draft
            .apply_decider(|s| {
                s.settle_delegation(RunOutcome::Completed {
                    response: "done".into(),
                })
            })
            .unwrap();
        draft.into_parts().0
    };
    let stub = Daemon::storing(vec![Stored {
        session: session.clone(),
        children: vec![HeldChild {
            session_id: child.id(),
            seq: 1,
            session: child,
            live: Vec::new(),
            provider_pause: None,
            context_breakdown: None,
        }],
    }]);
    // An editor without child threads asks for no finished Subagent, so none is served.
    let stub = match capabilities.subagents {
        Some(_) => stub,
        None => stub.holding_subagents(),
    };
    let mut editor = Editor::connect_with(&Threads::new(stub.target()), capabilities).await;
    editor.load(&id, cwd().path()).await.unwrap();
    editor.until_answer().await;
    let mut seat = stub.seated();

    let prompted = editor.prompt(&id, "go on");
    let (request, action) = seat.next_request();
    assert!(matches!(action, Action::SubmitComposer { .. }));
    answer_prompt(&mut seat, &session, request, "go on", "ok");

    assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
}

/// The Daemon takes `text` as the user's next turn for `request`, answers it and finishes a reply.
fn answer_prompt(seat: &mut Conn, session: &Session, request: RequestId, text: &str, reply: &str) {
    let mut script = Script::new(session);
    let typed = script.commit(Some(request), |draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
    });
    seat.feed(typed);
    seat.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::UserTurn),
        },
    );
    let replied = script.commit(None, |draft| {
        let turns: Vec<_> = draft
            .session()
            .turns()
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.status() == UserTurnStatus::Pending)
            .map(|user| user.id())
            .collect();
        for turn in turns {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
        }
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        let submitting = draft.session().submitting_user_turn_ids();
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&submitting))
            .unwrap();
        let started = draft.session().start_assistant_turn().unwrap();
        draft.stream(&started).unwrap();
        let said = draft.session().response_text_delta(reply).unwrap();
        draft.stream(&said).unwrap();
    });
    seat.feed(replied);
    let finished = script.commit(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    seat.feed(finished);
}

// ---- session/list

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_passes_the_cwd_and_keeps_the_order() {
    let now = Utc::now();
    let entries = vec![
        entry(Some("newest"), "/work/a", now),
        entry(None, "/work/b", now - chrono::Duration::seconds(10)),
        entry(
            Some("oldest"),
            "/work/a",
            now - chrono::Duration::seconds(20),
        ),
    ];
    let stub = Daemon::listing(entries.clone());
    let editor = Editor::connect(&Threads::new(stub.target())).await;
    let work = cwd();

    let listed = editor.list(Some(work.path())).await.unwrap();
    let everywhere = editor.list(None).await.unwrap();

    assert_eq!(listed, everywhere);
    assert_eq!(
        listed
            .iter()
            .map(|info| info.session_id.to_string())
            .collect::<Vec<_>>(),
        entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        listed
            .iter()
            .map(|info| info.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("newest"), None, Some("oldest")]
    );
    assert_eq!(listed[1].cwd, std::path::Path::new("/work/b"));
    let updated = listed[0].updated_at.as_deref().unwrap();
    assert_eq!(updated.parse::<DateTime<Utc>>().unwrap(), now);
    assert_eq!(
        stub.asked(),
        [
            ClientCall::Sessions(SessionsParams {
                cwd: Some(work.path().canonicalize().unwrap())
            }),
            ClientCall::Sessions(SessionsParams { cwd: None }),
        ],
        "listing opens no Session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_with_newlines_is_one_line() {
    let stub = Daemon::listing(vec![entry(
        Some("fix the build\n\n  then the tests\n"),
        "/work",
        Utc::now(),
    )]);
    let editor = Editor::connect(&Threads::new(stub.target())).await;

    let listed = editor.list(None).await.unwrap();

    assert_eq!(
        listed[0].title.as_deref(),
        Some("fix the build then the tests")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relative_cwd_is_invalid_params_and_asks_nothing() {
    let stub = Daemon::listing(Vec::new());
    let editor = Editor::connect(&Threads::new(stub.target())).await;

    let error = editor
        .list(Some(std::path::Path::new("relative/dir")))
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    assert!(stub.asked().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cwd_that_does_not_exist_is_invalid_params_naming_it_and_asks_nothing() {
    let stub = Daemon::listing(Vec::new());
    let editor = Editor::connect(&Threads::new(stub.target())).await;
    let gone = cwd().path().join("gone");

    let error = editor.list(Some(&gone)).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::INVALID_PARAMS, "{error:?}");
    assert!(
        error.message.contains(&gone.display().to_string()),
        "{error:?}"
    );
    assert!(stub.asked().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_daemon_that_does_not_know_sessions_is_told_to_restart() {
    let stub = Daemon::answering_sessions(Err(RpcError::MethodNotFound("sessions".into())));
    let editor = Editor::connect(&Threads::new(stub.target())).await;

    let error = editor.list(None).await.unwrap_err();

    assert_eq!(error.message, "run /restart in miso to update the daemon");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_listing_says_it_could_not_list() {
    let stub = Daemon::answering_sessions(Err(RpcError::Server(ServerError::Io {
        message: "the Session store failed".into(),
    })));
    let editor = Editor::connect(&Threads::new(stub.target())).await;

    let error = editor.list(None).await.unwrap_err();

    assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
    assert!(
        error.message.contains("could not list the sessions"),
        "{error:?}"
    );
    assert!(
        error.message.contains("the Session store failed"),
        "{error:?}"
    );
}

// ---- Two spellings of one id, and loads that overlap

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_spellings_of_one_id_are_one_thread_and_the_editors_spelling_is_kept() {
    let session = conversation();
    let upper = SessionId::new(session.id().to_string().to_uppercase());
    let lower = asked_with(&session);
    let stub = stored(&session);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    editor.load(&upper, cwd().path()).await.unwrap();
    let (updates, _) = editor.until_answer().await;
    assert!(updates.iter().all(|update| update.session_id == upper));
    let mut seat = stub.seated();
    // A prompt that spells it the other way reaches the same thread.
    let _prompted = editor.prompt(&lower, "same one");
    let (_, text) = seat.next_prompt();
    assert_eq!(text, "same one");
    // Opening it again in that spelling replaces the thread rather than adding a second.
    editor.load(&lower, cwd().path()).await.unwrap();
    let mut second = stub.seated();
    let _prompted = editor.prompt(&upper, "to the new one");
    let (_, text) = second.next_prompt();
    assert_eq!(text, "to the new one");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loads_of_one_id_that_overlap_never_close_the_editors_connection() {
    let session = conversation();
    let id = asked_with(&session);
    let stub = stored(&session);
    let editor = Editor::connect(&Threads::new(stub.target())).await;
    let dir = cwd();
    for _ in 0..5 {
        let (first, second) =
            tokio::join!(editor.load(&id, dir.path()), editor.load(&id, dir.path()));
        // Whichever was replaced says so with an error of its own.
        assert!(first.is_ok() || second.is_ok());
    }
    editor.list(None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_of_more_than_one_reply_of_turns_is_loaded() {
    let mut session = Session::default();
    for text in ["a", "b", "c"] {
        session = submitted(&session, 0, &text.repeat(700 * 1024)).0;
    }
    let id = SessionId::new(session.id().to_string());
    let stub = Daemon::storing(vec![Stored {
        session,
        children: Vec::new(),
    }]);
    let mut editor = Editor::connect(&Threads::new(stub.target())).await;
    editor.load(&id, cwd().path()).await.unwrap();
    let (updates, _) = editor.until_answer().await;

    let echoed = updates
        .iter()
        .filter(|update| matches!(update.update, SessionUpdate::UserMessageChunk(_)));
    assert_eq!(echoed.count(), 3);
}
