//! Questions at the editor: one form per asked set, answered into a `QuestionResponse`. Dismissing
//! it, an answer that cannot be one and an editor with no forms decline the set; an outcome that
//! says nothing of what the user wants (a form we withdrew, a failed answer, an action we do not
//! know) decides nothing, so a Client that may still answer is not cut off.

use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::{
    ClientCapabilities, ElicitationAction, ElicitationCapabilities, ElicitationMode,
    ElicitationPropertySchema, ElicitationScope, SessionUpdate, StopReason,
};
use serde_json::json;
use uuid::Uuid;

use super::approvals::{await_response, gate, shell_approval};
use super::harness::{Daemon, Editor, Seen, Stored, submitted};
use super::open::{Open, start_reply};
use crate::threads::Threads;
use miso_core::protocol::{Action, QuestionId, QuestionResponse};
use miso_core::question::{QuestionReply, QuestionResult, QuestionSelection};
use miso_core::types::event::SessionDraft;
use miso_core::types::{ItemId, Session};

const ONE: &str = r#"{"questions":[{"id":"language","header":"Language","question":"Which language?","options":[{"label":"Rust","description":"Existing code"},{"label":"Go"}]}]}"#;

const THREE: &str = r#"{"questions":[
    {"id":"language","header":"Language","question":"Which language?","options":[{"label":"Rust"},{"label":"Go"}]},
    {"id":"scope","question":"Which scope?","options":[{"label":"Small"}]},
    {"id":"later","header":" ","question":"When?","options":[{"label":"Now"},{"label":"Later"}]}]}"#;

fn ask(draft: &mut SessionDraft, name: &str, input: &str) -> ItemId {
    let call = draft
        .apply_decider(|s| {
            s.append_provider_tool_call(
                format!("fq_{name}"),
                format!("call_{name}"),
                "question",
                input,
            )
        })
        .unwrap();
    draft
        .apply_decider(|s| s.ask_provider_question(call))
        .unwrap();
    call
}

impl Open {
    /// The model asks `input`, and the response is complete.
    fn asks(&mut self, input: &str) -> ItemId {
        let mut id = None;
        self.commit(|draft| {
            id = Some(ask(draft, "a", input));
            await_response(draft);
        });
        id.unwrap()
    }

    /// Waits until the editor has been sent a tool call, so that what the thread does about a
    /// question has been done before the next thing the Daemon hears.
    async fn call_shown(&mut self) {
        loop {
            if let Seen::Update(update) = self.editor.next().await
                && matches!(update.update, SessionUpdate::ToolCall(_))
            {
                break;
            }
        }
    }

    /// Checks that the editor is sent no form: another Client's message comes after any.
    async fn no_form(&mut self) {
        self.tell("marker");
        self.editor.nothing_before("marker").await;
    }

    /// The question set `item` is settled, as when another Client answers it.
    fn settled_elsewhere(&mut self, item: ItemId) {
        self.commit(|draft| {
            let result = QuestionResult::Declined {}.into_tool_result();
            draft
                .apply_decider(|s| s.settle_provider_tool(item, result))
                .unwrap();
        });
    }

    /// The `QuestionResponse` the Daemon is sent next.
    fn response(&mut self) -> QuestionResponse {
        let (_, action) = self.conn.next_request();
        let Action::QuestionResponse(response) = action else {
            panic!("the editor's answer is a question response");
        };
        response
    }

    fn id(&self, item: ItemId) -> QuestionId {
        QuestionId {
            session_id: self.script.session().id(),
            tool_item_id: item,
        }
    }
}

fn answered(pairs: &[(&str, QuestionSelection)]) -> QuestionReply {
    QuestionReply::Answered {
        answers: pairs
            .iter()
            .map(|(id, selection)| ((*id).to_owned(), selection.clone()))
            .collect(),
    }
}

fn option(option_index: usize, note: Option<&str>) -> QuestionSelection {
    QuestionSelection::Option {
        option_index,
        note: note.map(str::to_owned),
    }
}

// ---- Answers

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choice_with_a_note_is_answered() {
    let mut open = Open::with_forms().await;
    open.working();
    let item = open.asks(ONE);
    let (_, form) = open.editor.form().await;
    form.accept(&[("q00", "1"), ("q00_note", "keep it small")]);
    let response = open.response();
    assert_eq!(response.id, open.id(item));
    assert_eq!(
        response.reply,
        answered(&[("language", option(1, Some("keep it small")))])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_choice_with_no_note_has_none_and_a_blank_note_is_none() {
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    form.accept(&[("q00", "0"), ("q00_note", "  ")]);
    assert_eq!(
        open.response().reply,
        answered(&[("language", option(0, None))])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_questions_are_one_form_in_the_order_asked_and_each_is_answered() {
    let mut open = Open::with_forms().await;
    open.working();
    let item = open.asks(THREE);
    let (_, form) = open.editor.form().await;

    let schema = form.schema();
    let names: Vec<_> = schema.properties.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["q00", "q00_note", "q01", "q01_note", "q02", "q02_note"]
    );
    assert_eq!(
        schema.required.as_deref(),
        Some(&["q00".to_owned(), "q01".to_owned(), "q02".to_owned()][..])
    );
    // The header is the field's title, else its number; the question is its description.
    let ElicitationPropertySchema::String(first) = &schema.properties["q00"] else {
        panic!("a choice is a string field");
    };
    assert_eq!(first.title.as_deref(), Some("Language"));
    assert_eq!(first.description.as_deref(), Some("Which language?"));
    let ElicitationPropertySchema::String(third) = &schema.properties["q02"] else {
        panic!("a choice is a string field");
    };
    assert_eq!(third.title.as_deref(), Some("Question 3"));
    // The values are indices, and a last option stands for none of them.
    let choices: Vec<_> = first
        .one_of
        .iter()
        .flatten()
        .map(|choice| (choice.value.as_str(), choice.title.as_str()))
        .collect();
    assert_eq!(
        choices,
        [("0", "Rust"), ("1", "Go"), ("none", "None of the above")]
    );
    // It is the model's, for the tool call that asked.
    assert!(form.request.message.contains("3 questions"));
    let ElicitationMode::Form(mode) = &form.request.mode else {
        panic!("a form");
    };
    let ElicitationScope::Session(scope) = &mode.scope else {
        panic!("a session's form");
    };
    assert_eq!(scope.session_id, open.id);
    assert_eq!(
        scope.tool_call_id.as_ref().map(ToString::to_string),
        Some(item.to_string())
    );

    form.accept(&[
        ("q00", "1"),
        ("q01", "none"),
        ("q01_note", "something else"),
        ("q02", "0"),
        ("q02_note", "now please"),
    ]);
    assert_eq!(
        open.response().reply,
        answered(&[
            ("language", option(1, None)),
            (
                "scope",
                QuestionSelection::None {
                    note: Some("something else".into())
                }
            ),
            ("later", option(0, Some("now please"))),
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn options_that_look_alike_map_back_to_their_own_index() {
    let long = "l".repeat(120);
    let input = json!({"questions": [{"id": "pick", "question": "Which?", "options": [
        {"label": "Same"}, {"label": "Same"}, {"label": long}, {"label": "Same"}
    ]}]})
    .to_string();
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(&input);
    let (_, form) = open.editor.form().await;
    let values: Vec<_> = {
        let ElicitationPropertySchema::String(choice) = &form.schema().properties["q00"] else {
            panic!("a choice is a string field");
        };
        choice
            .one_of
            .iter()
            .flatten()
            .map(|c| c.value.clone())
            .collect()
    };
    assert_eq!(values, ["0", "1", "2", "3", "none"]);
    form.accept(&[("q00", "3")]);
    assert_eq!(
        open.response().reply,
        answered(&[("pick", option(3, None))])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_model_wrote_is_shown_with_hidden_characters_escaped() {
    let input = json!({"questions": [{
        "id": "x", "header": "H\u{202e}d", "question": "Run \u{200b}it?\u{7}",
        "options": [{"label": "ye\u{202e}s", "description": "a\u{feff}b"}]
    }]})
    .to_string();
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(&input);
    let (_, form) = open.editor.form().await;
    let ElicitationPropertySchema::String(choice) = &form.schema().properties["q00"] else {
        panic!("a choice is a string field");
    };
    assert_eq!(choice.title.as_deref(), Some("H\\u{202e}d"));
    assert_eq!(
        choice.description.as_deref(),
        Some("Run \\u{200b}it?\\u{7}")
    );
    let first = &choice.one_of.as_ref().unwrap()[0];
    assert_eq!(first.title, "ye\\u{202e}s");
    assert_eq!(first.description.as_deref(), Some("a\\u{feff}b"));
}

// ---- Declined

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dismissing_the_form_declines_the_questions() {
    for action in [ElicitationAction::Decline, ElicitationAction::Cancel] {
        let mut open = Open::with_forms().await;
        open.working();
        let item = open.asks(THREE);
        let (_, form) = open.editor.form().await;
        form.answer(action);
        let response = open.response();
        assert_eq!(response.id, open.id(item));
        assert_eq!(response.reply, QuestionReply::Declined {});
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_the_agent_would_refuse_declines_instead_of_leaving_the_question_stuck() {
    let too_long = "n".repeat(32_001);
    let wrong: Vec<Vec<(&str, &str)>> = vec![
        vec![],                                      // the choice is required
        vec![("q00", "5")],                          // no such option
        vec![("q00", "Rust")],                       // a label is not a value
        vec![("q00", "-1")],                         // not an index
        vec![("q00", "0"), ("q00_note", &too_long)], // over the note limit
    ];
    for fields in wrong {
        let mut open = Open::with_forms().await;
        open.working();
        open.asks(ONE);
        let (_, form) = open.editor.form().await;
        form.accept(&fields);
        assert_eq!(
            open.response().reply,
            QuestionReply::Declined {},
            "{fields:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outcome_that_is_not_the_users_decides_nothing() {
    use agent_client_protocol::v1::schema::OtherElicitationAction;
    let unknown = ElicitationAction::Other(OtherElicitationAction::new("_later", BTreeMap::new()));
    // A failed answer is a transport fault; an unknown action is not one we may read.
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    form.fail();
    open.nothing_decided().await;

    let mut open = Open::with_forms().await;
    open.working();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    form.answer(unknown);
    open.nothing_decided().await;
}

impl Open {
    /// The editor's own prompt is sent, written, and taken up by the loop.
    fn prompt_taken_up(&mut self) {
        let (_prompted, request) = self.prompt("go on");
        self.accept(request);
        self.type_in(Some(request), "go on");
        self.take_up();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_without_forms_declines_a_question_asked_while_its_prompt_runs() {
    let mut open = Open::new().await;
    open.prompt_taken_up();
    let item = open.asks(ONE);
    let response = open.response();
    assert_eq!(response.id, open.id(item));
    assert_eq!(response.reply, QuestionReply::Declined {});
    // Nothing was asked of the editor.
    open.no_form().await;
}

/// The decline may not have been read before the connection dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_question_that_still_waits_after_a_reconnect_is_declined_again() {
    let mut open = Open::new().await;
    open.prompt_taken_up();
    let item = open.asks(ONE);
    open.response();

    open.store_script();
    open.conn.hang_up();
    open.conn = open._daemon.seated();

    let response = open.response();
    assert_eq!(response.id, open.id(item));
    assert_eq!(response.reply, QuestionReply::Declined {});
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_queued_behind_another_clients_turn_does_not_make_its_question_ours_to_decline() {
    let mut open = Open::new().await;
    open.working();
    // The editor's prompt waits behind the turn that is running; that turn then asks.
    let (_prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.asks(ONE);
    open.call_shown().await;
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_prompt_that_is_taken_up_declines_a_question_asked_after_it() {
    let mut open = Open::new().await;
    open.working();
    let (_prompted, request) = open.prompt("mine");
    open.accept(request);
    open.type_in(Some(request), "mine");
    open.finish();
    open.take_up();
    let item = open.asks(ONE);
    let response = open.response();
    assert_eq!(response.id, open.id(item));
    assert_eq!(response.reply, QuestionReply::Declined {});
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_that_advertises_elicitation_without_forms_gets_no_form() {
    let capabilities = ClientCapabilities::new().elicitation(ElicitationCapabilities::new());
    let mut open = Open::with_capabilities(capabilities).await;
    open.prompt_taken_up();
    open.asks(ONE);
    assert_eq!(open.response().reply, QuestionReply::Declined {});
    open.no_form().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_without_forms_leaves_a_question_another_client_asked() {
    let session = waiting_question_session(ONE);
    let id = agent_client_protocol::v1::schema::SessionId::new(session.id().to_string());
    let daemon = Daemon::storing(vec![Stored {
        session,
        children: Vec::new(),
    }]);
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    editor
        .load(&id, tempfile::tempdir().unwrap().path())
        .await
        .unwrap();
    let mut conn = daemon.seated();
    // The first thing the Daemon hears is the editor's own prompt: nothing declined the question.
    let _prompted = editor.prompt(&id, "after");
    let (_, text) = conn.next_prompt();
    assert_eq!(text, "after");
    conn.tell("marker");
    editor.nothing_before("marker").await;
}

/// A Session whose open turn waits on the question `input`.
fn waiting_question_session(input: &str) -> Session {
    let (session, _) = submitted(&Session::default(), 0, "ask me");
    let mut draft = SessionDraft::new(session);
    start_reply(&mut draft);
    ask(&mut draft, "a", input);
    await_response(&mut draft);
    draft.into_parts().0
}

// ---- Settled elsewhere

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_set_answered_by_another_client_withdraws_the_form_and_ignores_a_late_answer() {
    let mut open = Open::with_forms().await;
    open.working();
    let item = open.asks(ONE);
    let (_, form) = open.editor.form().await;
    open.settled_elsewhere(item);
    form.withdrawn().await;
    form.accept(&[("q00", "0")]);
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_form_that_comes_back_cancelled_does_not_decline_the_question() {
    // Stop interrupts the turn, which withdraws the question; the editor then answers cancel.
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    open.commit(|draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(Default::default()));
    });
    form.withdrawn().await;
    form.answer(ElicitationAction::Cancel);
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_that_withdraws_our_prompts_question_answers_cancelled() {
    let mut open = Open::with_forms().await;
    let (prompted, request) = open.prompt("ask me");
    open.accept(request);
    open.type_in(Some(request), "ask me");
    open.take_up();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;

    // A Cancel by a TUI interrupts the question and the turn in one commit.
    open.interrupt(Some(Uuid::new_v4()));
    form.withdrawn().await;

    assert_eq!(prompted.answer().await.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_that_withdraws_a_question_leaves_a_queued_prompt_running() {
    let mut open = Open::with_forms().await;
    let (first, one) = open.prompt("ask me");
    open.accept(one);
    open.type_in(Some(one), "ask me");
    open.take_up();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    let (second, two) = open.prompt("and then lint");
    open.accept(two);
    open.type_in(Some(two), "and then lint");

    open.interrupt(Some(Uuid::new_v4()));
    form.withdrawn().await;
    assert_eq!(first.answer().await.unwrap(), StopReason::Cancelled);

    open.take_up();
    open.say("linting");
    open.finish();
    assert_eq!(second.answer().await.unwrap(), StopReason::EndTurn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_ends_withdraws_its_forms_and_declines_nothing() {
    let mut open = Open::with_forms().await;
    open.working();
    open.asks(ONE);
    let (_, form) = open.editor.form().await;
    open.conn.hang_up();
    form.withdrawn().await;
}

// ---- Several at once, and attaching

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_and_an_approval_waiting_together_each_get_their_request() {
    let mut open = Open::with_forms().await;
    open.working();
    let mut ids = Vec::new();
    open.commit(|draft| {
        ids.push(ask(draft, "q", ONE));
        ids.push(gate(draft, "a", shell_approval("ls", &[], None)));
        await_response(draft);
    });
    let (mut form, mut permission) = (None, None);
    while form.is_none() || permission.is_none() {
        match open.editor.next().await {
            Seen::Form(asked) => form = Some(asked),
            Seen::Asked(asked) => permission = Some(asked),
            _ => {}
        }
    }
    let (form, permission) = (*form.unwrap(), permission.unwrap());
    let ElicitationMode::Form(mode) = &form.request.mode else {
        panic!("a form");
    };
    let ElicitationScope::Session(scope) = &mode.scope else {
        panic!("a session's form");
    };
    assert_eq!(
        scope.tool_call_id.as_ref().map(ToString::to_string),
        Some(ids[0].to_string())
    );
    assert_eq!(
        permission.request.tool_call.tool_call_id.to_string(),
        ids[1].to_string()
    );
    // Each answer is its own decision.
    permission.select("allow_once");
    let (_, action) = open.conn.next_request();
    assert!(matches!(action, Action::ToolApproval { .. }));
    form.accept(&[("q00", "0")]);
    assert_eq!(
        open.response().reply,
        answered(&[("language", option(0, None))])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loading_a_session_with_a_waiting_question_asks_once() {
    let session = waiting_question_session(ONE);
    let item = session.asked_questions()[0].0;
    let id = agent_client_protocol::v1::schema::SessionId::new(session.id().to_string());
    let daemon = Daemon::storing(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }]);
    let mut editor = Editor::connect_with_forms(&Threads::new(daemon.target())).await;
    let cwd = tempfile::tempdir().unwrap();
    let loading = editor.start_load(&id, cwd.path());
    // An editor that shows forms is asked about the folder on a new Session first. The folder is
    // not undecided, so the stored Session follows on the same connection.
    let mut conn = daemon.seated();
    conn.serve_reopen(session);
    loading.answer().await.unwrap();
    let (replayed, form) = editor.form().await;
    assert!(
        replayed
            .iter()
            .any(|u| matches!(u.update, SessionUpdate::ToolCall(_)))
    );
    form.accept(&[("q00", "0")]);
    let (_, action) = conn.next_request();
    let Action::QuestionResponse(response) = action else {
        panic!("a question response");
    };
    assert_eq!(response.id.tool_item_id, item);
    conn.tell("marker");
    editor.nothing_before("marker").await;
}
