use super::*;
use miso_core::types::apply_model;
use miso_ui_store::ui::picker_open;

#[test]
fn pure_ui_builtins_open_their_picker_at_once_and_send_nothing() {
    for (text, marker) in [
        ("/help", "? for help menu"),
        ("/theme", "Catppuccin Mocha theme"),
        ("/mode", "prompt mode"),
        ("/agents", "Reviewing Authentication"),
    ] {
        let (mut model, mut rx) = sink_model();
        // The published Session carries the model the Status Bar shows.
        model.update_published(|session| apply_model(session, "openai/gpt-5.5".parse().unwrap()));
        // `/agents` opens only when the root has a child to list.
        let child = viewport_child(&Session::default(), "Agent-A");
        model.update_published(|session| session.live_mut().put_child(child));
        // The Status Bar already shows some of these markers (the model name), so
        // "nothing opened" is a status area unchanged from before the submission.
        let closed = rendered_picker(&mut model);
        paste_text(&mut model, text);
        send_key(&mut model, tuirealm::event::Key::Enter);
        tick_picker(&mut model);

        assert!(rx.try_recv().is_err(), "{text}: no request is sent");
        assert!(frame_text(&mut model).contains(marker), "{text}");
        assert_ne!(
            rendered_picker(&mut model),
            closed,
            "{text}: a picker opened"
        );
        assert_eq!(model.composer_text(), "", "{text}: the draft is cleared");
        assert_eq!(
            model.turn_summary(),
            TurnSummary::Idle,
            "{text}: no stuck streaming status"
        );
    }
}

#[test]
fn a_typed_bare_slash_opens_the_command_picker_at_once_and_sends_nothing() {
    let (mut model, mut rx) = sink_model();
    let closed = rendered_picker(&mut model);

    model.submit(
        "/".into(),
        SubmissionSource::Composer {
            draft: "/".into(),
            kind: miso_ui_store::composer::DraftKind::Prompt,
            agent: None,
        },
    );
    tick_picker(&mut model);

    assert!(rx.try_recv().is_err(), "no request is sent");
    let rows = rendered_picker(&mut model);
    assert_ne!(rows, closed, "a picker opened");
    assert!(rows.join("\n").contains("/help"), "{rows:?}");
}

#[test]
fn permissions_opens_its_panel_at_once_and_sends_nothing() {
    let (mut model, mut rx) = sink_model();

    paste_text(&mut model, "/permissions");
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert!(model.permissions_open());
    assert!(rx.try_recv().is_err(), "no request is sent");
    assert_eq!(model.composer_text(), "");
}

#[test]
fn model_and_config_wait_for_the_agent_to_answer() {
    use miso_core::protocol::Outcome;
    for (text, outcome) in [
        ("/model", Outcome::Providers(Vec::new())),
        ("/config", Outcome::Config(Vec::new())),
    ] {
        let (mut model, mut rx) = sink_model();
        let id = submit_pasted(&mut model, &mut rx, text);
        assert_eq!(
            model.composer_text(),
            text,
            "{text}: draft stays until accepted"
        );

        accept(&mut model, &rx, id, outcome);

        assert_eq!(
            model.composer_text(),
            "",
            "{text}: accepted draft is cleared"
        );
    }
}

/// `/model` with a populated models.dev cache: the Model Picker lists the whole OpenRouter
/// catalog, scrolling reaches past the rows that fit, and Enter sends the row the frame showed.
#[test]
fn a_typed_model_lists_the_whole_catalog_scrolls_and_sends_the_choice() {
    use miso_core::config::{ModelNames, ProviderId};
    use miso_core::protocol::{Outcome, ProviderStatus};
    use std::collections::BTreeMap;
    use tuirealm::event::Key;

    let names = (0..384).map(|n| format!("vendor/model-{n:03}")).collect();
    let mut harness = UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        FakeClock::new().clock(),
        |mut opts| {
            opts.selection_metadata.model_names =
                ModelNames::new(BTreeMap::from([("openrouter".to_string(), names)]));
            opts
        },
    );
    harness.root(Session::default());

    // The user types `/model`; the Agent answers with OpenRouter ready.
    harness.model.submit_composer("/model".into());
    let submission_id = match harness.commands().as_slice() {
        [Action::SubmitComposer { submission_id, .. }] => *submission_id,
        sent => panic!("Enter sends a submission, got {sent:?}"),
    };
    harness.model.accept_submission(
        &harness.commands_rx,
        submission_id,
        Outcome::Providers(vec![ProviderStatus {
            kind: ProviderId::new("openrouter").unwrap(),
            status: CredentialStatus::Available,
            current: true,
        }]),
    );
    harness.tick();

    // The picker opens on the model in force, then the catalog's first rows.
    let top = harness.frame();
    assert!(
        top.contains("> openrouter/deepseek/deepseek-v4.1-flash-1214"),
        "{top}"
    );
    assert!(top.contains("openrouter/vendor/model-000"), "{top}");
    assert!(
        !top.contains("model-383"),
        "the catalog is longer than the screen:\n{top}"
    );

    // Up from the first row wraps to the last: the whole catalog reached the picker.
    harness.key(Key::Up);
    assert!(harness.frame().contains("> openrouter/vendor/model-383"));

    // Up past the rows that fit scrolls the head of the list off the frame.
    for _ in 0..20 {
        harness.key(Key::Up);
    }
    let scrolled = harness.frame();
    assert!(
        !scrolled.contains("model-000") && !scrolled.contains("model-383"),
        "{scrolled}"
    );

    // Enter sends the row the frame shows, and closes the picker.
    harness.key(Key::Enter);
    let model = match harness.commands().as_slice() {
        [Action::SetModel(model)] => model.clone(),
        sent => panic!("Enter on a model row sends one SetModel, got {sent:?}"),
    };
    assert!(
        scrolled.contains(&format!("> {model}")),
        "the row the frame showed:\n{scrolled}"
    );
    assert!(!harness.frame().contains("Esc to close"));
}

mod mcp {
    use super::super::session_fixtures::streaming_root;
    use super::super::*;
    use miso_core::types::{McpServerState, McpState, McpStatus};
    use std::time::Duration;
    use tuirealm::event::Key;

    fn connecting() -> std::sync::Arc<McpState> {
        std::sync::Arc::new(McpState {
            servers: vec![McpServerState::new("docs", McpStatus::Connecting)],
            problems: Vec::new(),
        })
    }

    /// A root with its config and one server that is still connecting.
    fn harness(root: Session) -> UiHarness {
        let mut harness = UiHarness::with_terminal(FakeTerminal {
            screen_height: Some(30),
            ..Default::default()
        });
        harness.root(root);
        harness.model.update_published(|root| {
            root.live_mut().set_mcp(connecting());
            root.live_mut().set_config(std::sync::Arc::new(
                miso_core::config::ConfigState::for_test_on(
                    miso_core::config::Config::on_openai().model,
                    Default::default(),
                    std::path::Path::new("/cfg/miso.toml"),
                ),
            ));
        });
        harness.frame();
        harness
    }

    fn tap(harness: &mut UiHarness, key: Key) {
        harness.advance(Duration::from_secs(1));
        harness.key(key);
        harness.frame();
    }

    fn open_mcp(harness: &mut UiHarness) {
        harness.model.submit_composer("/mcp".into());
        let sent = harness.commands();
        assert!(sent.is_empty(), "expected no command, got {sent:?}");
    }

    #[test]
    fn mcp_opens_the_tab_at_once_while_servers_connect_and_during_a_turn() {
        for (when, root) in [
            ("connecting", Session::default()),
            ("in a turn", streaming_root()),
        ] {
            let mut harness = harness(root);
            open_mcp(&mut harness);

            assert_eq!(harness.focus(), Some(Id::Config), "{when}");
            let frame = harness.frame();
            assert!(frame.contains("── Config "), "{when}: {frame}");
            assert!(frame.contains("docs"), "{when}: {frame}");
            assert!(!frame.contains("theme: default"), "{when}: {frame}");
        }
    }

    #[test]
    fn config_opens_on_the_first_tab_after_mcp_was_used() {
        let mut harness = harness(Session::default());
        open_mcp(&mut harness);
        tap(&mut harness, Key::Esc);
        assert_ne!(harness.focus(), Some(Id::Config));

        harness.open_config();

        let frame = harness.frame();
        assert!(frame.contains("theme: default"), "{frame}");
        assert!(!frame.contains("docs"), "{frame}");
    }

    #[test]
    fn mcp_over_an_open_config_moves_to_the_tab_and_drops_an_open_editor() {
        let mut harness = harness(Session::default());
        harness.open_config();
        harness.frame();
        // General: the first row is the theme list; open the editor of the number row after it.
        tap(&mut harness, Key::Down);
        let frame = harness.frame();
        tap(&mut harness, Key::Enter);
        tap(&mut harness, Key::Char('7'));
        let edited = harness.frame();
        let row = frame.lines().find(|row| row.contains("max agents: "));
        let number = row.and_then(|row| row.trim().rsplit(' ').next()).unwrap();
        let typed = format!("max agents: {number}7");
        assert!(!frame.contains(&typed), "{frame}");
        assert!(edited.contains(&typed), "the editor is open: {edited}");

        open_mcp(&mut harness);

        let frame = harness.frame();
        assert!(frame.contains("docs"), "{frame}");
        assert!(!frame.contains("max agents"), "{frame}");
        // Back to the list, not into a leftover view: Esc closes the prompt.
        tap(&mut harness, Key::Esc);
        assert_ne!(harness.focus(), Some(Id::Config));
    }

    #[test]
    fn mcp_opens_in_a_subagents_view_as_config_does() {
        use super::super::session_fixtures::viewport_child;
        let root = Session::new();
        let root_id = root.id();
        let mut harness = harness(root.clone());
        harness.child(root_id, viewport_child(&root, "Reviewer"));
        harness.inspect_first_agent();
        harness.frame();

        open_mcp(&mut harness);

        assert_eq!(harness.focus(), Some(Id::Config));
        assert!(harness.model.screen().viewed().is_some());
        assert!(harness.frame().contains("docs"));
    }
}

/// Typed key by key, `/plan` opens the Command Picker, which the space after it closes: the task
/// is then written and sent as any other draft.
#[test]
fn a_typed_plan_task_switches_the_mode_sends_the_task_and_is_recalled_whole() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    type_keys(&mut harness, "/plan add @");
    assert_eq!(
        harness.model.ui.borrow().select(picker_open),
        Some(PickerKind::Files)
    );
    harness.key(Key::Esc);
    paste_text(&mut harness.model, "src/lib.rs");
    assert_eq!(harness.model.composer_text(), "/plan add @src/lib.rs");
    harness.key_with_modifiers(Key::Enter, KeyModifiers::SHIFT);
    for ch in "then test it".chars() {
        harness.key(Key::Char(ch));
    }
    assert!(
        harness.commands().is_empty(),
        "nothing is sent while typing"
    );

    harness.key(Key::Enter);

    let sent = harness.commands();
    let [
        Action::SetMode(mode),
        Action::SubmitComposer {
            submission_id,
            text,
        },
    ] = sent.as_slice()
    else {
        panic!("expected the Mode then the task, got {sent:?}");
    };
    assert_eq!(mode, "plan");
    assert_eq!(text, "add @src/lib.rs\nthen test it");

    let submission_id = *submission_id;
    harness.model.accept_submission(
        &harness.commands_rx,
        submission_id,
        miso_core::protocol::Outcome::UserTurn,
    );
    assert_eq!(harness.model.composer_text(), "");
    harness.key(Key::Up);
    assert_eq!(
        harness.model.composer_text(),
        "/plan add @src/lib.rs\nthen test it"
    );
}

#[test]
fn one_enter_sends_a_typed_plan_task_in_plan_mode() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    type_keys(&mut harness, "/plan add a cache");

    harness.key(tuirealm::event::Key::Enter);

    assert_plan_task_sent(&mut harness, "add a cache");
}

#[test]
fn a_plan_task_that_a_skill_description_mentions_is_sent_as_the_task() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join(".agents/skills/roadmap");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: roadmap\ndescription: Use to plan work\n---\nBody",
    )
    .unwrap();
    let skills = std::sync::Arc::new(miso_core::skills::SkillCatalog::discover(
        None,
        root.path(),
        None,
        &miso_core::config::ToolLimits::default(),
    ));
    let clock = FakeClock::new();
    let terminal = FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    };
    let mut harness = UiHarness::build_with(terminal, clock.clock(), |mut opts| {
        opts.selection_metadata.skills = skills;
        opts
    });
    harness.root(Session::default());
    type_keys(&mut harness, "/plan work");

    harness.key(tuirealm::event::Key::Enter);

    assert_plan_task_sent(&mut harness, "work");
}

/// The Agent accepts the task, then rejects its File Reference: the task comes back without
/// `/plan`, the Mode stays Plan and History keeps the whole text.
#[test]
fn a_plan_task_with_a_rejected_file_reference_comes_back_as_the_task() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    type_keys(&mut harness, "/plan read @");
    harness.key(Key::Esc);
    paste_text(&mut harness.model, "nope");
    harness.key(Key::Enter);
    let submission_id = assert_plan_task_sent(&mut harness, "read @nope");
    harness.model.accept_submission(
        &harness.commands_rx,
        submission_id,
        miso_core::protocol::Outcome::UserTurn,
    );

    harness
        .model
        .restores(&mut harness.commands_rx, "read @nope");

    assert_eq!(harness.model.composer_text(), "read @nope");
    harness.key(Key::Up);
    assert_eq!(harness.model.composer_text(), "/plan read @nope");
}

fn type_keys(harness: &mut UiHarness, text: &str) {
    for ch in text.chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
}

/// Asserts that the Mode and then `task` were sent; the submission's id.
fn assert_plan_task_sent(harness: &mut UiHarness, task: &str) -> uuid::Uuid {
    let sent = harness.commands();
    let [
        Action::SetMode(mode),
        Action::SubmitComposer {
            submission_id,
            text,
        },
    ] = sent.as_slice()
    else {
        panic!("expected the Mode then the task, got {sent:?}");
    };
    assert_eq!((mode.as_str(), text.as_str()), ("plan", task));
    *submission_id
}

#[test]
fn leader_p_switches_to_plan_mode_and_leaves_the_draft() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    for ch in "half a thought".chars() {
        harness.key(Key::Char(ch));
    }

    harness.key_with_modifiers(Key::Char('x'), KeyModifiers::CONTROL);
    harness.key(Key::Char('p'));

    assert_eq!(harness.commands(), [Action::SetMode("plan".into())]);
    assert_eq!(harness.model.composer_text(), "half a thought");
}
