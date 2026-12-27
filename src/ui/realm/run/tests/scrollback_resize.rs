use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

#[test]
fn resize_between_commits_never_duplicates_or_drops_scrollback() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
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

/// This file characterises scrollback with the longest output, so its models run in Verbose
/// Mode; `verbose_mode.rs` covers Quiet and a toggle in the middle of a run.
fn scrollback_model(width: u16) -> Runtime<FakeTerminal> {
    let mut model = super::fixtures::scrollback_model(width);
    show_verbose(&mut model);
    model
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
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    show_verbose(&mut model);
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
        "completed",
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
    assert!(
        !history.contains("REVIEW"),
        "the result body stays out of scrollback:\n{history}"
    );
}

/// An accepted Delegated Result is one scrollback line, whatever its response says.
#[test]
fn accepted_delegated_result_commits_exactly_one_line() {
    let mut model = scrollback_model(40);
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("ask q1"));
    model.publish(root.clone());
    let rows = |model: &Runtime<FakeTerminal>| {
        inserted_text(model)
            .lines()
            .filter(|row| !row.trim().is_empty())
            .count()
    };
    let before = rows(&model);

    let child = completed_child_of(&root, "REVIEW one\nREVIEW two\nREVIEW three");
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    apply_certain_decider(&mut root, Session::accept_child_results);
    model.publish(root.clone());

    assert_eq!(rows(&model), before + 1, "{}", inserted_text(&model));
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
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    show_verbose(&mut model);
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
        !history.contains("completed"),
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
    for needle in ["q1", "a1", "q2", "completed", "a2"] {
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
    assert_once_in_order(
        &inserted_text(&model),
        &["q1", "a1", "q2", "completed", "a2"],
    );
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

/// The first line fits in one row at 20 columns but takes two at 10, where a count that
/// forgets part of the answer gutter still says one.
fn resize_streaming_answer_and_compare(from: u16, to: u16) {
    let mut model = scrollback_model(from);
    let mut session = Session::new();
    session
        .turns_mut_for_test()
        .push(assistant_turn("12345678\nx", TurnStatus::Streaming));
    model.publish(session.clone());
    model.terminal.as_mut().unwrap().width = to;
    model.publish(session.clone());
    *session.turns_mut_for_test().last_mut().unwrap() =
        assistant_turn("12345678\nxyz", TurnStatus::Finalized);
    model.publish(session.clone());

    assert_scrollback_matches_unresized_reference(&model, &[&session]);
}

#[test]
fn widening_a_streaming_answer_loses_no_scrollback() {
    resize_streaming_answer_and_compare(10, 20);
}

#[test]
fn narrowing_a_streaming_answer_repeats_no_scrollback() {
    resize_streaming_answer_and_compare(20, 10);
}
