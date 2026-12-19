use super::*;
use crate::agent::types::apply_model;

#[test]
fn pure_ui_builtins_open_their_picker_at_once_and_send_nothing() {
    for (text, marker) in [
        ("/help", "? for help menu"),
        ("/model", "openai/gpt-5.5"),
        ("/theme", "Catppuccin Mocha theme"),
        ("/mode", "prompt mode"),
        ("/agents", "Reviewing Authentication"),
    ] {
        let (mut model, mut rx) = sink_model();
        // The published Session carries the model the Status Bar and the picker show.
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
            kind: crate::ui::store::composer::DraftKind::Prompt,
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
fn provider_and_config_wait_for_the_agent_to_answer() {
    use crate::agent::protocol::Outcome;
    for (text, outcome) in [
        ("/provider", Outcome::Providers(Vec::new())),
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

mod mcp {
    use super::super::session_fixtures::streaming_root;
    use super::super::*;
    use crate::agent::types::{McpServerState, McpState, McpStatus};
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
                crate::config::ConfigState::for_test_on(
                    crate::config::Config::on_openai().model,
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
