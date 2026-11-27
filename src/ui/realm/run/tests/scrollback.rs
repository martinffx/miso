use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};
use crate::agent::types::{apply_response_text, apply_start_assistant_turn};

#[test]
fn a_child_only_publish_inserts_nothing_and_leaves_the_root_frame_unchanged() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::default();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    let root_id = harness.root(root.clone());
    let inserted_before = inserted_text(&harness.model);
    let rendered_before = harness.model.ui.borrow().live_tail().rendered;
    let live_before = live_text(&mut harness.model);

    harness.child(root_id, viewport_child(&root, "Reviewer"));

    assert_eq!(inserted_text(&harness.model), inserted_before);
    assert!(Arc::ptr_eq(
        &rendered_before,
        &harness.model.ui.borrow().live_tail().rendered
    ));
    assert_eq!(live_text(&mut harness.model), live_before);
}

/// The tail the Stream Component holds for the section and the area the frame gives it now. A
/// tail cut again is a new `Arc`.
fn stream_tail(model: &mut Runtime<FakeTerminal>) -> Arc<[Line<'static>]> {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let height = model.layout_at(width, height).stream_height;
    model
        .component_mut::<Stream>(Id::Stream)
        .unwrap()
        .tail(height)
}

#[test]
fn a_child_only_publish_does_not_re_plan_or_re_cut_the_root_stream_section() {
    let mut model = test_model();
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    root.turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());
    let before = frame_text(&mut model);
    let rendered = model.ui.borrow().live_tail().rendered;
    let tail = stream_tail(&mut model);

    let mut updated = child;
    apply_start_assistant_turn(&mut updated).unwrap();
    apply_response_text(&mut updated, "distinctive marker text").unwrap();
    model.publish_child(updated);
    let after = frame_text(&mut model);

    assert!(after.contains("distinctive marker text"), "{after}");
    assert!(Arc::ptr_eq(
        &rendered,
        &model.ui.borrow().live_tail().rendered
    ));
    assert!(
        Arc::ptr_eq(&stream_tail(&mut model), &tail),
        "the root tail is not cut again"
    );
    let stream_rows = |frame: &str| frame.lines().take(3).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(stream_rows(&before), stream_rows(&after));
}

#[test]
fn scrollback_receives_each_stable_line_once_across_resize_theme_change_and_the_inspector() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 60,
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "STABLEONE alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        TurnStatus::Finalized,
    ));
    root.turns_mut_for_test().push(assistant_turn(
        "STABLETWO alpha beta gamma delta epsilon zeta eta theta iota kappa\nSTABLETHREE alpha beta gamma delta epsilon zeta\npartial",
        TurnStatus::Streaming,
    ));
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));

    let mut inserted = inserted_text(&harness.model);
    // History only grows: each step must leave the earlier lines as they were.
    let mut check = |harness: &UiHarness| {
        let now = inserted_text(&harness.model);
        assert!(now.starts_with(&inserted), "{inserted:?} then {now:?}");
        for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
            assert!(now.matches(marker).count() <= 1, "{marker}: {now}");
        }
        inserted = now;
    };
    harness.model.terminal.as_mut().unwrap().width = 25;
    harness.frame();
    check(&harness);
    harness.model.apply_theme("catppuccin");
    harness.frame();
    check(&harness);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);
    harness.model.terminal.as_mut().unwrap().width = 70;
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);

    let history = inserted_text(&harness.model);
    for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
        assert_eq!(history.matches(marker).count(), 1, "{marker}: {history}");
    }
    assert_eq!(history.matches("partial").count(), 0, "{history}");
}

#[test]
fn stable_lines_are_inserted_once_over_many_publishes() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("first", TurnStatus::Finalized));
    harness.root(session.clone());
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }
    session
        .turns_mut_for_test()
        .push(assistant_turn("second", TurnStatus::Finalized));
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }

    let history = inserted_text(&harness.model);
    assert_eq!(history.matches("first").count(), 1, "{history}");
    assert_eq!(history.matches("second").count(), 1, "{history}");
}

#[test]
fn a_theme_change_re_renders_the_stream_section_without_committing_it_again() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    session
        .turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(session);
    let inserted_before = inserted_text(&model);
    let rendered_before = model.ui.borrow().live_tail().rendered;
    assert!(inserted_before.contains("done"));

    model.apply_theme("catppuccin");
    model.draw();

    assert!(!Arc::ptr_eq(
        &rendered_before,
        &model.ui.borrow().live_tail().rendered
    ));
    assert_eq!(inserted_text(&model), inserted_before);
}

#[test]
fn view_does_not_replan_the_stream_section() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Streaming));
    model.publish(session);
    let rendered = model.ui.borrow().live_tail().rendered;

    model.terminal.as_mut().unwrap().width = 30;
    model.read_terminal_size();
    model.view().unwrap();
    assert!(Arc::ptr_eq(
        &rendered,
        &model.ui.borrow().live_tail().rendered
    ));

    model.prepare_frame();
    assert!(!Arc::ptr_eq(
        &rendered,
        &model.ui.borrow().live_tail().rendered
    ));
}

#[test]
fn resize_between_commits_never_duplicates_or_drops_scrollback() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let long =
        |tag: &str| format!("{tag} alpha beta gamma delta epsilon zeta eta theta iota kappa");
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn(&long("first")));
    session
        .turns_mut_for_test()
        .push(assistant_turn(&long("reply-one"), TurnStatus::Finalized));
    model.publish(session.clone());

    // Narrower, then continue with a new turn: only the new turn may be inserted.
    model.terminal.as_mut().unwrap().width = 16;
    session
        .turns_mut_for_test()
        .push(user_turn(&long("second")));
    session
        .turns_mut_for_test()
        .push(assistant_turn(&long("reply-two"), TurnStatus::Finalized));
    model.publish(session.clone());

    // Wider, with a streaming answer whose completed lines are stable.
    model.terminal.as_mut().unwrap().width = 70;
    session.turns_mut_for_test().push(user_turn(&long("third")));
    session.turns_mut_for_test().push(assistant_turn(
        "stream-line-one\nstream-line-two\npartial",
        TurnStatus::Streaming,
    ));
    model.publish(session.clone());
    model.terminal.as_mut().unwrap().width = 30;
    model.publish(session.clone());

    // Finalize the streamed answer at another width.
    model.terminal.as_mut().unwrap().width = 50;
    session.turns_mut_for_test().pop();
    session.turns_mut_for_test().push(assistant_turn(
        "stream-line-one\nstream-line-two\npartial done",
        TurnStatus::Finalized,
    ));
    model.publish(session.clone());

    let history = inserted_text(&model);
    let needles = [
        "first alpha",
        "reply-one",
        "second alpha",
        "reply-two",
        "third alpha",
        "stream-line-one",
        "stream-line-two",
        "partial done",
    ];
    let mut previous = 0;
    for needle in needles {
        assert_eq!(
            history.matches(needle).count(),
            1,
            "{needle:?} must appear exactly once in scrollback:\n{history}"
        );
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
    assert!(live_text(&mut model).is_empty());

    // A different session starts from an empty scrollback cursor.
    let mut fresh = Session::default();
    fresh
        .turns_mut_for_test()
        .push(user_turn("brand new session"));
    model.terminal.as_mut().unwrap().width = 12;
    model.publish(fresh);
    let history = inserted_text(&model);
    assert_eq!(history.matches("brand new").count(), 1, "{history}");
}

fn completed_child_of(root: &Session, response: &str) -> Session {
    // A one-character name and label: the result header truncates its label to
    // the width, and scrollback comparisons across widths must not see that.
    let mut child = viewport_child_labeled(root, "R", None, "L".into());
    apply_decider(&mut child, |s| {
        s.settle_delegation(crate::agent::types::RunOutcome::Completed {
            response: response.into(),
        })
    })
    .unwrap();
    child
}

/// Characterization: a child result is imported Pending and later moved to the
/// end of the session (`select_child_results`) when it is delivered. Scrollback
/// must contain every turn and the result exactly once, in delivery order.
#[test]
fn delegated_result_delivered_after_later_turns_is_committed_once_in_delivery_order() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("first question"));
    root.turns_mut_for_test()
        .push(assistant_turn("first answer", TurnStatus::Finalized));
    model.publish(root.clone());

    let child = completed_child_of(&root, "REVIEW");
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    model.publish(root.clone());

    // Narrow, then a later prompt delivers the result: it moves behind the new turn.
    model.terminal.as_mut().unwrap().width = 16;
    root.turns_mut_for_test().push(user_turn("ask q2"));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    apply_certain_decider(&mut root, Session::accept_child_results);
    model.publish(root.clone());
    root.turns_mut_for_test()
        .push(assistant_turn("second answer", TurnStatus::Finalized));
    model.terminal.as_mut().unwrap().width = 60;
    model.publish(root.clone());

    let history = inserted_text(&model);
    let mut previous = 0;
    for needle in [
        "first question",
        "first answer",
        "q2",
        "REVIEW",
        "second answer",
    ] {
        assert_eq!(
            history.matches(needle).count(),
            1,
            "{needle:?} must appear exactly once:\n{history}"
        );
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
}

#[test]
fn delegated_result_is_committed_only_once_accepted_even_if_delivery_reverts() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("ask q1"));
    root.turns_mut_for_test()
        .push(assistant_turn("answer a1", TurnStatus::Finalized));
    let child = completed_child_of(&root, "REVIEW");
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    model.publish(root.clone());
    let history = inserted_text(&model);
    assert!(
        !history.contains("REVIEW"),
        "Submitting is not committed:\n{history}"
    );

    // Delivery fails and reverts; a later turn arrives before redelivery.
    apply_certain_decider(&mut root, Session::revert_child_results);
    root.turns_mut_for_test().push(user_turn("ask q2"));
    model.publish(root.clone());
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    apply_certain_decider(&mut root, Session::accept_child_results);
    root.turns_mut_for_test()
        .push(assistant_turn("answer a2", TurnStatus::Finalized));
    model.publish(root.clone());

    let history = inserted_text(&model);
    let mut previous = 0;
    for needle in ["q1", "a1", "q2", "REVIEW", "a2"] {
        assert_eq!(history.matches(needle).count(), 1, "{needle}:\n{history}");
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
}

/// Width-invariant shape of everything committed to scrollback: the text with
/// all whitespace removed (wrapping only ever inserts whitespace) and the number
/// of blank rows (block separators). `assert_once_in_order` on short needles
/// cannot see a dropped or duplicated blank row, or a row without a needle, so a
/// one-line miscount at a resize would pass it; this comparison sees both.
fn scrollback_shape(model: &Runtime<FakeTerminal>) -> (String, usize) {
    let rows: Vec<String> = model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(|line| line.to_string())
        .collect();
    let blanks = rows.iter().filter(|row| row.trim().is_empty()).count();
    let text: String = rows
        .iter()
        .flat_map(|row| row.chars())
        .filter(|ch| !ch.is_whitespace())
        .collect();
    // The delegated-result header drops its label when the width is tight
    // ("R L ·completed" at wide widths, "R ·completed" at narrow ones: layout
    // responding to width, not a scrollback effect). Fold both forms, for the
    // one-character name/label `completed_child_of` uses, into one.
    let text = text
        .replace("RL·completed", "·completed")
        .replace("R·completed", "·completed");
    (text, blanks)
}

/// The shape scrollback has when `session` is committed in one go at a fixed
/// width, with no resizes and no incremental commits.
fn unresized_reference_shape(session: &Session) -> (String, usize) {
    let mut reference = scrollback_model(40);
    reference.publish(session.clone());
    scrollback_shape(&reference)
}

/// Sessions committed one after another (a new session starts a fresh
/// scrollback cursor but keeps what was already printed above it).
fn assert_scrollback_matches_unresized_reference(
    model: &Runtime<FakeTerminal>,
    sessions: &[&Session],
) {
    let mut expected = (String::new(), 0);
    for session in sessions {
        let (text, blanks) = unresized_reference_shape(session);
        expected.0.push_str(&text);
        expected.1 += blanks;
    }
    assert_eq!(
        scrollback_shape(model),
        expected,
        "resizing changed what was committed to scrollback:\n{}",
        inserted_text(model)
    );
}

#[test]
fn resize_across_delegated_result_delivery_never_duplicates_or_drops_scrollback() {
    let mut model = scrollback_model(40);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(user_turn("ask q1 alpha beta gamma delta epsilon"));
    root.turns_mut_for_test().push(assistant_turn(
        "answer a1 alpha beta gamma delta epsilon zeta",
        TurnStatus::Finalized,
    ));
    model.publish(root.clone());

    let child = completed_child_of(&root, "Z9");
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    model.terminal.as_mut().unwrap().width = 16;
    model.publish(root.clone());

    root.turns_mut_for_test()
        .push(user_turn("ask q2 alpha beta gamma delta epsilon"));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    model.terminal.as_mut().unwrap().width = 70;
    model.publish(root.clone());
    apply_certain_decider(&mut root, Session::accept_child_results);
    model.terminal.as_mut().unwrap().width = 18;
    model.publish(root.clone());
    root.turns_mut_for_test().push(assistant_turn(
        "answer a2 alpha beta gamma delta epsilon zeta",
        TurnStatus::Finalized,
    ));
    model.terminal.as_mut().unwrap().width = 33;
    model.publish(root.clone());
    model.terminal.as_mut().unwrap().width = 12;
    model.publish(root.clone());
    model.terminal.as_mut().unwrap().width = 80;
    model.publish(root.clone());

    // Needles are short enough to survive wrapping at every width used.
    assert_once_in_order(&inserted_text(&model), &["q1", "a1", "q2", "Z9", "a2"]);
    assert_scrollback_matches_unresized_reference(&model, &[&root]);
}

#[test]
fn resize_inside_streaming_answer_after_item_cards_keeps_scrollback_exact() {
    let mut model = scrollback_model(50);
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("ask q1"));
    let items = |answer: &str| {
        vec![
            Item::Reasoning(ReasoningItem::new(
                "considering",
                ReasoningItemStatus::Completed,
            )),
            Item::Response(ResponseItem::for_test(answer)),
        ]
    };
    let streaming = |answer: &str| assistant_turn_with_items(TurnStatus::Streaming, items(answer));
    root.turns_mut_for_test().push(streaming(
        "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npart",
    ));
    model.publish(root.clone());

    for (width, answer) in [
        (
            14,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npart",
        ),
        (
            60,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail",
        ),
        (
            22,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail",
        ),
    ] {
        model.terminal.as_mut().unwrap().width = width;
        *root.turns_mut_for_test().last_mut().unwrap() = streaming(answer);
        model.publish(root.clone());
    }
    model.terminal.as_mut().unwrap().width = 11;
    *root.turns_mut_for_test().last_mut().unwrap() = assistant_turn_with_items(
        TurnStatus::Finalized,
        items("s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail\nend"),
    );
    model.publish(root.clone());

    assert_once_in_order(
        &inserted_text(&model),
        &["q1", "considering", "s1", "s2", "s3", "end"],
    );
    assert_scrollback_matches_unresized_reference(&model, &[&root]);
}

#[test]
fn resize_after_new_session_never_replays_the_previous_sessions_scrollback() {
    let mut model = scrollback_model(40);
    let mut old = Session::new();
    old.turns_mut_for_test().push(user_turn("old q1"));
    old.turns_mut_for_test().push(assistant_turn(
        "old a1 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.publish(old.clone());

    let mut fresh = Session::new();
    fresh.turns_mut_for_test().push(user_turn("new q1"));
    fresh.turns_mut_for_test().push(assistant_turn(
        "new a1 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.publish(fresh.clone());
    model.terminal.as_mut().unwrap().width = 13;
    model.publish(fresh.clone());
    fresh.turns_mut_for_test().push(assistant_turn(
        "new a2 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.terminal.as_mut().unwrap().width = 50;
    model.publish(fresh.clone());

    assert_once_in_order(
        &inserted_text(&model),
        &["old q1", "old a1", "new q1", "new a1", "new a2"],
    );
    assert_scrollback_matches_unresized_reference(&model, &[&old, &fresh]);
}
