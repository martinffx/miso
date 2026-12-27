//! What the editor types: the blocks of a prompt become the text the Daemon is sent, built-ins
//! are refused, and the Skills a Session has are offered as commands.

use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{
    AudioContent, ContentBlock, ResourceLink, SessionId, SessionNotification, SessionUpdate,
};
use url::Url;

use super::harness::{Daemon, Editor, Stored};
use super::open::Open;
use crate::threads::Threads;
use miso_client::Catalogs;
use miso_core::command::registry::commands;
use miso_core::project::SessionOrigin;
use miso_core::skills::SkillCatalog;
use miso_core::types::Session;

/// A workspace root holding `src/a.rs`, and a Daemon whose Sessions are rooted there.
fn rooted(catalogs: Catalogs) -> (tempfile::TempDir, std::path::PathBuf, Daemon) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.rs"), "a").unwrap();
    let origin = SessionOrigin::new(root.clone(), root.clone()).unwrap();
    (dir, root, Daemon::serving(origin, catalogs))
}

fn catalogs() -> (tempfile::TempDir, Catalogs) {
    let dir = tempfile::tempdir().unwrap();
    for (name, extra) in [
        ("review", "argument-hint: files\n"),
        ("hidden", "user-invocable: false\n"),
        ("help", ""),
    ] {
        let path = dir.path().join(".agents/skills").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Does {name}\n{extra}---\nBody"),
        )
        .unwrap();
    }
    let skills = SkillCatalog::discover(
        None,
        dir.path(),
        None,
        &miso_core::config::ToolLimits::default(),
    );
    (
        dir,
        Catalogs {
            skills,
            ..Catalogs::default()
        },
    )
}

/// The names of the commands the next update offers, with their hints.
fn offered(update: &SessionNotification) -> Vec<(String, Option<String>)> {
    let SessionUpdate::AvailableCommandsUpdate(update) = &update.update else {
        panic!("not an offer of commands: {update:?}");
    };
    update
        .available_commands
        .iter()
        .map(|command| {
            let hint = command.input.as_ref().map(|input| match input {
                agent_client_protocol::v1::schema::AvailableCommandInput::Unstructured(input) => {
                    input.hint.clone()
                }
                _ => unreachable!(),
            });
            (command.name.clone(), hint)
        })
        .collect()
}

fn review() -> Vec<(String, Option<String>)> {
    vec![("review".into(), Some("files".into()))]
}

// ---- what is sent

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn links_become_references_inside_the_root_and_uris_outside_it() {
    let (_dir, root, daemon) = rooted(Catalogs::default());
    let editor = Editor::connect(&Threads::new(daemon.target())).await;
    let id = editor.new_session(&root).await;
    let mut conn = daemon.seated();
    let inside = Url::from_file_path(root.join("src/a.rs")).unwrap();

    let blocks = |text: &str, uri: &str| {
        vec![
            ContentBlock::from("look at "),
            ContentBlock::ResourceLink(ResourceLink::new("link", uri)),
            ContentBlock::from(text),
        ]
    };
    drop(editor.prompt_blocks(&id, blocks(" now", inside.as_str())));
    assert_eq!(conn.next_prompt().1, "look at @src/a.rs now");
    drop(editor.prompt_blocks(&id, blocks("", "https://example.com/x")));
    assert_eq!(conn.next_prompt().1, "look at https://example.com/x");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_command_and_a_bang_command_are_sent_as_typed() {
    let mut open = Open::new().await;
    for typed in ["/review src/lib.rs", "/skill:help", "!ls", " /clear"] {
        let (_prompted, _) = open.prompt(typed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_built_in_is_refused_and_never_sent() {
    let mut open = Open::new().await;
    let refused = |answer: Result<_, agent_client_protocol::Error>| {
        assert_eq!(answer.unwrap_err().code, ErrorCode::INVALID_PARAMS);
    };
    for command in commands() {
        for typed in [format!("/{}", command.name), format!("/{} x", command.name)] {
            refused(open.editor.prompt(&open.id, &typed).answer().await);
        }
    }
    refused(open.editor.prompt(&open.id, "/").answer().await);
    // The Daemon has heard of none of them: the thread is as it was, and the next prompt is the
    // first call it is sent.
    let (_prompted, _) = open.prompt("hello");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsupported_block_is_refused_and_nothing_is_sent() {
    let mut open = Open::new().await;
    let audio = ContentBlock::Audio(AudioContent::new("AA", "audio/wav"));
    let answer = open
        .editor
        .prompt_blocks(&open.id, vec![ContentBlock::from("hear this"), audio])
        .answer()
        .await;
    let error = answer.unwrap_err();
    assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
    assert!(error.message.contains("audio"), "{}", error.message);
    let (_prompted, _) = open.prompt("hello");
}

// ---- what is offered

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_session_is_offered_the_user_invocable_skills_after_it_is_answered() {
    let (_skills, catalogs) = catalogs();
    let (_dir, root, daemon) = rooted(catalogs);
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    editor.new_session(&root).await;
    let (before, _opened) = editor.until_answer().await;
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(offered(&editor.updates(1).await[0]), review());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loaded_and_a_resumed_session_are_offered_them_too() {
    let (_skills, catalogs) = catalogs();
    let (_dir, root, daemon) = rooted(catalogs);
    let session = Session::default();
    let daemon = daemon.and_storing(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }]);
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;
    let id = SessionId::new(session.id().to_string());

    editor.load(&id, &root).await.unwrap();
    assert_eq!(offered(&editor.updates(1).await[0]), review());
    editor.resume(&id, &root).await.unwrap();
    assert_eq!(offered(&editor.updates(1).await[0]), review());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_offer_is_made_when_there_is_no_skill_to_offer() {
    let mut open = Open::new().await;
    let (_prompted, _) = open.prompt("hello");
    let (updates, _) = open.editor.until_answer().await;
    assert!(
        updates
            .iter()
            .all(|u| !matches!(u.update, SessionUpdate::AvailableCommandsUpdate(_))),
        "{updates:?}"
    );
}
