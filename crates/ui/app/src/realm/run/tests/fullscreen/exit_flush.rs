//! `flush_on_exit`: what quitting prints ahead of the exit summary.

use super::super::child_inspector::key_in_view;
use super::*;
use miso_client::Catalogs;
use miso_core::config::{Config, ConfigState, LoadedConfig, SavedDefaults};
use miso_ui_store::agent::remote::Reloaded;
use std::sync::Arc;

fn publish_flush(harness: &mut UiHarness, flush_on_exit: bool) {
    let mut state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg"));
    state.saved = Arc::new(SavedDefaults {
        flush_on_exit,
        ..(*state.saved).clone()
    });
    harness.model.update_published(|session| {
        session.live_mut().set_config(Arc::new(state));
    });
    harness.frame();
}

fn printed(harness: &mut UiHarness) -> Vec<String> {
    harness
        .model
        .exit_transcript()
        .iter()
        .map(|row| row.to_string().trim_end().to_owned())
        .collect()
}

/// The printed rows that are numbered lines of `prefix`, without their gutter.
fn lines_of<'a>(rows: &'a [String], prefix: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|row| row.find(prefix).map(|at| &row[at..]))
        .collect()
}

#[test]
fn every_line_prints_once_and_in_order_under_the_banner() {
    let mut harness = long_root(20);
    publish_flush(&mut harness, true);
    // A view held at the top has not shown the end of it.
    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageUp);
    }
    says(&mut harness, "arrived while held");

    let rows = printed(&mut harness);

    let expected: Vec<String> = (1..=40).map(|line| format!("line {line}")).collect();
    assert_eq!(lines_of(&rows, "line "), expected, "{rows:#?}");
    let at = |needle: &str| {
        let found: Vec<usize> = (0..rows.len())
            .filter(|&at| rows[at].contains(needle))
            .collect();
        assert_eq!(found.len(), 1, "{needle}: {rows:#?}");
        found[0]
    };
    assert!(at("version: ") < at("line 40"));
    assert!(at("line 40") < at("arrived while held"));
    assert_eq!(at("arrived while held"), rows.len() - 1);
}

#[test]
fn the_setting_is_read_at_quit_and_is_off_until_published() {
    let mut harness = long_root(20);
    assert_eq!(printed(&mut harness), Vec::<String>::new());

    publish_flush(&mut harness, true);
    assert!(!printed(&mut harness).is_empty());

    publish_flush(&mut harness, false);
    assert_eq!(printed(&mut harness), Vec::<String>::new());
}

#[test]
fn scrollback_mode_ignores_it() {
    let mut harness = super::harness(DisplayMode::Scrollback, 20);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn("answer", TurnStatus::Finalized));
    harness.root(root);
    publish_flush(&mut harness, true);

    assert_eq!(printed(&mut harness), Vec::<String>::new());
}

#[test]
fn the_root_prints_at_the_width_and_verbosity_of_the_quit() {
    let mut harness = long_root(20);
    publish_flush(&mut harness, true);
    says(&mut harness, &"wide ".repeat(30));
    harness.model.update_published(|session| {
        session.turns_mut_for_test().push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem::fixture(
                "bash",
                "pnpm test",
                ToolItemStatus::Completed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "the tool detail".to_owned(),
                )),
            ))],
        ));
    });
    harness.frame();
    let normal = printed(&mut harness).join("\n");
    assert!(!normal.contains("the tool detail"), "{normal}");
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    let wide = printed(&mut harness);
    assert!(wide.join("\n").contains("the tool detail"), "{wide:#?}");

    harness.model.terminal.as_mut().unwrap().width = 40;
    let narrow = printed(&mut harness);

    assert!(narrow.len() > wide.len(), "{narrow:#?}");
}

#[test]
fn the_root_prints_while_a_subagent_is_viewed() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    publish_flush(&mut harness, true);
    assert!(harness.frame().contains("child line 40"));

    let rows = printed(&mut harness).join("\n");

    assert!(rows.contains("⏺ line 1\n"), "{rows}");
    assert!(rows.ends_with("  line 40"), "{rows}");
    assert!(!rows.contains("child line"), "{rows}");
}

#[test]
fn the_printed_transcript_is_formatted() {
    let mut harness = fullscreen(20);
    harness.root(Session::new());
    publish_flush(&mut harness, true);
    says(&mut harness, "## Done\n\n**bold** and `code`");

    let rows = printed(&mut harness);

    assert_eq!(
        rows[rows.len() - 3..],
        ["⏺ ## Done", "", "  bold and code"],
        "{rows:#?}"
    );
}

#[test]
fn quitting_from_a_child_prints_the_groups_and_calls_opened_in_main() {
    let mut harness = verbosity::with_read();
    publish_flush(&mut harness, true);
    verbosity::click(&mut harness, "1 tool called");
    let opened = verbosity::click(&mut harness, "read(a.rs)");
    assert!(opened.contains("hidden needle"), "{opened}");

    let root = harness.sessions[&harness.root.unwrap()].clone();
    let mut child = viewport_child(&root, "Reviewer");
    child
        .turns_mut_for_test()
        .push(assistant_turn("child answer", TurnStatus::Finalized));
    harness.child(root.id(), child);
    harness.inspect_first_agent();
    assert!(harness.frame().contains("child answer"));

    let rows = printed(&mut harness).join("\n");
    assert!(!rows.contains("1 tool called"), "{rows}");
    assert_once_in_order(&rows, &["read(a.rs)", "hidden needle"]);
    assert!(!rows.contains("child answer"), "{rows}");
}

#[test]
fn a_session_with_no_turns_prints_nothing() {
    let mut harness = fullscreen(20);
    harness.root(Session::new());
    publish_flush(&mut harness, true);

    assert_eq!(printed(&mut harness), Vec::<String>::new());
}

#[test]
fn a_reload_leaves_the_printed_banner_as_it_was_at_launch() {
    let mut harness = long_root(20);
    publish_flush(&mut harness, true);
    let launched = printed(&mut harness);
    harness.model.apply_reload(Reloaded {
        catalogs: Catalogs::default(),
        config: LoadedConfig {
            config: Config {
                theme: "dracula".into(),
                ..Config::default()
            },
            saved: (*ConfigState::for_test(Default::default(), "/cfg".as_ref()).saved).clone(),
            env_locks: Default::default(),
            warnings: Vec::new(),
        },
        model_names: Default::default(),
    });
    publish_flush(&mut harness, true);

    let rows = printed(&mut harness);

    assert_eq!(rows, launched);
}
