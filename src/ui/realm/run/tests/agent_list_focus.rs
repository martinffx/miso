//! The Agent List with the keys: how Down enters it, what Up, Down, Enter, typing and Esc do in it,
//! and what takes the keys from it or leaves it without them.

use super::*;
use crate::agent::types::{RunOutcome, apply_decider};
use crate::ui::store::screen::{Keys, PromptKind};
use tuirealm::event::Key;

const HINT: &str = "↑/↓ to select";

/// A 24-row terminal, a root and one running Subagent per name.
fn with_agents(names: &[&str]) -> (UiHarness, uuid::Uuid, Vec<uuid::Uuid>) {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let ids = names
        .iter()
        .map(|name| harness.child(root_id, viewport_child(&root, name)))
        .collect();
    (harness, root_id, ids)
}

fn keys(harness: &UiHarness) -> Keys {
    harness.model.screen().keys
}

/// The frame after the keys, as text.
fn frame_after(harness: &mut UiHarness, codes: &[Key]) -> String {
    for code in codes {
        harness.key(*code);
    }
    harness.frame()
}

#[test]
fn down_from_an_empty_composer_enters_the_list_at_the_viewed_agent() {
    let (mut harness, ..) = with_agents(&["Alpha", "Beta"]);
    let before = harness.frame();
    assert!(before.contains("● main"), "{before}");
    assert!(!before.contains(HINT) && !before.contains('❯'), "{before}");

    let frame = frame_after(&mut harness, &[Key::Down]);

    assert_eq!(keys(&harness), Keys::AgentList);
    assert!(frame.contains("❯ main"), "the cursor is on main:\n{frame}");
    assert!(frame.contains(HINT), "{frame}");
    assert!(
        !frame.contains("Message @"),
        "the view did not move:\n{frame}"
    );
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(harness.commands().is_empty());
}

#[test]
fn up_and_down_in_the_list_switch_the_view() {
    let (mut harness, ..) = with_agents(&["Alpha", "Beta"]);
    harness.key(Key::Down);

    let alpha = frame_after(&mut harness, &[Key::Down]);
    assert!(alpha.contains("Message @Alpha"), "{alpha}");
    assert!(alpha.contains("❯ Alpha") && alpha.contains(HINT), "{alpha}");
    assert_eq!(keys(&harness), Keys::AgentList);

    assert!(frame_after(&mut harness, &[Key::Down]).contains("Message @Beta"));
    let last = frame_after(&mut harness, &[Key::Down]);
    assert!(
        last.contains("Message @Beta") && last.contains("❯ Beta"),
        "{last}"
    );

    assert!(frame_after(&mut harness, &[Key::Up]).contains("Message @Alpha"));
    let main = frame_after(&mut harness, &[Key::Up]);
    assert!(
        !main.contains("Message @") && main.contains("❯ main"),
        "{main}"
    );
    let stays = frame_after(&mut harness, &[Key::Up]);
    assert!(stays.contains("❯ main") && stays.contains(HINT), "{stays}");
    assert_eq!(keys(&harness), Keys::AgentList);
}

#[test]
fn enter_moves_to_the_viewed_agents_composer_without_typing() {
    let (mut harness, ..) = with_agents(&["Alpha", "Beta"]);
    harness.key(Key::Down);
    harness.key(Key::Down);

    let frame = frame_after(&mut harness, &[Key::Enter]);

    assert_eq!(keys(&harness), Keys::Composer);
    assert!(frame.contains("Message @Alpha"), "{frame}");
    assert!(frame.contains("● Alpha"), "the cursor is gone:\n{frame}");
    assert!(!frame.contains(HINT) && !frame.contains('❯'), "{frame}");
    assert_eq!(harness.model.composer_text(), "");
    assert!(harness.commands().is_empty(), "Enter sends nothing");
}

#[test]
fn typing_in_the_list_moves_to_that_agents_composer_and_keeps_the_character() {
    let (mut harness, ..) = with_agents(&["Alpha", "Beta"]);
    harness.key(Key::Down);
    harness.key(Key::Down);
    harness.key(Key::Down);

    harness.key(Key::Char('h'));
    harness.key(Key::Char('i'));
    let frame = harness.frame();

    assert_eq!(keys(&harness), Keys::Composer);
    assert_eq!(harness.model.composer_text(), "hi");
    assert!(frame.contains("● Beta") && !frame.contains(HINT), "{frame}");
    // The text is Beta's draft, not main's.
    harness.key(Key::Esc);
    assert_eq!(harness.model.composer_text(), "");
}

#[test]
fn esc_in_the_list_returns_to_main() {
    let (mut harness, ..) = with_agents(&["Alpha", "Beta"]);
    for _ in 0..3 {
        harness.key(Key::Down);
    }

    let frame = frame_after(&mut harness, &[Key::Esc]);

    assert_eq!(keys(&harness), Keys::Composer);
    assert!(!frame.contains("Message @"), "{frame}");
    assert!(frame.contains("● main") && !frame.contains(HINT), "{frame}");
    harness.key(Key::Char('m'));
    assert_eq!(
        harness.model.composer_text(),
        "m",
        "main's Composer has the keys"
    );
}

#[test]
fn esc_in_the_list_at_main_leaves_the_list() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    harness.key(Key::Down);

    let frame = frame_after(&mut harness, &[Key::Esc]);

    assert_eq!(keys(&harness), Keys::Composer);
    assert!(frame.contains("● main") && !frame.contains(HINT), "{frame}");
}

#[test]
fn a_key_that_is_not_the_lists_leaves_it_for_the_composer() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    harness.key(Key::Down);
    harness.key(Key::Down);

    harness.key_with_modifiers(Key::Char('c'), tuirealm::event::KeyModifiers::CONTROL);

    assert_eq!(keys(&harness), Keys::Composer);
    let stopped = harness.requests();
    assert!(
        matches!(stopped.as_slice(), [(_, Action::Cancel { .. })]),
        "Ctrl-C still stops the viewed agent: {stopped:?}"
    );
}

#[test]
fn the_list_disappearing_while_it_has_the_keys_returns_them_to_the_composer() {
    let (mut harness, root_id, ids) = with_agents(&["Alpha"]);
    let alpha = ids[0];
    harness.key(Key::Down);
    assert_eq!(keys(&harness), Keys::AgentList);

    harness.update_child(alpha, |child| {
        apply_decider(child, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
    });
    let frame = harness.frame();

    assert_eq!(keys(&harness), Keys::Composer);
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!frame.contains("main") && !frame.contains(HINT), "{frame}");
    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "x");

    // A Subagent that starts later does not give the list the keys back.
    harness.child(root_id, viewport_child(&Session::new(), "Gamma"));
    let later = harness.frame();
    assert_eq!(keys(&harness), Keys::Composer);
    assert!(later.contains("● main") && !later.contains(HINT), "{later}");
}

#[test]
fn down_with_no_list_does_not_leave_the_list_waiting_for_the_next_subagent() {
    let (mut harness, root_id, _) = with_agents(&[]);
    harness.key(Key::Down);
    assert_eq!(keys(&harness), Keys::Composer);

    harness.child(root_id, viewport_child(&Session::new(), "Alpha"));
    harness.frame();

    assert_eq!(
        keys(&harness),
        Keys::Composer,
        "a hidden list cannot hold the keys"
    );
    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn a_prompt_that_appears_takes_the_keys_and_the_list_gets_them_back_after() {
    let (mut harness, root_id, _) = with_agents(&["Alpha"]);
    harness.key(Key::Down);
    assert_eq!(keys(&harness), Keys::AgentList);

    harness.waiting(
        root_id,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let prompting = harness.frame();

    assert_eq!(keys(&harness), Keys::Prompt(PromptKind::Approval));
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(
        !prompting.contains(HINT) && !prompting.contains("❯ main"),
        "{prompting}"
    );

    harness.clear_waiting(root_id);
    let after = harness.frame();
    assert_eq!(keys(&harness), Keys::AgentList);
    assert!(after.contains("❯ main") && after.contains(HINT), "{after}");
}

#[test]
fn up_in_mains_empty_composer_still_recalls_history_with_subagents_listed() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "earlier");

    harness.key(Key::Up);

    assert_eq!(harness.model.composer_text(), "earlier");
    assert_eq!(keys(&harness), Keys::Composer);
    // Down with that entry recalled goes back to the empty draft, and only then to the list.
    harness.key(Key::Down);
    assert_eq!(harness.model.composer_text(), "");
    assert_eq!(keys(&harness), Keys::Composer);
    harness.key(Key::Down);
    assert_eq!(keys(&harness), Keys::AgentList);
}

#[test]
fn down_does_not_enter_the_list_from_a_draft_with_text() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    harness.key(Key::Char('x'));

    harness.key(Key::Down);

    assert_eq!(keys(&harness), Keys::Composer);
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn down_does_not_enter_the_list_from_an_empty_shell_draft() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    harness.key(Key::Char('!'));

    harness.key(Key::Down);

    assert_eq!(keys(&harness), Keys::Composer);
}

#[test]
fn an_empty_shell_draft_in_a_subagents_view_hides_the_message_placeholder() {
    let (mut harness, ..) = with_agents(&["Alpha"]);
    harness.key(Key::Down);
    assert!(frame_after(&mut harness, &[Key::Down]).contains("Message @Alpha"));
    harness.key(Key::Enter);

    harness.key(Key::Char('!'));

    let frame = harness.frame();
    assert!(!frame.contains("Message @"), "{frame}");
}

#[test]
fn a_subagent_a_reattach_loses_leaves_its_row_to_the_next() {
    let (mut harness, root_id, ids) = with_agents(&["Alpha", "Beta"]);
    assert!(harness.frame().contains("Alpha"));

    // A re-attach answers with a Snapshot that lists Beta alone.
    let mut root = harness.sessions[&root_id].clone();
    root.live_mut().put_child(harness.sessions[&ids[1]].clone());
    harness.model.publisher.as_mut().unwrap().replace(&root);
    let listed = harness.frame();

    assert!(!listed.contains("Alpha"), "{listed}");
    let next = frame_after(&mut harness, &[Key::Down, Key::Down]);
    assert!(next.contains("Message @Beta"), "{next}");
}
