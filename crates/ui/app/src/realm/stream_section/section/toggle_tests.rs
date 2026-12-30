//! A Verbosity toggle moves what the Stream Section draws and how many lines a block takes, never
//! what is already in scrollback: every line is inserted once, in either direction.

use super::*;
use miso_core::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item,
    ReasoningItem, ReasoningItemStatus, ResponseItem, RunOutcome, ToolItem, ToolItemOrigin,
    ToolItemStatus, TurnStatus, UserTurn, UserTurnStatus, apply_certain_decider,
    fixture_tool_result,
};
use uuid::Uuid;

fn timestamp() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn assistant(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

fn read_card(path: &str, body: &str) -> Item {
    Item::Tool(ToolItem::fixture(
        "read",
        format!(r#"{{"path": "{path}"}}"#),
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            body.to_string(),
        )),
    ))
}

fn answered_question() -> Item {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]}
    ]})
    .to_string();
    let result = miso_core::tool::ToolResult::from_execution(
        Ok(miso_core::tool::ToolOutput {
            data: Some(Box::new(
                serde_json::json!({"outcome":"answered", "answers": {
                    "a":{"kind":"option", "option_index":0, "label":"Rust"}
                }}),
            )),
            ..Default::default()
        }),
        true,
    );
    Item::Tool(
        ToolItem::fixture("question", input, ToolItemStatus::Pending, None).with_result(result),
    )
}

/// A User turn that ran `/review`: its Skill receipt is a card of its own.
fn user_turn_with_skill_receipt() -> Turn {
    let mut turn = UserTurn::for_test(
        Uuid::new_v4(),
        timestamp(),
        &["ASK-SKILL"],
        UserTurnStatus::Done,
    );
    let item = ToolItem::fixture(
        "skill",
        r#"{"name":"review","arguments":"focus"}"#,
        ToolItemStatus::Completed,
        Some(miso_core::tool::ToolResult::from_execution(
            Ok(miso_core::tool::ToolOutput {
                text: "SKILL-INSTRUCTIONS".into(),
                data: Some(Box::new(serde_json::json!({
                    "name":"review", "arguments":"focus", "base_directory":"/deleted/review"
                }))),
                ..Default::default()
            }),
            true,
        )),
    )
    .with_origin(ToolItemOrigin::user_context("user-call"));
    turn.tool_items_mut_for_test().push_back(Arc::new(item));
    Turn::User(turn)
}

/// Adds an accepted Delegated Result whose response is `response`.
fn deliver_result(root: &mut Session, response: &str) {
    let child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Find facts".into(),
            },
            "Research".into(),
        )
        .settled(RunOutcome::Completed {
            response: response.into(),
        }),
    );
    assert!(apply_certain_decider(root, |s| s.import_child_result(&child)));
    apply_certain_decider(root, |s| s.select_child_results(true));
    apply_certain_decider(root, Session::accept_child_results);
}

/// `root` plus a streaming turn whose running `read` stays in the live tail.
fn with_live_read(root: &Session) -> Session {
    let mut session = root.clone();
    session.turns_mut_for_test().push(assistant(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem::fixture(
            "read",
            r#"{"path": "live.rs", "note": "LIVE-BODY"}"#,
            ToolItemStatus::Running,
            None,
        ))],
    ));
    session
}

/// One frame: syncs at `verbosity`, returning the lines inserted and the live tail.
fn frame(
    section: &mut StreamSection,
    session: &Session,
    verbosity: Verbosity,
) -> (Vec<String>, Vec<String>) {
    let theme = miso_ui_components::theme::default_theme();
    let mut inserted = Vec::new();
    section.sync(
        &SyncInputs {
            session,
            theme: &theme,
            width: 80,
            thinking_tick: 0,
            verbosity,
            clock_secs: None,
            send_key: None,
        },
        |lines| {
            inserted.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        },
    );
    let props = section.props(&theme);
    let live = props
        .rendered
        .range(props.committed_line_cursor..props.rendered.len())
        .iter()
        .map(|line| line.to_string())
        .collect();
    (inserted, live)
}

fn count(lines: &[String], needle: &str) -> usize {
    lines.iter().filter(|line| line.contains(needle)).count()
}

#[test]
fn toggling_never_inserts_a_line_twice_or_skips_one_and_the_live_tail_follows_the_mode() {
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(user_turn_with_skill_receipt());
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![
            read_card("one.rs", "BODY-ONE"),
            answered_question(),
            Item::Response(ResponseItem::for_test("ANSWER-ONE")),
        ],
    ));
    deliver_result(&mut root, "RESULT-ONE");
    let mut section = StreamSection::default();
    let mut inserted: Vec<String> = Vec::new();

    // Normal: every kind of card is its header, and its body is nowhere.
    let (batch, live) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    inserted.extend(batch);
    for header in ["Skill review", "read(one.rs)", "question(", "general"] {
        assert_eq!(count(&inserted, header), 1, "{header}: {inserted:?}");
    }
    for body in ["BODY-ONE", "SKILL-INSTRUCTIONS", "RESULT-ONE", "Rust"] {
        assert_eq!(count(&inserted, body), 0, "{body}: {inserted:?}");
    }
    assert_eq!(count(&live, "read(live.rs)"), 1, "{live:?}");
    assert_eq!(count(&live, "LIVE-BODY"), 0, "{live:?}");
    let after_normal = inserted.clone();

    // Toggle to Verbose: nothing new is stable, so nothing is inserted; the live tail shows bodies.
    let (batch, live) = frame(&mut section, &with_live_read(&root), Verbosity::Verbose);
    assert!(batch.is_empty(), "inserted again: {batch:?}");
    assert_eq!(count(&live, "LIVE-BODY"), 1, "{live:?}");
    assert_eq!(count(&live, "read(live.rs)"), 1, "{live:?}");

    // A turn committed in Verbose shows its body once, and nothing before it repeats.
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![
            read_card("two.rs", "BODY-TWO"),
            Item::Response(ResponseItem::for_test("ANSWER-TWO")),
        ],
    ));
    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Verbose);
    assert_eq!(count(&batch, "BODY-TWO"), 1, "{batch:?}");
    assert_eq!(count(&batch, "ANSWER-TWO"), 1, "{batch:?}");
    for earlier in ["ANSWER-ONE", "ASK-SKILL", "read(one.rs)", "Skill review"] {
        assert_eq!(count(&batch, earlier), 0, "{earlier} repeated: {batch:?}");
    }
    inserted.extend(batch);

    // Back to Normal: the same holds in the other direction.
    let (batch, live) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    assert!(batch.is_empty(), "inserted again: {batch:?}");
    assert_eq!(count(&live, "LIVE-BODY"), 0, "{live:?}");
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![
            read_card("three.rs", "BODY-THREE"),
            Item::Response(ResponseItem::for_test("ANSWER-THREE")),
        ],
    ));
    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    assert_eq!(count(&batch, "read(three.rs)"), 1, "{batch:?}");
    assert_eq!(count(&batch, "ANSWER-THREE"), 1, "{batch:?}");
    assert_eq!(count(&batch, "BODY-THREE"), 0, "{batch:?}");
    for earlier in ["ANSWER-TWO", "BODY-TWO", "ANSWER-ONE", "read(one.rs)"] {
        assert_eq!(count(&batch, earlier), 0, "{earlier} repeated: {batch:?}");
    }
    inserted.extend(batch);

    for marker in ["ANSWER-ONE", "ANSWER-TWO", "ANSWER-THREE", "BODY-TWO"] {
        assert_eq!(count(&inserted, marker), 1, "{marker}: {inserted:?}");
    }
    assert_eq!(count(&inserted, "BODY-ONE"), 0);
    assert_eq!(count(&inserted, "BODY-THREE"), 0);
    assert!(inserted.starts_with(&after_normal));
}

#[test]
fn a_toggle_alone_replans_even_when_the_session_and_width_did_not_change() {
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![read_card("one.rs", "BODY-ONE")],
    ));
    let session = with_live_read(&root);
    let mut section = StreamSection::default();
    frame(&mut section, &session, Verbosity::Normal);
    let normal = Arc::clone(section.rendered());
    frame(&mut section, &session, Verbosity::Normal);
    assert!(Arc::ptr_eq(&normal, section.rendered()), "same inputs");
    frame(&mut section, &session, Verbosity::Verbose);
    assert!(!Arc::ptr_eq(&normal, section.rendered()));
}

fn edit_call(path: &str) -> Item {
    Item::Tool(ToolItem::fixture(
        "edit",
        format!(r#"{{"path": "{path}"}}"#),
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "EDIT-BODY".to_string(),
        )),
    ))
}

#[test]
fn a_run_committed_as_one_normal_line_is_never_inserted_again_across_toggles() {
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![
            edit_call("one.rs"),
            edit_call("one.rs"),
            edit_call("one.rs"),
            Item::Response(ResponseItem::for_test("ANSWER-ONE")),
        ],
    ));
    let mut section = StreamSection::default();

    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    assert_eq!(count(&batch, "edit(one.rs) ×3"), 1, "{batch:?}");
    assert_eq!(count(&batch, "edit(one.rs)"), 1, "{batch:?}");
    assert_eq!(count(&batch, "EDIT-BODY"), 0, "{batch:?}");

    let (batch, live) = frame(&mut section, &with_live_read(&root), Verbosity::Verbose);
    assert!(batch.is_empty(), "inserted again: {batch:?}");
    assert_eq!(count(&live, "edit(one.rs)"), 0, "{live:?}");

    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    assert!(batch.is_empty(), "inserted again: {batch:?}");

    // The next turn commits once, in Verbose, with nothing earlier repeated.
    root.turns_mut_for_test().push(assistant(
        TurnStatus::Finalized,
        vec![
            edit_call("two.rs"),
            edit_call("two.rs"),
            Item::Response(ResponseItem::for_test("ANSWER-TWO")),
        ],
    ));
    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Verbose);
    assert_eq!(count(&batch, "edit(two.rs)"), 2, "{batch:?}");
    assert_eq!(count(&batch, "ANSWER-TWO"), 1, "{batch:?}");
    for earlier in ["ANSWER-ONE", "one.rs"] {
        assert_eq!(count(&batch, earlier), 0, "{earlier} repeated: {batch:?}");
    }
    let (batch, _) = frame(&mut section, &with_live_read(&root), Verbosity::Normal);
    assert!(batch.is_empty(), "inserted again: {batch:?}");
}

fn running_edit(path: &str) -> Item {
    Item::Tool(ToolItem::fixture(
        "edit",
        format!(r#"{{"path": "{path}"}}"#),
        ToolItemStatus::Running,
        None,
    ))
}

/// A run still growing at the live end is not committed in either mode, so a toggle while it
/// streams neither drops nor repeats its first call.
fn toggle_mid_run(modes: [Verbosity; 3], leading: Vec<Item>) {
    let mut section = StreamSection::default();
    let mut inserted: Vec<String> = Vec::new();
    let mut items = leading.clone();
    items.extend([edit_call("mid.rs"), running_edit("mid.rs")]);
    let streaming = assistant(TurnStatus::Streaming, items);
    let mut session = Session::new();
    session.turns_mut_for_test().push(streaming.clone());
    for verbosity in [modes[0], modes[1], modes[0]] {
        let (batch, _) = frame(&mut section, &session, verbosity);
        assert_eq!(
            count(&batch, "mid.rs"),
            0,
            "run committed early at {verbosity:?} of {modes:?}, lead {}: {batch:?}",
            leading.len()
        );
        inserted.extend(batch);
    }
    let mut items = leading;
    items.extend([edit_call("mid.rs"), edit_call("mid.rs")]);
    let mut session = Session::new();
    session
        .turns_mut_for_test()
        .push(assistant(TurnStatus::Finalized, items));
    let (batch, _) = frame(&mut section, &session, modes[2]);
    inserted.extend(batch);
    if modes[2] == Verbosity::Normal {
        assert_eq!(count(&inserted, "edit(mid.rs) ×2"), 1, "{inserted:?}");
        assert_eq!(count(&inserted, "edit(mid.rs)"), 1, "{inserted:?}");
        assert_eq!(count(&inserted, "EDIT-BODY"), 0, "{inserted:?}");
    } else {
        assert_eq!(count(&inserted, "edit(mid.rs)"), 2, "{inserted:?}");
        assert_eq!(count(&inserted, "EDIT-BODY"), 2, "{inserted:?}");
        assert_eq!(count(&inserted, "×"), 0, "{inserted:?}");
    }
}

#[test]
fn toggling_mid_run_neither_drops_nor_repeats_the_first_call() {
    let thinking = || {
        vec![Item::Reasoning(ReasoningItem::new(
            "plan",
            ReasoningItemStatus::Completed,
        ))]
    };
    for modes in [
        [Verbosity::Normal, Verbosity::Verbose, Verbosity::Normal],
        [Verbosity::Normal, Verbosity::Verbose, Verbosity::Verbose],
        [Verbosity::Verbose, Verbosity::Normal, Verbosity::Normal],
        [Verbosity::Verbose, Verbosity::Normal, Verbosity::Verbose],
    ] {
        toggle_mid_run(modes, thinking());
        toggle_mid_run(modes, Vec::new());
    }
}
