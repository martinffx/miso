//! The model, mode, Yolo Mode and Auto Approval options: offered when a thread opens, changed from
//! the editor, and kept level with what other Clients change.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, SessionConfigKind, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigSelectOptions, SessionId, SessionUpdate,
};

use super::harness::{Conn, Daemon, Editor, Script, Seen, chunk_text, with_toggles};
use crate::acp::convert::Models;
use crate::acp::threads::Threads;
use crate::agent::protocol::{Action, AgentError, Rejection, Reply};
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{LiveChange, Session};
use crate::config::{ModelId, ModelNames, ProviderTable};
use crate::protocol::{Catalogs, Update};

struct Opened {
    _daemon: Daemon,
    editor: Editor,
    id: SessionId,
    conn: Conn,
    script: Script,
    /// The options `session/new` answered with.
    options: Vec<SessionConfigOption>,
}

/// The models the editor can pick from: the built-in profiles with a fixed list of names each.
fn models() -> Models {
    let names = |models: &[&str]| models.iter().map(ToString::to_string).collect::<Vec<_>>();
    Models {
        table: std::sync::Arc::new(ProviderTable::built_in()),
        names: std::sync::Arc::new(ModelNames::new(std::collections::BTreeMap::from([
            ("openai".to_owned(), names(&["gpt-6.2-sol", "gpt-6-luna"])),
            (
                "openrouter".to_owned(),
                names(&["qwen/qwen4-max", "moonshotai/kimi-k3"]),
            ),
        ]))),
    }
}

async fn open_with(daemon: Daemon, session: Session, capabilities: ClientCapabilities) -> Opened {
    daemon.seat_next(session);
    let threads = Threads::new(daemon.target()).with_models(models());
    let editor = Editor::connect_with(&threads, capabilities).await;
    let (id, options) = editor
        .new_session_options(tempfile::tempdir().unwrap().path())
        .await;
    let conn = daemon.seated();
    let script = Script::new(conn.session());
    Opened {
        _daemon: daemon,
        editor,
        id,
        conn,
        script,
        options,
    }
}

async fn open(capabilities: ClientCapabilities) -> Opened {
    open_with(Daemon::start(), Session::default(), capabilities).await
}

fn option<'a>(options: &'a [SessionConfigOption], id: &str) -> &'a SessionConfigOption {
    options
        .iter()
        .find(|option| &*option.id.0 == id)
        .unwrap_or_else(|| panic!("no option {id}"))
}

fn ids(options: &[SessionConfigOption]) -> Vec<&str> {
    options.iter().map(|option| &*option.id.0).collect()
}

fn on(options: &[SessionConfigOption], id: &str) -> bool {
    match option(options, id).kind {
        SessionConfigKind::Boolean(ref boolean) => boolean.current_value,
        _ => panic!("{id} is not an on/off option"),
    }
}

fn chosen(options: &[SessionConfigOption], id: &str) -> String {
    match &option(options, id).kind {
        SessionConfigKind::Select(select) => select.current_value.to_string(),
        _ => panic!("{id} is not a choice"),
    }
}

/// The model option's groups, as (group, values).
fn groups(options: &[SessionConfigOption]) -> Vec<(String, Vec<String>)> {
    let SessionConfigKind::Select(select) = &option(options, "model").kind else {
        panic!("the model is a choice");
    };
    let SessionConfigSelectOptions::Grouped(groups) = &select.options else {
        panic!("models are grouped by provider");
    };
    groups
        .iter()
        .map(|group| {
            let values = group.options.iter().map(|o| o.value.to_string()).collect();
            (group.group.to_string(), values)
        })
        .collect()
}

/// The options of the next `config_option_update` the editor is sent.
async fn next_options(editor: &mut Editor) -> Vec<SessionConfigOption> {
    loop {
        if let Seen::Update(update) = editor.next().await
            && let SessionUpdate::ConfigOptionUpdate(update) = update.update
        {
            return update.config_options;
        }
    }
}

/// The texts of the chunks that the editor is sent while `marker` is taken up: the marker is
/// preceded by its title, and by a message if the thread had one to say.
async fn texts_around_marker(opened: &mut Opened) -> Vec<String> {
    opened.conn.tell("marker");
    let updates = opened.editor.updates(2).await;
    updates
        .iter()
        .filter_map(|update| chunk_text(&update.update).map(str::to_owned))
        .collect()
}

fn accepted() -> Reply {
    Reply::Accepted {
        seqs: 1..=1,
        outcome: None,
    }
}

/// `session` with Yolo Mode on.
fn with_yolo(session: Session) -> Session {
    let mut draft = SessionDraft::new(session);
    draft.apply_decider(|s| s.set_yolo(true)).unwrap();
    draft.into_parts().0
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_offers_the_model_mode_and_both_toggles() {
    let opened = open(with_toggles()).await;

    assert_eq!(
        ids(&opened.options),
        ["model", "mode", "yolo", "auto_approval"]
    );
    assert_eq!(chosen(&opened.options, "mode"), "code");
    assert!(!on(&opened.options, "yolo"));
    assert!(!on(&opened.options, "auto_approval"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_without_toggles_is_offered_only_the_choices() {
    let opened = open(ClientCapabilities::new()).await;

    assert_eq!(ids(&opened.options), ["model", "mode"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_option_sends_its_own_action() {
    let mut opened = open(with_toggles()).await;
    let model: ModelId = "openai/gpt-6-luna".parse().unwrap();
    let changes = [
        (
            "model",
            SessionConfigOptionValue::value_id(model.to_string()),
        ),
        ("mode", SessionConfigOptionValue::value_id("plan")),
        ("yolo", SessionConfigOptionValue::boolean(true)),
        ("auto_approval", SessionConfigOptionValue::boolean(false)),
    ];
    let expected = [
        Action::SetModel(model),
        Action::SetMode("plan".into()),
        Action::SetYolo(true),
        Action::SetAutoApproval(false),
    ];

    for ((id, value), action) in changes.into_iter().zip(expected) {
        let changed = opened.editor.set_option(&opened.id, id, value);
        let (request, sent) = opened.conn.next_request();
        assert_eq!(sent, action);
        opened.conn.reply(request, accepted());
        changed.answer().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_from_the_editor_is_answered_with_the_options_it_made() {
    let mut opened = open(with_toggles()).await;

    let changed = opened.editor.set_option(&opened.id, "yolo", true);
    let (request, action) = opened.conn.next_request();
    assert_eq!(action, Action::SetYolo(true));
    // The Daemon commits the change before it replies.
    let updates = opened.script.commit(Some(request), |draft| {
        draft.apply_decider(|s| s.set_yolo(true)).unwrap();
    });
    opened.conn.feed(updates);
    opened.conn.reply(request, accepted());

    let options = changed.answer().await.unwrap();
    assert!(on(&options, "yolo"));
    assert!(!on(&options, "auto_approval"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_toggle_another_client_changed_updates_the_editor() {
    let mut opened = open(with_toggles()).await;

    let updates = opened.script.commit(None, |draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    });
    opened.conn.feed(updates);

    let options = next_options(&mut opened.editor).await;
    assert!(on(&options, "auto_approval"));
    assert!(!on(&options, "yolo"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_another_client_picked_updates_the_editor() {
    let mut opened = open(with_toggles()).await;

    let updates = opened.script.commit(None, |draft| {
        draft.emit(LiveChange::Mode("plan".into()));
    });
    opened.conn.feed(updates);

    assert_eq!(
        chosen(&next_options(&mut opened.editor).await, "mode"),
        "plan"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_another_client_picked_is_shown() {
    let mut opened = open(with_toggles()).await;
    let model: ModelId = "openai/gpt-6-luna".parse().unwrap();

    let updates = opened.script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.set_model(&model));
    });
    opened.conn.feed(updates);

    let options = next_options(&mut opened.editor).await;
    assert_eq!(chosen(&options, "model"), "openai/gpt-6-luna");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_change_returns_its_error_and_keeps_the_value() {
    let mut opened = open(with_toggles()).await;
    let before = chosen(&opened.options, "model");

    let changed = opened
        .editor
        .set_option(&opened.id, "model", "openrouter/qwen/qwen4-max");
    let (request, _) = opened.conn.next_request();
    opened.conn.reply(
        request,
        Reply::Rejected {
            reason: Rejection::NotIdle,
        },
    );

    let error = changed.answer().await.unwrap_err();
    assert_eq!(error.message, "finish or stop the current turn first");
    // The next change is answered with the model as it was.
    let again = opened.editor.set_option(&opened.id, "yolo", false);
    let (request, _) = opened.conn.next_request();
    opened.conn.reply(request, accepted());
    assert_eq!(chosen(&again.answer().await.unwrap(), "model"), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_the_editor_cannot_name_is_invalid_params_and_sends_nothing() {
    let mut opened = open(with_toggles()).await;

    let unknown = opened.editor.set_option(&opened.id, "volume", true);
    let wrong_type = opened.editor.set_option(&opened.id, "yolo", "yes");
    let no_provider = opened.editor.set_option(&opened.id, "model", "gpt-6");

    for changed in [unknown, wrong_type, no_provider] {
        let error = changed.answer().await.unwrap_err();
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    }
    assert_eq!(texts_around_marker(&mut opened).await, ["marker"]);
}

fn catalogs_with_model(model: &str) -> Catalogs {
    Catalogs {
        model: model.parse().unwrap(),
        ..Catalogs::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn models_are_grouped_by_signed_in_provider_and_the_active_model_is_always_listed() {
    // A model the catalog does not list.
    let daemon = Daemon::serving(
        crate::session_store::test_origin(),
        catalogs_with_model("openrouter/some/custom-model"),
    );
    let mut opened = open_with(daemon, Session::default(), with_toggles()).await;

    // Until the providers are read, only the active provider's models are listed.
    let before = groups(&opened.options);
    assert_eq!(
        before
            .iter()
            .map(|(group, _)| group.as_str())
            .collect::<Vec<_>>(),
        ["openrouter"]
    );
    assert_eq!(
        chosen(&opened.options, "model"),
        "openrouter/some/custom-model"
    );
    assert!(
        before[0]
            .1
            .contains(&"openrouter/some/custom-model".to_owned())
    );

    opened.conn.sign_in(&["openrouter", "openai"]);
    opened.conn.serve_config_read();

    let after = groups(&next_options(&mut opened.editor).await);
    let names: Vec<_> = after.iter().map(|(group, _)| group.as_str()).collect();
    assert_eq!(names, ["openai", "openrouter"]);
    let openai = ["openai/gpt-6-luna", "openai/gpt-6.2-sol"];
    assert_eq!(after[0].1, openai);
    assert!(
        after[1]
            .1
            .contains(&"openrouter/some/custom-model".to_owned())
    );
    assert!(
        after[1].1.contains(&"openrouter/qwen/qwen4-max".to_owned()),
        "the rest of the provider's models are there too"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_is_not_signed_in_is_not_offered() {
    let daemon = Daemon::serving(
        crate::session_store::test_origin(),
        catalogs_with_model("openai/gpt-6-luna"),
    );
    let mut opened = open_with(daemon, Session::default(), with_toggles()).await;
    opened.conn.sign_in(&["openai", "claude-agent"]);
    opened.conn.serve_config_read();

    let names: Vec<_> = groups(&next_options(&mut opened.editor).await)
        .into_iter()
        .map(|(group, _)| group)
        .collect();

    assert_eq!(names, ["openai", "claude-agent"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn config_is_not_read_while_an_error_shows_and_is_read_once_it_clears() {
    let failed = LiveChange::Error(Some(AgentError::Other("the last call failed".into())));
    let daemon = Daemon::start().showing(vec![failed]);
    let mut opened = open_with(daemon, Session::default(), with_toggles()).await;

    // The first call the Daemon is sent is the prompt: a read would have come first.
    let prompted = opened.editor.prompt(&opened.id, "hello");
    let (_, text) = opened.conn.next_prompt();
    assert_eq!(text, "hello");
    assert_eq!(opened.conn.config_reads(), 0);

    // A submission clears the error, as the Daemon does for the prompt.
    opened.conn.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Error(None),
    });
    opened.conn.sign_in(&["openai", "openrouter"]);
    opened.conn.serve_config_read();
    let names: Vec<_> = groups(&next_options(&mut opened.editor).await)
        .into_iter()
        .map(|(group, _)| group)
        .collect();
    assert_eq!(names, ["openai", "openrouter"]);
    drop(prompted);
}

#[tokio::test(flavor = "multi_thread")]
async fn config_is_read_once_when_a_thread_opens() {
    let mut opened = open(with_toggles()).await;
    opened.conn.serve_config_read();

    // Whatever changes after, the Daemon is asked nothing but what the editor asks.
    let updates = opened.script.commit(None, |draft| {
        draft.apply_decider(|s| s.set_yolo(true)).unwrap();
    });
    opened.conn.feed(updates);
    next_options(&mut opened.editor).await;
    let _prompted = opened.editor.prompt(&opened.id, "hello");
    let (_, text) = opened.conn.next_prompt();
    assert_eq!(text, "hello");
    assert_eq!(opened.conn.config_reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_toggle_support_a_session_that_opens_with_yolo_says_so() {
    let daemon = Daemon::start();
    let mut opened = open_with(
        daemon,
        with_yolo(Session::default()),
        ClientCapabilities::new(),
    )
    .await;

    let say = opened.editor.updates(1).await;
    let text = chunk_text(&say[0].update).expect("a message");
    assert!(text.contains("Yolo Mode"), "{text}");
    assert!(!text.contains("Auto Approval"), "{text}");
    // Said once.
    assert_eq!(texts_around_marker(&mut opened).await, ["marker"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_toggle_support_the_toggle_says_it_and_no_message_is_sent() {
    let mut opened = open_with(
        Daemon::start(),
        with_yolo(Session::default()),
        with_toggles(),
    )
    .await;
    assert!(on(&opened.options, "yolo"));

    assert_eq!(texts_around_marker(&mut opened).await, ["marker"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_with_neither_on_says_nothing_without_toggle_support() {
    let mut opened = open(ClientCapabilities::new()).await;

    assert_eq!(texts_around_marker(&mut opened).await, ["marker"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_leaves_the_active_providers_models_and_is_not_repeated() {
    let mut opened = open(with_toggles()).await;
    opened.conn.refuse_config_read();

    // Not asked again: the next call is the editor's.
    let changed = opened.editor.set_option(&opened.id, "yolo", true);
    let (request, action) = opened.conn.next_request();
    assert_eq!(action, Action::SetYolo(true));
    opened.conn.reply(request, accepted());
    let options = changed.answer().await.unwrap();
    assert_eq!(groups(&options).len(), 1);
}
