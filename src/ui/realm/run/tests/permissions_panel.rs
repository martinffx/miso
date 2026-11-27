use super::*;
use crate::agent::types::apply_decider;

#[test]
fn a_question_over_an_open_permissions_panel_is_one_screen() {
    use crate::ui::store::screen::{Base, Keys, PromptKind};
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_permissions();

    present_question(&mut harness.model);

    let screen = harness.model.screen();
    assert_eq!(screen.base, Base::Permissions);
    assert_eq!(screen.prompt, Some(PromptKind::Question));
    assert_eq!(screen.keys, Keys::Prompt(PromptKind::Question));
    assert_eq!(harness.focus(), Some(Id::Question));
    let frame = harness.frame();
    assert!(frame.contains("── Question "), "{frame}");
}

/// Publishes a root Session whose Agent has loaded the default config.
fn root_with_config(harness: &mut UiHarness) {
    harness.root(Session::default());
    harness.model.update_published(|root| {
        root.live_mut()
            .set_config(std::sync::Arc::new(crate::config::ConfigState::for_test(
                Default::default(),
                std::path::Path::new("/cfg/miso.toml"),
            )));
    });
}

#[test]
fn config_opens_the_config_prompt_in_the_band() {
    use crate::ui::store::screen::{Base, Keys, PromptKind};
    let mut harness = UiHarness::new();
    root_with_config(&mut harness);

    harness.open_config();

    let screen = harness.model.screen();
    assert_eq!(screen.base, Base::Root);
    assert_eq!(screen.prompt, Some(PromptKind::Config));
    assert_eq!(screen.keys, Keys::Prompt(PromptKind::Config));
    assert_eq!(harness.focus(), Some(Id::Config));
    let frame = harness.frame();
    assert!(frame.contains("── Config "), "{frame}");
    assert!(frame.contains("theme: default"), "{frame}");
}

#[test]
fn a_question_pre_empts_the_config_prompt_and_it_returns_with_its_state() {
    use crate::ui::store::screen::{Keys, PromptKind};
    let mut harness = UiHarness::new();
    root_with_config(&mut harness);
    harness.open_config();
    // Move to the Model tab so the state to keep is visible.
    harness.key(tuirealm::event::Key::Right);

    present_question(&mut harness.model);

    assert_eq!(
        harness.model.screen().keys,
        Keys::Prompt(PromptKind::Question)
    );
    assert_eq!(harness.focus(), Some(Id::Question));
    assert!(harness.frame().contains("── Question "));

    harness.model.agent.borrow_mut().clear_prompts();
    harness.model.focus_keys(false);

    assert_eq!(
        harness.model.screen().keys,
        Keys::Prompt(PromptKind::Config)
    );
    assert_eq!(harness.focus(), Some(Id::Config));
    let frame = harness.frame();
    assert!(frame.contains("provider: openai"), "{frame}");
}

#[test]
fn an_approval_arriving_while_config_is_open_takes_the_band_and_config_returns_after_it() {
    use crate::ui::store::screen::{Keys, PromptKind};
    let mut harness = UiHarness::new();
    root_with_config(&mut harness);
    harness.open_config();
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Config));

    let root = harness.model.root().unwrap().id();
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "a call")]);
    harness.frame();

    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Approval));
    assert_eq!(
        harness.model.screen().keys,
        Keys::Prompt(PromptKind::Approval)
    );
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(root);
    harness.frame();
    assert_eq!(harness.model.screen().prompt, Some(PromptKind::Config));
    assert_eq!(harness.focus(), Some(Id::Config));
}

#[test]
fn escape_on_the_config_form_closes_the_prompt() {
    let mut harness = UiHarness::new();
    root_with_config(&mut harness);
    harness.open_config();
    harness.frame();

    harness.key(tuirealm::event::Key::Esc);

    assert!(harness.model.screen().prompt.is_none());
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!harness.frame().contains("── Config "));
}

#[test]
fn keys_batched_behind_a_closing_permissions_key_follow_it_into_the_composer() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_permissions();
    assert_eq!(harness.focus(), Some(Id::Permissions));

    // One event per tick: the Esc closes the panel and the keys behind it follow the keyboard.
    for code in [Key::Esc, Key::Char('d'), Key::Char('x')] {
        harness.key_with_modifiers(code, KeyModifiers::NONE);
    }

    assert!(!harness.model.permissions_open());
    assert_eq!(harness.model.composer_text(), "dx");
    assert_eq!(
        harness.commands(),
        vec![],
        "no rule is removed by keys that arrive after the panel closed"
    );
}

#[test]
fn a_permissions_key_that_sends_no_message_still_shows_on_screen() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *", "cargo *"]));
    harness.open_permissions();
    harness.model.draw();
    let before = harness.last_frame();

    harness.key(Key::Down);
    harness.model.draw();

    assert_ne!(
        harness.last_frame(),
        before,
        "the selection moved on screen"
    );
}

#[test]
fn an_esc_after_the_permissions_panel_closed_reaches_the_composer() {
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_permissions();
    harness.key(tuirealm::event::Key::Esc);
    assert!(!harness.model.permissions_open());

    // An Esc that arrives after the panel closed goes to the Composer.
    harness.key(tuirealm::event::Key::Esc);
    assert!(!harness.model.permissions_open());

    assert_eq!(harness.model.composer_text(), "");
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(harness.commands(), vec![]);
}

/// Thirty Session rules, `rule00` to `rule29`, with the selection moved to `rule29`.
fn permissions_at_the_last_of_thirty_rules() -> UiHarness {
    let mut harness = UiHarness::new();
    let rules: Vec<_> = (0..30).map(|n| format!("rule{n:02}")).collect();
    let rules: Vec<_> = rules.iter().map(String::as_str).collect();
    harness.root(session_with_rules(&rules));
    harness.open_permissions();
    for _ in 0..29 {
        harness.key(tuirealm::event::Key::Down);
    }
    harness
}

fn resize_terminal_height(harness: &mut UiHarness, height: u16) {
    harness.model.terminal.as_mut().unwrap().screen_height = Some(height);
}

#[test]
fn the_selected_permission_row_stays_visible_after_a_resize() {
    let mut harness = permissions_at_the_last_of_thirty_rules();
    assert!(harness.frame().contains("> rule29"));

    resize_terminal_height(&mut harness, 12);
    let frame = harness.frame();
    assert!(frame.contains("> rule29"), "{frame}");

    resize_terminal_height(&mut harness, 40);
    let frame = harness.frame();
    assert!(frame.contains("> rule29"), "{frame}");

    // Back up to the first rule at the smaller size: the view follows the selection upwards.
    resize_terminal_height(&mut harness, 12);
    for _ in 0..29 {
        harness.key(tuirealm::event::Key::Up);
    }
    let frame = harness.frame();
    assert!(frame.contains("> rule00"), "{frame}");
}

#[test]
fn a_redraw_does_not_reset_the_permissions_scroll() {
    let first_visible = |frame: &str| {
        frame
            .lines()
            .find_map(|row| row.find("rule").map(|at| row[at..at + 6].to_string()))
            .unwrap()
    };
    let mut harness = permissions_at_the_last_of_thirty_rules();
    let at_the_end = harness.frame();
    let top = first_visible(&at_the_end);
    assert_ne!(top, "rule00", "{at_the_end}");

    // Moving the selection up inside the window leaves the window where it is, however many
    // frames are drawn.
    for _ in 0..3 {
        harness.key(tuirealm::event::Key::Up);
    }
    for _ in 0..3 {
        let frame = harness.frame();
        assert!(frame.contains("> rule26"), "{frame}");
        assert_eq!(first_visible(&frame), top, "{frame}");
    }
}

#[test]
fn shrinking_then_growing_the_session_rules_does_not_move_the_permission_selection_back() {
    let mut harness = permissions_at_the_last_of_thirty_rules();
    let root = harness.root.unwrap();
    assert!(harness.frame().contains("> rule29"));

    let mut shrunk = session_with_rules(&["rule00", "rule01"]);
    shrunk.set_id_for_test(root);
    harness.model.publish(shrunk);
    let frame = harness.frame();
    assert!(frame.contains("> rule01"), "{frame}");

    let rules: Vec<_> = (0..30).map(|n| format!("rule{n:02}")).collect();
    let rules: Vec<_> = rules.iter().map(String::as_str).collect();
    let mut grown = session_with_rules(&rules);
    grown.set_id_for_test(root);
    harness.model.publish(grown);
    let frame = harness.frame();
    assert!(frame.contains("> rule01"), "{frame}");
    assert!(!frame.contains("> rule29"), "{frame}");
}

#[test]
fn control_modified_decision_keys_send_no_command() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, proposing_batch(item, &["cargo publish *"]));
    let shown = harness.frame();
    assert!(shown.contains("Approve"), "{shown}");

    for key in ['a', 'd', 'r', '1', '2'] {
        harness.key_with_modifiers(
            tuirealm::event::Key::Char(key),
            tuirealm::event::KeyModifiers::CONTROL,
        );
    }

    assert_eq!(harness.commands(), vec![]);
}

#[test]
fn a_prompt_arriving_mid_draft_takes_the_keys_and_sends_no_composer_text() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('x'));

    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "late call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.key(tuirealm::event::Key::Char('a'));
    harness.key(tuirealm::event::Key::Char('d'));
    harness.key(tuirealm::event::Key::Enter);

    assert_eq!(harness.model.composer_text(), "x");
    assert_eq!(harness.commands(), vec![]);
}

#[test]
fn remember_on_a_child_approval_is_one_command_scoped_to_the_child() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(proposing_batch(item, &["cargo publish *"]));

    let frame = harness.frame();
    // The rule wraps at the panel width, so look for its tail.
    assert!(frame.contains("publish *"), "{frame}");
    assert!(frame.contains("2. Run and always allow"), "{frame}");

    // Real key presses, routed to the focused prompt.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    // The rules are not in the command: the agent reads the call's own offer, and no separate
    // AddSessionShellRules is sent.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Remember { note: None },
            }),
        }]
    );
}

#[test]
fn rejected_command_approval_offers_no_remember() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let root = harness.root.unwrap();
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, proposing_batch(item, &[]));

    let frame = harness.frame();
    assert!(!frame.contains("always allow"), "{frame}");
    // With no rules offered, the second option is Deny, not a remembered approval.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    let [Command::SessionCommand { command, .. }] = sent.as_slice() else {
        panic!("expected one command, got {sent:?}");
    };
    assert_eq!(
        **command,
        Command::ToolApproval {
            tool_item_id: item,
            decision: Decision::Deny { note: None },
        }
    );
}

fn session_with_rules(rules: &[&str]) -> Session {
    let mut session = Session::default();
    let rules: Vec<_> = rules.iter().map(|text| permission_rule(text)).collect();
    apply_decider(&mut session, |s| s.add_shell_rules(&rules)).unwrap();
    session
}

fn harness_with_startup_rules() -> UiHarness {
    let fake = FakeClock::new();
    let mut harness = UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        fake.clock(),
        |mut opts| {
            opts.selection_metadata.permissions = PermissionsOverview {
                defaults: vec![permission_rule("ls *"), permission_rule("pwd")],
                config: vec![permission_rule("cargo test *")],
                config_path: std::path::PathBuf::from("/home/u/.config/miso/miso.toml"),
                read_roots: vec![std::path::PathBuf::from("/home/u/code/other-repo")],
            };
            opts
        },
    );
    harness.fake_clock = Some(fake);
    harness
}

#[test]
fn permissions_command_opens_the_panel_with_startup_sources() {
    let mut harness = harness_with_startup_rules();
    harness.root(session_with_rules(&["make *"]));

    harness.open_permissions();

    assert!(harness.model.permissions_open());
    assert_eq!(harness.focus(), Some(Id::Permissions));
    let frame = harness.frame();
    for shown in [
        "Session rules (editable)",
        "make *",
        "Config rules (read-only, from /home/u/.config/miso/miso.toml)",
        "cargo test *",
        "Default rules (read-only)",
        "ls *",
        "pwd",
    ] {
        assert!(frame.contains(shown), "{shown} missing from\n{frame}");
    }
    assert!(
        harness.commands().is_empty(),
        "opening the panel sends nothing beyond the submission"
    );
}

#[test]
fn panel_refreshes_on_root_snapshot() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(session_with_rules(&["make *"]));
    harness.open_permissions();
    assert!(harness.frame().contains("make *"));

    // The agent applies a change and reports the root Session again.
    let mut changed = session_with_rules(&["just build"]);
    changed.set_id_for_test(root);
    harness.model.publish(changed);
    let frame = harness.frame();
    assert!(frame.contains("just build"), "{frame}");
    assert!(!frame.contains("make *"), "{frame}");

    // A child's snapshot is not the root's rules and must not touch the panel.
    harness.child(root, session_with_rules(&[]));
    let frame = harness.frame();
    assert!(frame.contains("just build"), "{frame}");
}

#[test]
fn panel_add_and_remove_send_unscoped_root_commands() {
    let mut harness = harness_with_startup_rules();
    harness.root(session_with_rules(&["make *", "just build"]));
    harness.open_permissions();

    // Remove the second Session rule with real key presses.
    harness.key(tuirealm::event::Key::Down);
    harness.key(tuirealm::event::Key::Char('d'));
    assert_eq!(
        harness.commands(),
        vec![Command::RemoveSessionShellRule(permission_rule(
            "just build"
        ))]
    );

    // Add one: typed text is parsed in the panel, then sent unscoped to the root.
    harness.key(tuirealm::event::Key::Char('a'));
    for ch in "npm run *".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![Command::AddSessionShellRules(vec![permission_rule(
            "npm run *"
        )])]
    );
}

#[test]
fn escape_closes_the_panel_and_returns_focus_to_the_composer() {
    let mut harness = harness_with_startup_rules();
    harness.root(Session::default());
    harness.open_permissions();
    assert_eq!(harness.focus(), Some(Id::Permissions));

    harness.key(tuirealm::event::Key::Esc);

    assert!(!harness.model.permissions_open());
    assert!(
        harness.model.app.mounted(&Id::Permissions),
        "the panel stays mounted"
    );
    assert_eq!(harness.focus(), Some(Id::Composer));
    let frame = harness.frame();
    assert!(!frame.contains("Session rules (editable)"), "{frame}");
}

#[test]
fn an_approval_shows_over_the_permissions_panel_and_takes_its_keyboard() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(Session::default());
    harness.open_permissions();

    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(frame.contains("Approve"), "{frame}");
    assert!(frame.contains("Session rules (editable)"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");

    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Permissions));
    assert!(harness.frame().contains("Session rules (editable)"));
}

#[test]
fn a_prompt_arriving_mid_rule_entry_takes_the_keys_and_the_entry_survives() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(Session::default());
    harness.open_permissions();
    harness.key(tuirealm::event::Key::Char('a'));
    harness.key(tuirealm::event::Key::Char('x'));
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.key(tuirealm::event::Key::Char('z'));
    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Permissions));

    // The entry is as it was left: "x" plus what is typed now.
    harness.key(tuirealm::event::Key::Char('y'));
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![Command::AddSessionShellRules(vec![permission_rule("xy")])]
    );
}

#[test]
fn a_key_typed_through_over_the_permissions_page_is_dropped_not_given_to_the_rules() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(session_with_rules(&["make *"]));
    harness.open_permissions();
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    harness.key_with_modifiers(
        tuirealm::event::Key::Char('o'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    // 'd' removes the selected rule on the permissions page. Here it was meant for neither.
    harness.key(tuirealm::event::Key::Char('d'));

    assert_eq!(harness.commands(), vec![]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert_eq!(harness.model.composer_text(), "");
}

#[test]
fn a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());

    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn permissions_panel_is_available_while_streaming() {
    let mut harness = harness_with_startup_rules();
    harness.root(Session::default());
    harness.model.write_turn(TurnSummary::Streaming);
    harness.open_permissions();
    assert!(harness.model.permissions_open());
}
