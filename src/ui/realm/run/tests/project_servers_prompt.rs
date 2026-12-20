//! The Project Servers Prompt in the running UI: when it opens, its order after the Trust Prompt,
//! and what an answer does.

use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::config::{
    ConfigState, DirectoryTrust, FileHash, ProjectServerDecision, ProjectServerSummary,
    ProjectServersSummary, ServerAnswer, ServerTarget, Setting, TrustKey,
};
use crate::protocol::{SandboxBackend, SandboxStatus};
use crate::ui::realm::components::prompt::HELD_KEY_DWELL;
use crate::ui::store::screen::PromptKind;
use std::path::Path;

const ROOT: &str = "/work";
const HOME: &str = "/home/me";

fn summary(file: &[u8]) -> ProjectServersSummary {
    ProjectServersSummary {
        hash: FileHash::of(file),
        answer: None,
        servers: vec![ProjectServerSummary {
            name: ServerName::try_from("docs".to_owned()).unwrap(),
            target: ServerTarget::Url("https://example.com/mcp".into()),
            variables: Vec::new(),
            entries: Vec::new(),
        }],
    }
}

/// The root `session`, published as one whose Daemon asks about `file`. The live state of a
/// published Session is the Agent's own, so the summary is set on the published copy.
fn root_asking(harness: &mut UiHarness, session: Session, file: &[u8]) {
    harness.root(session);
    harness
        .model
        .update_published(|root| root.live_mut().set_project_servers(Arc::new(summary(file))));
}

fn harness(sandbox: SandboxStatus) -> UiHarness {
    let clock = FakeClock::new();
    let mut harness = UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        clock.clock(),
        |mut opts| {
            opts.selection_metadata.sandbox = sandbox;
            opts.selection_metadata.workspace_root = PathBuf::from(ROOT);
            opts.selection_metadata.home = Some(PathBuf::from(HOME));
            opts
        },
    );
    harness.fake_clock = Some(clock);
    harness
}

/// The Session as published once a save finished: its config holds these answers.
fn publish_saved(
    harness: &mut UiHarness,
    trust: Option<DirectoryTrust>,
    servers: Option<ProjectServerDecision>,
) {
    let key = TrustKey::new(Path::new(ROOT)).unwrap();
    let mut config = ConfigState::for_test_on(
        crate::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    );
    let mut saved = (*config.saved).clone();
    if let Some(trust) = trust {
        saved.projects.insert(key.clone(), trust);
    }
    if let Some(decision) = servers {
        saved.project_servers.insert(key, decision);
    }
    config.saved = Arc::new(saved);
    let config = Arc::new(config);
    harness
        .model
        .update_published(|root| root.live_mut().set_config(config));
}

fn approval(file: &[u8]) -> ProjectServerDecision {
    ProjectServerDecision {
        answer: ServerAnswer::Approved,
        hash: FileHash::of(file),
    }
}

fn prompt(harness: &UiHarness) -> Option<PromptKind> {
    harness.model.screen().prompt
}

/// A first root that asks, shown with the sandbox off so only this prompt is in play.
fn asked(file: &[u8]) -> UiHarness {
    let mut harness = harness(SandboxStatus::Off);
    root_asking(&mut harness, Session::new(), file);
    harness.frame();
    harness
}

#[test]
fn a_root_with_a_summary_opens_the_prompt_and_one_without_does_not() {
    let harness = asked(b"{}");
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert_eq!(harness.focus(), Some(Id::ProjectServers));

    let mut none = harness_without_summary();
    assert_eq!(prompt(&none), None);
    none.frame();
}

#[test]
fn a_root_whose_file_is_answered_does_not_open_the_prompt() {
    for answer in [ServerAnswer::Approved, ServerAnswer::Declined] {
        let mut harness = harness(SandboxStatus::Off);
        harness.root(Session::new());
        harness.model.update_published(|root| {
            let answered = ProjectServersSummary {
                answer: Some(answer),
                ..summary(b"{}")
            };
            root.live_mut().set_project_servers(Arc::new(answered))
        });
        harness.frame();

        assert_eq!(prompt(&harness), None, "{answer:?}");
    }
}

fn harness_without_summary() -> UiHarness {
    let mut harness = harness(SandboxStatus::Off);
    harness.root(Session::new());
    harness.frame();
    harness
}

#[test]
fn approving_saves_the_shown_hash_and_closes_once_the_answer_is_published_with_no_clear() {
    let mut harness = asked(b"{}");
    let frame = harness.frame();
    assert!(
        frame.contains("Start this folder's MCP servers?"),
        "{frame}"
    );

    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    let [Action::SetSetting(setting)] = sent.as_slice() else {
        panic!("expected only the Setting, got {sent:?}");
    };
    assert_eq!(
        *setting,
        Setting::ProjectServers(TrustKey::new(Path::new(ROOT)).unwrap(), approval(b"{}"))
    );
    harness.frame();
    assert_eq!(
        prompt(&harness),
        Some(PromptKind::ProjectServers),
        "no flicker"
    );

    publish_summary(&mut harness, b"{}", Some(ServerAnswer::Approved));
    publish_saved(&mut harness, None, Some(approval(b"{}")));
    harness.frame();

    assert_eq!(prompt(&harness), None);
    harness.frame();
    assert!(harness.commands().is_empty(), "nothing is submitted");
    assert_eq!(prompt(&harness), None);
}

#[test]
fn an_unrelated_publish_while_the_answer_is_unpublished_keeps_the_prompt() {
    let mut harness = asked(b"{}");
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();

    publish_unrelated_change(&mut harness.model);
    harness.frame();

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    let opens = crate::ui::store::ui::project_servers_opens;
    assert_eq!(harness.model.ui.borrow().select(opens), 1, "not reopened");
}

#[test]
fn a_failed_save_is_shown_in_the_prompt_and_the_answer_can_be_sent_again() {
    let mut harness = asked(b"{}");
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();
    let mut config = ConfigState::for_test_on(
        crate::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    );
    config.save_error = Some(Arc::new((
        crate::config::SettingKey::ProjectTrust,
        "Disk full".into(),
    )));
    let config = Arc::new(config);
    harness
        .model
        .update_published(|root| root.live_mut().set_config(config));

    let frame = harness.frame();

    assert!(frame.contains("Not saved: Disk full"), "{frame}");
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert!(matches!(
        harness.commands().as_slice(),
        [Action::SetSetting(Setting::ProjectServers(..))]
    ));
}

#[test]
fn escape_saves_nothing_and_the_next_session_asks_again() {
    let mut harness = asked(b"{}");

    harness.key(tuirealm::event::Key::Esc);

    assert!(harness.commands().is_empty());
    assert_eq!(prompt(&harness), None);
    harness.frame();
    assert_eq!(prompt(&harness), None, "not reopened by a frame");

    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
}

#[test]
fn an_unrelated_publish_does_not_reopen_a_closed_prompt() {
    let mut harness = asked(b"{}");
    harness.key(tuirealm::event::Key::Esc);
    harness.frame();
    assert_eq!(prompt(&harness), None);

    publish_unrelated_change(&mut harness.model);
    harness.frame();

    assert_eq!(prompt(&harness), None);
    let opens = crate::ui::store::ui::project_servers_opens;
    assert_eq!(
        harness.model.ui.borrow().select(opens),
        1,
        "the step did not run"
    );
}

#[test]
fn a_file_changed_between_prompt_and_answer_is_not_started_and_asks_again() {
    let mut harness = asked(b"old");
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::SetSetting(Setting::ProjectServers(_, d))] if d.hash == FileHash::of(b"old")),
        "the answer carries the hash shown: {sent:?}"
    );
    publish_saved(&mut harness, None, Some(approval(b"old")));
    harness.frame();
    harness.commands();

    // The fresh root read the file as it is now: another hash, so the saved answer is no answer.
    root_asking(&mut harness, Session::new(), b"new");
    harness.frame();

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert!(
        harness.commands().is_empty(),
        "nothing answers for the user"
    );
}

/// Publishes the root's `.mcp.json` again, as the Daemon does once an answer is saved.
fn publish_summary(harness: &mut UiHarness, file: &[u8], answer: Option<ServerAnswer>) {
    let published = ProjectServersSummary {
        answer,
        ..summary(file)
    };
    harness
        .model
        .update_published(|root| root.live_mut().set_project_servers(Arc::new(published)));
}

#[test]
fn a_new_unanswered_version_opens_the_prompt_again_after_escape() {
    let mut harness = asked(b"old");
    harness.key(tuirealm::event::Key::Esc);
    harness.frame();
    assert_eq!(prompt(&harness), None);

    publish_summary(&mut harness, b"new", None);
    harness.frame();

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert!(harness.commands().is_empty());
}

#[test]
fn an_approval_of_a_file_that_changed_meanwhile_asks_once_about_the_new_version() {
    let mut harness = asked(b"old");
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();

    publish_summary(&mut harness, b"new", None);
    publish_saved(&mut harness, None, Some(approval(b"old")));
    harness.frame();

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert!(harness.commands().is_empty(), "nothing was started");
    let opens = crate::ui::store::ui::project_servers_opens;
    assert_eq!(harness.model.ui.borrow().select(opens), 2);
}

#[test]
fn an_answer_another_client_gave_closes_the_question() {
    for answer in [ServerAnswer::Approved, ServerAnswer::Declined] {
        let mut harness = asked(b"{}");

        publish_summary(&mut harness, b"{}", Some(answer));
        harness.frame();

        assert_eq!(prompt(&harness), None, "{answer:?}");
        assert!(harness.commands().is_empty());
    }
}

#[test]
fn it_comes_after_the_trust_prompt_and_a_trust_answer_that_starts_a_session_asks_once() {
    let seatbelt = SandboxStatus::On(SandboxBackend::Seatbelt);
    let mut harness = harness(seatbelt);
    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::Trust));

    harness.key(tuirealm::event::Key::Enter);
    harness.commands();
    publish_saved(&mut harness, Some(DirectoryTrust::Trusted), None);
    harness.frame();
    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::SubmitComposer { text, .. }] if text == "/clear"),
        "{sent:?}"
    );
    assert_eq!(prompt(&harness), None, "the old root's question is moot");

    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert!(harness.commands().is_empty());
}

#[test]
fn escaping_the_trust_prompt_leaves_this_question() {
    let mut harness = harness(SandboxStatus::On(SandboxBackend::Seatbelt));
    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();

    harness.key(tuirealm::event::Key::Esc);

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    assert_eq!(harness.focus(), Some(Id::ProjectServers));
}

#[test]
fn after_dont_trust_the_fresh_session_has_no_summary_and_nothing_is_asked() {
    let mut harness = harness(SandboxStatus::On(SandboxBackend::Seatbelt));
    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();
    harness.key(tuirealm::event::Key::Down);
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();
    publish_saved(&mut harness, Some(DirectoryTrust::Untrusted), None);
    harness.frame();
    harness.commands();

    // An untrusted root is blocked in the Daemon, which sends no summary.
    harness.root(Session::default());
    harness.frame();

    assert_eq!(prompt(&harness), None);
}

#[test]
fn dont_trust_in_a_session_with_turns_closes_the_question_once_it_is_published() {
    let mut harness = not_trusted_with_turns();
    // The Agent blocks the folder once the answer is saved.
    harness
        .model
        .update_published(|root| root.live_mut().set_project_servers(None));
    harness.frame();
    assert_eq!(
        prompt(&harness),
        Some(PromptKind::Trust),
        "the answer is shown"
    );
    harness.key(tuirealm::event::Key::Esc);
    assert_eq!(prompt(&harness), None, "nothing is left to ask");
}

#[test]
fn dont_trust_that_was_not_saved_leaves_the_question() {
    let mut harness = not_trusted_with_turns();
    harness.key(tuirealm::event::Key::Esc);
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
}

/// A Session with turns that asks both questions, after "Don't trust" was sent for the first.
fn not_trusted_with_turns() -> UiHarness {
    let mut harness = harness(SandboxStatus::On(SandboxBackend::Seatbelt));
    let mut session = Session::new();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    root_asking(&mut harness, session, b"{}");
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::Trust));
    harness.key(tuirealm::event::Key::Down);
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    harness.frame();

    let sent = harness.commands();
    assert!(
        matches!(
            sent.as_slice(),
            [Action::SetSetting(Setting::ProjectTrust(
                _,
                DirectoryTrust::Untrusted
            ))]
        ),
        "{sent:?}"
    );
    assert_eq!(
        prompt(&harness),
        Some(PromptKind::Trust),
        "the answer is shown"
    );
    harness
}

#[test]
fn yolo_mode_still_asks_and_does_not_answer() {
    let mut harness = harness(SandboxStatus::Off);
    harness.model.agent.borrow_mut().set_yolo(true);
    root_asking(&mut harness, Session::new(), b"{}");
    harness.frame();
    let sent = harness.commands();
    assert!(
        sent.iter()
            .all(|action| matches!(action, Action::SetYolo(_))),
        "{sent:?}"
    );

    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));
    harness.frame();
    assert!(harness.commands().is_empty());
}

#[test]
fn a_second_enter_meant_for_an_approval_does_not_answer_the_prompt_behind_it() {
    use tuirealm::event::Key;
    let mut harness = asked(b"{}");
    harness.model.set_prompt_dwell(HELD_KEY_DWELL);
    harness.advance(HELD_KEY_DWELL);
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));

    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "test")]);
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::Approval));
    harness.advance(HELD_KEY_DWELL);
    harness.key(Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::ToolApproval { .. }]),
        "{sent:?}"
    );
    harness.clear_waiting(child);
    harness.frame();
    assert_eq!(prompt(&harness), Some(PromptKind::ProjectServers));

    harness.key(Key::Enter);
    let sent = harness.commands();
    assert!(sent.is_empty(), "{sent:?}");

    // Read again, it takes an answer.
    harness.frame();
    harness.advance(HELD_KEY_DWELL);
    harness.key(Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(
            sent.as_slice(),
            [Action::SetSetting(Setting::ProjectServers(..))]
        ),
        "{sent:?}"
    );
}
