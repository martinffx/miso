//! The Trust Prompt in the running UI: when it opens, what an answer does, and how it shares
//! the band with an approval.

use super::*;
use miso_client::{OpenParams, OpenStart, SandboxBackend, SandboxStatus, Snapshot};
use miso_core::config::{ConfigState, DirectoryTrust, TrustKey};
use miso_ui_store::agent::AgentStore;
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::screen::PromptKind;
use miso_ui_views::HELD_KEY_DWELL;
use std::path::Path;

const ROOT: &str = "/work";
const HOME: &str = "/home/me";

fn seatbelt() -> SandboxStatus {
    SandboxStatus::On(SandboxBackend::Seatbelt)
}

/// A Runtime whose Session carries a config with `projects`, started in `root` with `sandbox`.
fn started(
    root: &str,
    sandbox: SandboxStatus,
    projects: &[(&str, DirectoryTrust)],
) -> Runtime<FakeTerminal> {
    let mut config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    );
    let mut saved = (*config.saved).clone();
    for (key, trust) in projects {
        saved
            .projects
            .insert(TrustKey::new(Path::new(key)).unwrap(), *trust);
    }
    config.saved = Arc::new(saved);
    let mut session = Session::default();
    session.live_mut().set_config(Arc::new(config));
    let open = OpenParams {
        start: OpenStart::New,
        cwd: PathBuf::from(root),
        env: Default::default(),
    };
    let snapshot = Snapshot {
        seq: 0,
        session,
        live: Vec::new(),
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    };
    let mut opts =
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.agent = AgentStore::remote(Box::new(FakeConnection::default()), open, snapshot);
    opts.selection_metadata.sandbox = sandbox;
    opts.selection_metadata.workspace_root = PathBuf::from(root);
    opts.selection_metadata.home = Some(PathBuf::from(HOME));
    Runtime::new_test_over(opts).unwrap()
}

/// A harness whose folder is `ROOT`, with `sandbox`, and the Trust Prompt in front when it asks.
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
    harness.model.focus_keys(false);
    harness
}

#[test]
fn it_opens_at_startup_only_for_an_undecided_folder_with_an_active_sandbox() {
    let bwrap = SandboxStatus::On(SandboxBackend::Bubblewrap);
    let unavailable = SandboxStatus::Unavailable("no bwrap".into());
    let table = [
        (ROOT, seatbelt(), vec![], true),
        (ROOT, bwrap, vec![], true),
        (ROOT, SandboxStatus::Off, vec![], false),
        (ROOT, unavailable, vec![], false),
        (
            ROOT,
            seatbelt(),
            vec![(ROOT, DirectoryTrust::Trusted)],
            false,
        ),
        (
            ROOT,
            seatbelt(),
            vec![(ROOT, DirectoryTrust::Untrusted)],
            false,
        ),
        (HOME, seatbelt(), vec![], false),
        ("/home", seatbelt(), vec![], false),
        ("/", seatbelt(), vec![], false),
        // A hand-edited `trusted` for HOME is ignored.
        (
            HOME,
            seatbelt(),
            vec![(HOME, DirectoryTrust::Trusted)],
            false,
        ),
    ];
    for (root, sandbox, projects, opens) in table {
        let runtime = started(root, sandbox.clone(), &projects);
        let expected = opens.then_some(PromptKind::Trust);
        assert_eq!(
            runtime.screen().prompt,
            expected,
            "{root} {sandbox:?} {projects:?}"
        );
    }
}

#[test]
fn the_banner_explains_an_untrustable_root_only_while_a_sandbox_is_active() {
    for (root, sandbox, says) in [
        (HOME, seatbelt(), true),
        ("/", seatbelt(), true),
        (HOME, SandboxStatus::Off, false),
        (ROOT, seatbelt(), false),
    ] {
        let mut runtime = started(root, sandbox.clone(), &[]);
        runtime.insert_startup_banner_once();
        let text = line_texts(&runtime.exit_rows());
        let note = "Home directory (and its parents) is never trusted";
        assert_eq!(
            text.iter().any(|line| line.contains(note)),
            says,
            "{root} {sandbox:?}"
        );
    }
}

/// As `publish_trust`, without letting the UI observe it yet.
fn publish_trust_unsynced(harness: &mut UiHarness, trust: DirectoryTrust) {
    let config = trusted_config(trust);
    harness
        .model
        .update_published_unsynced(|root| root.live_mut().set_config(config));
}

/// The root Session as the Agent publishes it once the save finished: its config holds `projects`.
fn publish_trust(harness: &mut UiHarness, trust: DirectoryTrust) {
    let config = trusted_config(trust);
    harness
        .model
        .update_published(|root| root.live_mut().set_config(config));
}

/// A config whose `projects` holds `trust` for `ROOT`.
fn trusted_config(trust: DirectoryTrust) -> Arc<ConfigState> {
    let mut config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    );
    let mut saved = (*config.saved).clone();
    saved
        .projects
        .insert(TrustKey::new(Path::new(ROOT)).unwrap(), trust);
    config.saved = Arc::new(saved);
    Arc::new(config)
}

#[test]
fn an_answer_in_a_session_with_no_turns_starts_the_fresh_session_once_the_save_is_published() {
    let mut harness = harness(seatbelt());
    assert_eq!(harness.focus(), Some(Id::Trust));
    let frame = harness.frame();
    assert!(frame.contains("Trust this folder?"), "{frame}");
    assert!(frame.contains(ROOT), "{frame}");

    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    let [Action::SetSetting(setting)] = sent.as_slice() else {
        panic!("expected only the Setting, got {sent:?}");
    };
    assert_eq!(
        *setting,
        miso_core::config::Setting::ProjectTrust(
            TrustKey::new(Path::new(ROOT)).unwrap(),
            DirectoryTrust::Trusted
        )
    );
    // The save is not published yet: a fresh root now would read the old config.
    harness.frame();
    assert!(harness.commands().is_empty(), "/clear waits for the save");
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));

    publish_trust(&mut harness, DirectoryTrust::Trusted);
    harness.frame();

    let sent = harness.commands();
    let [Action::SubmitComposer { text, .. }] = sent.as_slice() else {
        panic!("expected /clear, got {sent:?}");
    };
    assert_eq!(text, "/clear");
    assert_eq!(harness.model.screen().prompt, None);
    assert_eq!(harness.focus(), Some(Id::Composer));

    // Idempotent: a later frame does not clear again.
    harness.frame();
    assert!(harness.commands().is_empty());
}

#[test]
fn an_answer_at_launch_probes_git_once_for_the_fresh_session() {
    let mut harness = harness(seatbelt());
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();
    publish_trust(&mut harness, DirectoryTrust::Trusted);
    harness.frame();
    let sent = harness.commands();
    let [Action::SubmitComposer { submission_id, .. }] = sent.as_slice() else {
        panic!("expected /clear, got {sent:?}");
    };
    assert!(git_probes(&harness.model).is_empty());

    let fresh = Session::default();
    harness.commands_rx.reply_to_submission(
        *submission_id,
        miso_ui_store::test_support::accepted(miso_core::protocol::Outcome::NewSession {
            session_id: Some(fresh.id()),
        }),
    );
    let publisher = harness.model.publisher.as_mut().unwrap();
    publisher
        .live
        .edit_for_test(|current| *current.live_mut() = Default::default());
    publisher.publish(&fresh);
    harness.frame();

    let probes = git_probes(&harness.model);
    assert_eq!(probes.len(), 1, "{probes:?}");
    assert!(
        matches!(&probes[0].call, miso_client::ClientCall::Git(git)
            if git.session_id == fresh.id()),
        "{probes:?}"
    );
}

/// The Session as published after a failed save of `key`.
fn publish_save_error(harness: &mut UiHarness, key: miso_core::config::SettingKey, message: &str) {
    let mut config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    );
    config.save_error = Some(Arc::new((key, message.into())));
    let config = Arc::new(config);
    harness
        .model
        .update_published(|root| root.live_mut().set_config(config));
}

#[test]
fn a_failed_save_says_not_saved_while_awaiting_the_publish_and_keeps_the_prompt() {
    let mut harness = harness(seatbelt());
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();

    publish_save_error(
        &mut harness,
        miso_core::config::SettingKey::ProjectTrust,
        "Permission denied",
    );
    let frame = harness.frame();

    assert!(frame.contains("Not saved: Permission denied"), "{frame}");
    assert!(harness.commands().is_empty(), "no /clear after a failure");
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));
}

#[test]
fn closing_the_prompt_while_the_save_is_unpublished_cancels_the_fresh_session() {
    let mut harness = harness(seatbelt());
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    harness.commands();

    harness.key(tuirealm::event::Key::Esc);
    publish_trust(&mut harness, DirectoryTrust::Trusted);
    harness.frame();

    assert!(harness.commands().is_empty());
}

#[test]
fn an_answer_in_a_session_with_turns_saves_it_and_says_it_applies_next_session() {
    let mut harness = harness(seatbelt());
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    harness.root(session);
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::SetSetting(_)]),
        "no new Session: {sent:?}"
    );
    let frame = harness.frame();
    assert!(frame.contains("Saved."), "{frame}");
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));
}

#[test]
fn escape_closes_the_prompt_and_saves_nothing() {
    let mut harness = harness(seatbelt());
    harness.frame();

    harness.key(tuirealm::event::Key::Esc);

    assert!(harness.commands().is_empty());
    assert_eq!(harness.model.screen().prompt, None);
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn slash_trust_opens_the_prompt_and_sends_nothing() {
    let mut harness = UiHarness::new();

    harness.model.submit_composer("/trust".into());

    assert!(harness.commands().is_empty());
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));
    let frame = harness.frame();
    assert!(frame.contains("Trust this folder?"), "{frame}");
    // The default startup has no Sandbox.
    assert!(
        frame.contains("No sandbox is active, so it has no effect on shell commands yet."),
        "{frame}"
    );
}

#[test]
fn a_waiting_approval_takes_the_band_and_the_trust_prompt_returns_after_it() {
    let mut harness = harness(seatbelt());
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Trust));

    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "a call")]);
    harness.frame();

    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Approval));
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(root);
    harness.frame();
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));
    assert_eq!(harness.focus(), Some(Id::Trust));
}

#[test]
fn a_second_enter_meant_for_an_approval_does_not_answer_the_prompt_behind_it() {
    use tuirealm::event::Key;
    let mut harness = harness(seatbelt());
    harness.root(Session::new());
    harness.frame();
    harness.model.set_prompt_dwell(HELD_KEY_DWELL);
    harness.advance(HELD_KEY_DWELL);
    harness.frame();
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));

    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "test")]);
    harness.frame();
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Approval));
    harness.advance(HELD_KEY_DWELL);
    harness.key(Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::ToolApproval { .. }]),
        "{sent:?}"
    );
    harness.clear_waiting(child);
    harness.frame();
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Trust));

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
            [Action::SetSetting(
                miso_core::config::Setting::ProjectTrust(..)
            )]
        ),
        "{sent:?}"
    );
}

/// The fresh Session the Trust answer starts is a frame effect, not a submission the user made: a
/// Daemon the user stopped takes none of it, and is never woken for it. The save's config update
/// and the stop notice can reach one drain together.
#[test]
fn a_trust_answer_never_wakes_a_stopped_daemon() {
    let mut harness = harness(seatbelt());
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Trust));
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(sent.as_slice(), [Action::SetSetting(..)]),
        "{sent:?}"
    );
    // The save's config and the stop notice reach one drain: the prompt's root shows the answer,
    // and the store is stopped.
    let wire = harness.model.publisher.as_ref().unwrap().wire.clone();
    publish_trust_unsynced(&mut harness, DirectoryTrust::Trusted);
    wire.arrive(miso_client::Inbound::Message(
        miso_client::ServerMessage::DaemonStopped,
    ));
    harness.model.observe_sent();
    assert!(harness.model.agent.borrow().is_stopped());
    harness.frame();

    // The prompt is closed by the save; the effect's /clear never goes out and wakes no Daemon.
    assert!(harness.model.agent.borrow().is_stopped());
    assert!(harness.commands().is_empty(), "no /clear while stopped");
    assert!(
        wire.woken().is_empty(),
        "a frame effect never wakes a Daemon"
    );
    assert!(wire.reopened().is_empty(), "and it never reconnects");
}
