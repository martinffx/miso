//! The Composer in a Subagent's view: what it draws, where its message goes, and who has the keys.

use super::child_inspector::{above_composer, key_in_view};
use super::*;
use crate::agent::types::event::Rejection;
use crate::ui::store::composer::DraftKind;
use tuirealm::event::{Key, KeyModifiers};

const REFUSAL: &str = "finish or stop the current turn first";

/// A 24-row terminal with a root and one running Subagent `name` whose transcript has 30 lines.
fn viewing(name: &str) -> (UiHarness, uuid::Uuid, uuid::Uuid) {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let child = child_with_lines(&root, name);
    let child_id = harness.child(root_id, child);
    harness.inspect_first_agent();
    (harness, root_id, child_id)
}

fn child_with_lines(root: &Session, name: &str) -> Session {
    let transcript = (1..=30)
        .map(|line| format!("transcript line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut child = viewport_child(root, name);
    child
        .turns_mut_for_test()
        .push(assistant_turn(&transcript, TurnStatus::Finalized));
    child
}

fn type_in_view(harness: &mut UiHarness, text: &str) {
    for ch in text.chars() {
        harness.key(Key::Char(ch));
    }
}

/// The index of the first row of `frame` that contains `needle`.
fn row_of(frame: &str, needle: &str) -> usize {
    frame
        .lines()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?}:\n{frame}"))
}

fn assert_in_order(frame: &str, needles: &[&str]) {
    let rows: Vec<_> = needles.iter().map(|needle| row_of(frame, needle)).collect();
    assert!(
        rows.windows(2).all(|pair| pair[0] < pair[1]),
        "{rows:?} in:\n{frame}"
    );
}

#[test]
fn a_running_subagent_shows_its_transcript_the_composer_and_the_footer_filling_the_terminal() {
    let (mut harness, ..) = viewing("Reviewer");
    let frame = harness.frame();

    assert_eq!(frame.lines().count(), 24, "{frame}");
    assert!(
        !frame.lines().next().unwrap().trim().is_empty(),
        "no blank or title row:\n{frame}"
    );
    assert!(
        !frame.contains("↑↓ agents") && !frame.contains("Ctrl-C stop viewed agent"),
        "{frame}"
    );
    assert!(frame.contains("Message @Reviewer…"), "{frame}");
    assert_in_order(
        &frame,
        &[
            "transcript line 30",
            "─ Reviewing Authentication",
            "Message @Reviewer",
            "deepseek-v4.1-flash",
            "code mode",
        ],
    );
    assert!(
        frame.lines().last().unwrap().starts_with("● Reviewer"),
        "{frame}"
    );
}

#[test]
fn an_idle_subagent_draws_the_same_composer() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));
    harness.inspect_first_agent();
    let frame = harness.frame();

    assert_eq!(frame.lines().count(), 24);
    assert_in_order(
        &frame,
        &[
            "─ Reviewing Authentication",
            "Message @Reviewer…",
            "code mode",
        ],
    );
}

#[test]
fn a_prompt_replaces_the_composer_and_it_returns_with_the_prompt_gone() {
    let (mut harness, root_id, _) = viewing("Reviewer");
    type_in_view(&mut harness, "half");
    harness.waiting(
        root_id,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let prompting = harness.frame();

    assert!(prompting.contains("Approve"), "{prompting}");
    assert!(
        !prompting.contains("─ Reviewing Authentication"),
        "{prompting}"
    );
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(root_id);
    let after = harness.frame();
    assert!(after.contains("─ Reviewing Authentication"), "{after}");
    assert_eq!(harness.model.composer_text(), "half");
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn enter_sends_to_the_viewed_subagent_and_follows_its_latest_output() {
    let (mut harness, _, child_id) = viewing("Reviewer");
    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageUp);
    }
    assert!(!above_composer(&harness.frame()).contains("transcript line 30"));

    type_in_view(&mut harness, "hello");
    key_in_view(&mut harness, Key::Enter);

    let requests = harness.requests();
    assert!(
        matches!(requests.as_slice(), [(to, Action::SubmitComposer { text, .. })]
            if *to == child_id && text == "hello"),
        "{requests:?}"
    );
    assert!(
        harness.frame().contains("transcript line 30"),
        "follows again"
    );
}

#[test]
fn a_message_the_agent_refuses_keeps_its_text_and_shows_the_reason() {
    let (mut harness, _, child_id) = viewing("Reviewer");
    type_in_view(&mut harness, "hello");
    harness.key(Key::Enter);
    let Some((to, Action::SubmitComposer { submission_id, .. })) = harness.requests().pop() else {
        panic!("one SubmitComposer");
    };
    assert_eq!(to, child_id);

    harness
        .model
        .reject_submission(&harness.commands_rx, submission_id, Rejection::NotIdle);

    assert_eq!(harness.model.composer_text(), "hello");
    let frame = harness.frame();
    assert!(frame.contains(REFUSAL), "{frame}");
    assert!(
        frame.contains("Message @Reviewer") || frame.contains("hello"),
        "{frame}"
    );
}

#[test]
fn a_shell_draft_the_agent_refuses_keeps_its_text_and_kind_and_shows_the_reason() {
    let (mut harness, ..) = viewing("Reviewer");
    type_in_view(&mut harness, "!ls");
    harness.key(Key::Enter);
    let Some((_, Action::SubmitShell { submission_id, .. })) = harness.requests().pop() else {
        panic!("one SubmitShell");
    };

    harness
        .model
        .reject_submission(&harness.commands_rx, submission_id, Rejection::NotIdle);

    assert_eq!(harness.model.composer_text(), "ls");
    assert_eq!(
        harness.model.composer_store.borrow().draft_kind(),
        DraftKind::Shell
    );
    assert!(harness.frame().contains(REFUSAL));
}

#[test]
fn esc_with_nothing_open_restores_main_with_its_own_draft() {
    let (mut harness, ..) = {
        let mut harness = UiHarness::with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
        let root = Session::new();
        let root_id = harness.root(root.clone());
        type_in_view(&mut harness, "main draft");
        harness.child(root_id, viewport_child(&root, "Reviewer"));
        harness.inspect_first_agent();
        ((harness), (), ())
    };
    assert_eq!(
        harness.model.composer_text(),
        "",
        "the Subagent's own draft is empty"
    );
    type_in_view(&mut harness, "x");

    harness.key(Key::Esc);
    let frame = harness.frame();

    assert_eq!(harness.model.composer_text(), "main draft");
    assert!(
        !frame.contains("Message @") && !frame.contains("Reviewing Authentication ─"),
        "{frame}"
    );
    assert!(harness.commands().is_empty() && harness.requests().is_empty());
}

#[test]
fn ctrl_c_stops_only_the_viewed_subagent() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let first = harness.child(root_id, child_with_lines(&root, "Alpha"));
    harness.child(root_id, child_with_lines(&root, "Beta"));
    harness.inspect_first_agent();

    harness.ctrl_c();

    let requests = harness.requests();
    assert!(
        matches!(requests.as_slice(), [(to, Action::Cancel { .. })] if *to == first),
        "{requests:?}"
    );
    assert!(harness.frame().contains("Message @Alpha"), "still viewing");
}

#[test]
fn esc_and_ctrl_c_close_an_open_shell_draft_first_keeping_its_text() {
    for press in [Key::Esc, Key::Char('c')] {
        let (mut harness, ..) = viewing("Reviewer");
        type_in_view(&mut harness, "!ls");
        let modifiers = if press == Key::Esc {
            KeyModifiers::NONE
        } else {
            KeyModifiers::CONTROL
        };

        harness.key_with_modifiers(press, modifiers);

        assert_eq!(harness.model.composer_text(), "ls", "{press:?}");
        assert_eq!(
            harness.model.composer_store.borrow().draft_kind(),
            DraftKind::Prompt
        );
        assert!(
            harness.requests().is_empty() && harness.commands().is_empty(),
            "{press:?}"
        );
        assert!(
            harness.frame().contains("─ Reviewing Authentication"),
            "still viewing"
        );

        harness.key_with_modifiers(press, modifiers);
        let acted = harness.requests();
        if press == Key::Esc {
            assert!(acted.is_empty());
            assert!(!harness.frame().contains("Message @"), "left the view");
        } else {
            assert!(
                matches!(acted.as_slice(), [(_, Action::Cancel { .. })]),
                "{acted:?}"
            );
        }
    }
}

#[test]
fn each_subagent_keeps_its_own_draft_across_switches() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, child_with_lines(&root, "Alpha"));
    harness.child(root_id, child_with_lines(&root, "Beta"));
    harness.inspect_first_agent();
    type_in_view(&mut harness, "for alpha");
    harness.key(Key::Esc);

    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Down);
    harness.key(Key::Enter);
    assert!(harness.frame().contains("Message @Beta"));
    assert_eq!(harness.model.composer_text(), "");
    type_in_view(&mut harness, "for beta");
    harness.key(Key::Esc);

    harness.inspect_first_agent();
    assert_eq!(harness.model.composer_text(), "for alpha");
    harness.key(Key::Esc);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Down);
    harness.key(Key::Enter);
    assert_eq!(harness.model.composer_text(), "for beta");
}

#[test]
fn up_and_down_from_an_empty_composer_step_the_agent_list() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, child_with_lines(&root, "Alpha"));
    harness.child(root_id, child_with_lines(&root, "Beta"));
    harness.inspect_first_agent();

    harness.key(Key::Down);
    assert!(harness.frame().contains("Message @Beta"));
    harness.key(Key::Up);
    assert!(harness.frame().contains("Message @Alpha"));
    harness.key(Key::Up);
    assert!(!harness.frame().contains("Message @"), "back on main");
}

#[test]
fn page_up_and_page_down_scroll_the_transcript_while_the_composer_keeps_the_keys() {
    let (mut harness, ..) = viewing("Reviewer");
    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageUp);
    }
    let top = harness.frame();
    assert!(above_composer(&top).contains("Assignment"), "{top}");
    assert!(
        !above_composer(&top).contains("transcript line 30"),
        "{top}"
    );
    assert_eq!(harness.focus(), Some(Id::Composer));

    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageDown);
    }
    assert!(above_composer(&harness.frame()).contains("transcript line 30"));
}

#[test]
fn main_keeps_its_plain_composer_when_no_subagent_is_viewed() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    harness.root(Session::new());
    let frame = harness.frame();

    assert!(!frame.contains("Message @"), "{frame}");
    let border = frame
        .lines()
        .find(|row| row.starts_with('─'))
        .expect("a border");
    assert!(border.chars().all(|ch| ch == '─'), "no label: {border}");
}
