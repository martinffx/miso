use super::cache::{TranscriptCache, TranscriptProps};
use super::position::Position;
use super::text::TextLayout;
use crate::projection::Opened;
use crate::projection::{RenderContext, TurnRenderCache, Verbosity, render_session_cached};
use crate::theme::{UiTheme, default_theme};
use crate::tool_progress::tool_progress_output;
use chrono::{DateTime, Utc};
use miso_core::protocol::AgentError;
use miso_core::tool::context::ToolProgress;
use miso_core::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegatedMessageStatus,
    DelegatedMessageTurn, DelegatedResultTurn, DelegationMetadata, Item, MessageContent,
    ReasoningItem, ReasoningItemStatus, ResponseItem, ResultAttribution, ResultDeliveryState,
    RunOutcome, Session, SummaryTurn, ToolItem, ToolItemOrigin, ToolItemStatus, Turn, TurnStatus,
    UserTurn, UserTurnStatus, apply_certain_decider, apply_complete_reasoning,
    apply_reasoning_summary, fixture_tool_result,
};
use ratatui::text::Line;
use std::sync::Arc;
use uuid::Uuid;

mod markdown;
mod resize;
mod search;
mod select_mode;
mod selection;
mod speed;
mod streaming;
mod work_group;

fn at() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn user(text: &str) -> Turn {
    Turn::User(UserTurn::for_test(
        Uuid::new_v4(),
        at(),
        &[text],
        UserTurnStatus::Done,
    ))
}

fn assistant(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, at(), items))
}

fn says(text: &str) -> Item {
    Item::Response(ResponseItem::for_test(text))
}

fn answer(text: &str) -> Turn {
    assistant(TurnStatus::Finalized, vec![says(text)])
}

fn call(name: &str, path: &str, status: ToolItemStatus, output: &str) -> Item {
    let result = (status == ToolItemStatus::Completed)
        .then(|| fixture_tool_result(status, output.to_string()));
    Item::Tool(ToolItem::fixture(
        name,
        format!(r#"{{"path":"{path}"}}"#),
        status,
        result,
    ))
}

fn attribution(label: &str, delivery: ResultDeliveryState) -> ResultAttribution {
    ResultAttribution {
        child_session_id: Uuid::new_v4(),
        definition: "general".into(),
        color: None,
        label: label.into(),
        assignment_number: 0,
        outcome: RunOutcome::Completed {
            response: "done".into(),
        },
        delivery,
    }
}

fn result(label: &str, delivery: ResultDeliveryState) -> Turn {
    Turn::DelegatedResult(DelegatedResultTurn::for_test(
        Uuid::new_v4(),
        at(),
        attribution(label, delivery),
    ))
}

/// Puts a turn above the Session's and one below.
fn surround(session: &mut Session, above: Turn, below: Turn) {
    let mut turns = session.turns_mut_for_test();
    let mut held: Vec<_> = std::iter::from_fn(|| turns.pop()).collect();
    held.push(above);
    held.reverse();
    held.push(below);
    held.into_iter().for_each(|turn| turns.push(turn));
}

fn session_of(turns: Vec<Turn>) -> Session {
    Session::with_turns_for_test(turns)
}

fn child(turns: Vec<Turn>) -> Session {
    let metadata = DelegationMetadata::new(
        Uuid::nil(),
        "spawn".into(),
        "reviewer".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "look into it".into(),
        },
        "reviewer label".into(),
    );
    Session::delegated_from(session_of(turns), metadata)
}

/// `numbered(prefix, 8)` is eight hard lines, so eight rows.
fn numbered(prefix: &str, count: usize) -> String {
    (1..=count)
        .map(|index| format!("{prefix} {index}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn push(session: &mut Session, turn: Turn) {
    session.turns_mut_for_test().push(turn);
}

/// Changes the items of the Assistant Turn at `index` in place, keeping its ids as a publish does.
fn edit_items(
    session: &mut Session,
    index: usize,
    edit: impl FnOnce(&mut imbl::Vector<Arc<Item>>),
) {
    let mut turns = session.turns_mut_for_test();
    let Turn::Assistant(turn) = &mut turns[index] else {
        panic!("turn {index} is not an Assistant Turn");
    };
    edit(turn.items_mut_for_test());
}

fn append_text(session: &mut Session, index: usize, item: usize, more: &str) {
    edit_items(session, index, |items| {
        let Item::Response(response) = Arc::make_mut(&mut items[item]) else {
            panic!("item {item} is not a response");
        };
        response.push_text_for_test(more);
    });
}

fn text(rows: &[Line<'static>]) -> Vec<String> {
    rows.iter()
        .map(|row| row.to_string().trim_end().to_string())
        .collect()
}

struct View {
    cache: TranscriptCache,
    theme: UiTheme,
    width: u16,
    height: u16,
    verbosity: Verbosity,
    opened: Arc<std::collections::HashSet<Opened>>,
    clock_secs: Option<i64>,
    thinking_clock_secs: Option<i64>,
    thinking_tick: usize,
}

impl View {
    fn new(height: u16) -> Self {
        Self {
            cache: TranscriptCache::default(),
            theme: default_theme(),
            width: 60,
            height,
            verbosity: Verbosity::Normal,
            opened: Arc::default(),
            clock_secs: None,
            thinking_clock_secs: None,
            thinking_tick: 0,
        }
    }

    fn props(&self, session: &Session) -> TranscriptProps {
        TranscriptProps {
            session: session.clone().into(),
            theme: self.theme.clone(),
            width: self.width,
            thinking_tick: self.thinking_tick,
            verbosity: self.verbosity,
            opened: Some(self.opened.clone()),
            clock_secs: self.clock_secs,
            thinking_clock_secs: self.thinking_clock_secs,
            send_key: None,
            edges: Default::default(),
        }
    }

    fn rows(&mut self, session: &Session, position: Position) -> Vec<String> {
        let props = self.props(session);
        text(&self.cache.lay_out(props).rows(position, self.height))
    }

    fn all(&mut self, session: &Session) -> Vec<String> {
        let props = self.props(session);
        text(&self.cache.lay_out(props).rows(Position::Latest, u16::MAX))
    }

    fn target(&mut self, session: &Session, row: usize) -> Option<Opened> {
        let props = self.props(session);
        self.cache
            .lay_out(props)
            .target_at(Position::Latest, u16::MAX, row as u16)
    }

    fn open(&mut self, session: &Session, row: usize) -> Opened {
        let target = self.target(session, row).expect("a row with hidden detail");
        Arc::make_mut(&mut self.opened).insert(target);
        target
    }

    fn scroll(&mut self, session: &Session, position: Position, delta: isize) -> Position {
        let props = self.props(session);
        self.cache
            .lay_out(props)
            .scroll(position, self.height, delta)
    }

    fn more_below(&mut self, session: &Session, position: Position) -> bool {
        let props = self.props(session);
        self.cache.lay_out(props).more_below(position, self.height)
    }

    /// Scrolls up from the end until the first row holding `needle` is at the top.
    fn hold(&mut self, session: &Session, needle: &str) -> Position {
        let all = self.all(session);
        let row = all
            .iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?} in {all:?}"));
        self.hold_row(session, row)
    }

    /// Scrolls up from the end until row `row` of the whole transcript is at the top.
    fn hold_row(&mut self, session: &Session, row: usize) -> Position {
        let end = self.all(session).len() - usize::from(self.height);
        assert!(row < end, "row {row} is within the last window");
        let position = self.scroll(session, Position::Latest, row as isize - end as isize);
        assert_ne!(position, Position::Latest);
        position
    }

    #[track_caller]
    fn assert_top(&mut self, session: &Session, position: Position, needle: &str) {
        let rows = self.rows(session, position);
        assert!(rows[0].contains(needle), "top is not {needle:?}: {rows:?}");
    }
}

/// Every width the drawn rows are compared at, from one too narrow for a gutter.
const WIDTHS: [u16; 5] = [1, 9, 20, 41, 100];

#[test]
fn draws_the_rows_the_block_renderer_draws() {
    let skill = ToolItem::fixture(
        "skill",
        r#"{"name":"review","arguments":"all of it"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            String::new(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("skill"));
    let shell_id = Uuid::new_v4();
    let shell = ToolItem::fixture(
        "shell",
        r#"{"command":"make everything"}"#,
        ToolItemStatus::Running,
        None,
    )
    .with_id(shell_id);
    let message = DelegatedMessageTurn::for_test(
        MessageContent::Text("and also the other one".into()),
        DelegatedMessageStatus::Delivered,
    );
    let mut session = child(vec![
        Turn::User(
            UserTurn::for_test(
                Uuid::new_v4(),
                at(),
                &["please review 日本語 code\nsecond line"],
                UserTurnStatus::Done,
            )
            .with_tool_item(skill),
        ),
        assistant(
            TurnStatus::Finalized,
            vec![
                Item::Reasoning(ReasoningItem::new("hmm", ReasoningItemStatus::Completed)),
                says("I will read the files first, all of them.\n\nThen report."),
                call("read", "a.rs", ToolItemStatus::Completed, "one\ntwo"),
                call("read", "a.rs", ToolItemStatus::Completed, "one\ntwo"),
                call("edit", "b.rs", ToolItemStatus::Completed, "-a\n+b"),
            ],
        ),
        Turn::Summary(SummaryTurn::for_test(at(), "a summary draws nothing")),
        Turn::DelegatedMessage(message),
        result("parser", ResultDeliveryState::Accepted),
        assistant(TurnStatus::Streaming, vec![Item::Tool(shell)]),
    ]);
    session.live_mut().set_tool_progress(
        shell_id,
        ToolProgress {
            text: String::new(),
            data: Some(Box::new(serde_json::json!({
                "chunks": [{ "stdout": "a line of output much wider than the view\nb\nc\nd\n" }],
                "lines": 4
            }))),
            started_at: DateTime::from_timestamp(1_000, 0),
        },
    );

    let mut view = View::new(u16::MAX);
    view.clock_secs = Some(1_014);
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        for width in WIDTHS {
            view.width = width;
            view.verbosity = verbosity;
            let rendered = render_session_cached(
                &(&session).into(),
                RenderContext {
                    theme: &view.theme,
                    width,
                    thinking_tick: 0,
                    verbosity,
                    last_queued: None,
                },
                &tool_progress_output(&(&session).into(), Some(1_014)),
                true,
                &mut TurnRenderCache::default(),
            );
            let mut props = view.props(&session);
            props.opened = None;
            let rows = view.cache.lay_out(props).rows(Position::Latest, u16::MAX);
            assert_eq!(
                rows,
                rendered.range(0..rendered.len()),
                "width {width}, {verbosity:?}"
            );
        }
    }
}

#[test]
fn follows_new_output() {
    let mut session = session_of(vec![user("go"), answer(&numbered("first", 5))]);
    let mut view = View::new(3);

    assert_eq!(
        view.rows(&session, Position::Latest),
        ["  first 3", "  first 4", "  first 5"]
    );
    assert!(!view.more_below(&session, Position::Latest));

    push(&mut session, answer(&numbered("second", 2)));
    assert_eq!(
        view.rows(&session, Position::Latest),
        ["", "⏺ second 1", "  second 2"]
    );
}

#[test]
fn scrolling_to_the_end_follows_again() {
    let session = session_of(vec![answer(&numbered("line", 9))]);
    let mut view = View::new(3);

    let held = view.scroll(&session, Position::Latest, -4);
    view.assert_top(&session, held, "line 3");
    assert!(view.more_below(&session, held));
    let held = view.scroll(&session, held, 1);
    view.assert_top(&session, held, "line 4");
    assert_eq!(view.scroll(&session, held, 3), Position::Latest);
    // Past the top stays at the top.
    let top = view.scroll(&session, held, -100);
    view.assert_top(&session, top, "line 1");

    // With everything in view there is nothing to hold.
    let mut tall = View::new(20);
    assert_eq!(
        tall.scroll(&session, Position::Latest, -10),
        Position::Latest
    );
}

#[test]
fn holds_the_text_while_a_turn_streams() {
    let mut session = session_of(vec![
        answer(&numbered("old", 6)),
        assistant(TurnStatus::Streaming, vec![says("new 1")]),
    ]);
    let mut view = View::new(3);
    let held = view.hold(&session, "old 3");
    let shown = view.rows(&session, held);

    append_text(&mut session, 1, 0, &numbered("\nnew", 30));

    assert_eq!(view.rows(&session, held), shown);
    assert!(view.more_below(&session, held));
}

#[test]
fn holds_a_wrapped_row_of_a_thought_while_it_pulses_grows_and_completes() {
    let words = |range: std::ops::RangeInclusive<usize>| {
        range
            .map(|index| format!("w{index:03}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let thought = ReasoningItem::new(words(1..=40), ReasoningItemStatus::Running);
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![Item::Reasoning(thought)],
    )]);
    let mut view = View::new(2);
    view.width = 20;
    // The blank frame of the pulse.
    view.thinking_tick = 2;
    let held = view.hold_row(&session, 3);
    let top = view.rows(&session, held)[0].clone();

    view.thinking_tick = 0;
    assert_eq!(view.rows(&session, held)[0], top, "pulsed");

    apply_reasoning_summary(&mut session, None, &format!(" {}", words(41..=60))).unwrap();
    assert_eq!(view.rows(&session, held)[0], top, "grown");

    apply_complete_reasoning(&mut session, None, Vec::new(), Vec::new(), None).unwrap();
    assert_eq!(view.rows(&session, held)[0], top, "completed");
}

#[test]
fn holds_the_text_while_an_earlier_card_grows() {
    let id = Uuid::new_v4();
    let read = |status, output: &str| {
        let Item::Tool(tool) = call("read", "a.rs", status, output) else {
            unreachable!()
        };
        Item::Tool(tool.with_id(id))
    };
    let mut session = session_of(vec![
        assistant(
            TurnStatus::Streaming,
            vec![read(ToolItemStatus::Running, "")],
        ),
        answer(&numbered("below", 8)),
    ]);
    let mut view = View::new(3);
    view.verbosity = Verbosity::Verbose;
    let held = view.hold(&session, "below 4");
    let shown = view.rows(&session, held);
    let before = view.all(&session).len();

    edit_items(&mut session, 0, |items| {
        items.set(
            0,
            Arc::new(read(ToolItemStatus::Completed, &numbered("output", 4))),
        );
    });

    assert!(view.all(&session).len() > before);
    assert_eq!(view.rows(&session, held), shown);
}

#[test]
fn holds_the_text_when_a_question_is_answered() {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]}
    ]})
    .to_string();
    let asked = ToolItem::fixture("question", input, ToolItemStatus::Pending, None);
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![Item::Tool(asked.clone()), says(&numbered("after", 8))],
    )]);
    let mut view = View::new(3);
    let held = view.hold(&session, "after 4");
    let shown = view.rows(&session, held);
    let before = view.all(&session).len();

    // The answered card appears above the text, as a block in front of it.
    let reply = miso_core::tool::ToolResult::from_execution(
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
    edit_items(&mut session, 0, |items| {
        items.set(0, Arc::new(Item::Tool(asked.with_result(reply))));
    });

    assert!(view.all(&session).len() > before);
    assert_eq!(view.rows(&session, held), shown);
}

#[test]
fn holds_the_following_text_when_a_delivered_result_moves() {
    let pending = ResultDeliveryState::Pending;
    let start = session_of(vec![
        answer(&numbered("above", 4)),
        result("first", pending),
        result("second", pending),
        answer(&numbered("after", 8)),
    ]);
    let delivered = |session: &Session| {
        let mut session = session.clone();
        apply_certain_decider(&mut session, |session| session.select_child_results());
        session
    };
    let moved = delivered(&start);
    assert_eq!(
        moved.turns().back().unwrap().id(),
        start.turns()[2].id(),
        "both results move to the end"
    );
    let mut view = View::new(3);

    // Reading a result that moves away holds what followed it, past the other one that moves.
    for label in ["first", "second"] {
        let held = view.hold(&start, label);
        view.assert_top(&moved, held, "after 1");
    }
    // Text on either side of it stays.
    for needle in ["above 2", "after 3"] {
        let held = view.hold(&start, needle);
        view.assert_top(&moved, held, needle);
    }
}

#[test]
fn holds_the_following_text_when_a_result_reverts_and_then_moves() {
    let submitting = ResultDeliveryState::Submitting;
    let mut session = session_of(vec![
        answer(&numbered("above", 4)),
        result("parser", submitting),
        answer(&numbered("after", 8)),
    ]);
    let mut view = View::new(3);
    let held = view.hold(&session, "parser");

    // The submission fails, and the result is delivered again behind a later turn.
    apply_certain_decider(&mut session, |session| session.revert_child_results());
    push(&mut session, user("a new question"));
    apply_certain_decider(&mut session, |session| session.select_child_results());

    view.assert_top(&session, held, "after 1");
}

#[test]
fn holds_what_took_a_moved_results_place_when_nothing_followed_it() {
    let mut session = session_of(vec![
        answer(&numbered("above", 4)),
        result("parser", ResultDeliveryState::Pending),
    ]);
    let mut view = View::new(1);
    // The blank row above the last result: nothing follows the entry it belongs to.
    let held = view.scroll(&session, Position::Latest, -1);
    assert_eq!(view.rows(&session, held), [""]);

    push(&mut session, answer("a new answer"));
    apply_certain_decider(&mut session, |session| session.select_child_results());

    assert_eq!(view.rows(&session, held), [""]);
    let next = view.scroll(&session, held, 1);
    view.assert_top(&session, next, "a new answer");
}

#[test]
fn holds_the_text_when_repeats_fold() {
    let read = || call("read", "a.rs", ToolItemStatus::Completed, "x");
    let mut session = session_of(vec![
        assistant(
            TurnStatus::Streaming,
            vec![says(&numbered("intro", 3)), read()],
        ),
        answer(&numbered("below", 6)),
    ]);
    let mut view = View::new(3);
    let held = view.hold(&session, "read(a.rs)");

    edit_items(&mut session, 0, |items| {
        items.push_back(Arc::new(read()));
        items.push_back(Arc::new(read()));
    });

    view.assert_top(&session, held, "read(a.rs) ×3");
}

#[test]
fn holds_the_following_text_when_an_empty_thought_disappears() {
    let thought = ReasoningItem::new("", ReasoningItemStatus::Running);
    let mut session = session_of(vec![
        answer("above"),
        assistant(
            TurnStatus::Streaming,
            vec![Item::Reasoning(thought), says(&numbered("after", 8))],
        ),
    ]);
    let mut view = View::new(3);
    let held = view.hold_row(&session, 2);

    // A thought that completes empty draws no block at all.
    edit_items(&mut session, 1, |items| {
        items.remove(0);
    });

    view.assert_top(&session, held, "after 1");
}

#[test]
fn a_blank_row_at_the_top_stays_above_the_entry_below_it() {
    let mut session = session_of(vec![
        answer(&numbered("above", 4)),
        answer(&numbered("below", 4)),
    ]);
    let mut view = View::new(3);
    let held = view.hold_row(&session, 4);
    assert_eq!(view.rows(&session, held), ["", "⏺ below 1", "  below 2"]);

    // Text above growing does not move it.
    append_text(&mut session, 0, 0, "\nabove 5\nabove 6");
    assert_eq!(view.rows(&session, held), ["", "⏺ below 1", "  below 2"]);

    // One row on is the first row of the entry's text.
    let held = view.scroll(&session, held, 1);
    view.assert_top(&session, held, "below 1");
}

#[test]
fn resize_and_verbosity_keep_the_text_at_the_top() {
    let prose = (1..=8)
        .map(|index| format!("paragraph {index} with enough words to wrap when it is narrow"))
        .collect::<Vec<_>>()
        .join("\n");
    let session = session_of(vec![
        answer(&numbered("above", 3)),
        assistant(
            TurnStatus::Finalized,
            vec![
                call(
                    "read",
                    "a.rs",
                    ToolItemStatus::Completed,
                    &numbered("output", 4),
                ),
                says(&prose),
            ],
        ),
    ]);
    let mut view = View::new(2);
    let held = view.hold(&session, "paragraph 5");

    for width in [20, 33, 100] {
        view.width = width;
        view.assert_top(&session, held, "paragraph 5");
    }
    view.verbosity = Verbosity::Verbose;
    view.assert_top(&session, held, "paragraph 5");

    // A row of a card body that Normal Mode does not draw falls back to what is left of the card.
    let held = view.hold(&session, "output 3");
    view.verbosity = Verbosity::Normal;
    view.assert_top(&session, held, "read(a.rs)");
}

#[test]
fn a_resize_keeps_a_continuation_row_at_the_top() {
    let words = (1..=60)
        .map(|index| format!("word{index:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    let session = session_of(vec![answer(&words), answer("below")]);
    let mut view = View::new(2);
    view.width = 20;
    let held = view.hold(&session, "word21");

    for width in [33, 100, 20] {
        view.width = width;
        view.assert_top(&session, held, "word21");
    }
}

#[test]
fn a_row_under_a_cut_line_is_held_across_widths() {
    let id = Uuid::new_v4();
    let shell = ToolItem::fixture(
        "shell",
        r#"{"command":"make"}"#,
        ToolItemStatus::Running,
        None,
    )
    .with_id(id);
    let mut session = session_of(vec![
        assistant(TurnStatus::Streaming, vec![Item::Tool(shell)]),
        answer(&numbered("below", 6)),
    ]);
    let long = "a long line of output that a narrow view cuts short";
    session.live_mut().set_tool_progress(
        id,
        ToolProgress {
            text: format!("{long}\nsecond line\nthird line\n"),
            data: None,
            started_at: None,
        },
    );
    let mut view = View::new(3);
    view.width = 20;
    let held = view.hold(&session, "third line");

    for width in [80, 14, 20] {
        view.width = width;
        view.assert_top(&session, held, "third");
    }
}

#[test]
fn a_running_shell_timer_advances() {
    let id = Uuid::new_v4();
    let shell = ToolItem::fixture(
        "shell",
        r#"{"command":"make"}"#,
        ToolItemStatus::Running,
        None,
    )
    .with_id(id);
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![Item::Tool(shell)],
    )]);
    session.live_mut().set_tool_progress(
        id,
        ToolProgress {
            text: "working\n".into(),
            data: None,
            started_at: DateTime::from_timestamp(1_000, 0),
        },
    );
    let mut view = View::new(3);

    for (clock, timer) in [(1_014, "(14s)"), (1_015, "(15s)")] {
        view.clock_secs = Some(clock);
        let rows = view.all(&session);
        assert!(rows.iter().any(|row| row.contains(timer)), "{rows:?}");
    }
}

#[test]
fn an_unrelated_publish_lays_nothing_out_again() {
    let mut session = child(vec![
        user("go"),
        answer("done"),
        assistant(TurnStatus::Streaming, vec![says("more")]),
    ]);
    session
        .live_mut()
        .set_error(AgentError::Other("boom".into()));
    let mut view = View::new(10);
    let same = |a: &[_], b: &[_]| a.iter().zip(b).map(|(a, b)| Arc::ptr_eq(a, b)).collect();
    let first = layouts(&mut view, &session);

    session
        .todos_mut_for_test()
        .push_back(miso_core::todo::TodoItem {
            content: "unrelated".into(),
            status: miso_core::todo::TodoStatus::Todo,
        });
    let second = layouts(&mut view, &session);
    let kept: Vec<bool> = same(&first, &second);
    assert_eq!(kept, [true; 5], "assignment, three turns and the error");

    // Only the turn that changed is laid out again.
    append_text(&mut session, 2, 0, " and more");
    let third = layouts(&mut view, &session);
    let kept: Vec<bool> = same(&second, &third);
    assert_eq!(kept, [true, true, true, false, true]);
}

#[test]
fn a_childs_error_row_is_an_entry() {
    let mut session = child(vec![answer(&numbered("line", 5))]);
    session
        .live_mut()
        .set_error(AgentError::Other("boom".into()));
    let mut view = View::new(1);

    assert!(view.rows(&session, Position::Latest)[0].contains("boom"));
    // Scrolled off the end and back onto it, it is held like any other entry.
    let mut tall = View::new(2);
    let rows = tall.all(&session);
    assert!(rows[0].starts_with("> Assignment"), "{rows:?}");
    assert!(rows.last().unwrap().contains("boom"), "{rows:?}");

    let held = view.scroll(&session, Position::Latest, -1);
    view.assert_top(&session, held, "line 5");
    push(&mut session, answer("next"));
    view.assert_top(&session, held, "line 5");

    // A root says its error elsewhere.
    let mut root = session_of(vec![answer("line")]);
    root.live_mut().set_error(AgentError::Other("boom".into()));
    let rows = view.all(&root);
    assert!(rows.iter().all(|row| !row.contains("boom")), "{rows:?}");
}

#[test]
fn a_child_fills_the_view_with_its_transcript_and_error() {
    let mut session = child(Vec::new());
    session
        .live_mut()
        .set_error(AgentError::Other("boom".into()));
    let mut view = View::new(6);

    let shown = view.rows(&session, Position::Latest);
    assert!(shown.iter().any(|row| row.contains("boom")), "{shown:?}");
    assert!(
        shown[0].starts_with("> Assignment"),
        "the prompt is the first row, with no title above it: {shown:?}"
    );
    let all = view.all(&session);
    view.height = 2;
    assert_eq!(
        view.rows(&session, Position::Latest),
        all[all.len() - 2..],
        "the view is the whole height"
    );
}

/// The layouts `view` holds, which are the same allocations until one is laid out again.
// review-decision: Retain layout identity checks because identical rows and search results can hide a rebuild. Reconsider if the cache exposes per-turn reuse through its public output.
fn layouts(view: &mut View, session: &Session) -> Vec<Arc<TextLayout>> {
    let props = view.props(session);
    view.cache.lay_out(props).layouts().cloned().collect()
}

fn all_same(a: &[Arc<TextLayout>], b: &[Arc<TextLayout>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b))
}

#[test]
fn an_idle_tick_lays_nothing_out_again() {
    let running = child(vec![answer("done")]);
    let mut view = View::new(6);
    let first = layouts(&mut view, &running);

    view.thinking_tick = 2;

    assert!(all_same(&first, &layouts(&mut view, &running)));
}

#[test]
fn drawing_twice_with_equal_props_gives_the_same_rows_and_lays_nothing_out_again() {
    let running = child(vec![answer("done")]);
    let mut view = View::new(6);
    let first = layouts(&mut view, &running);
    let rows = view.rows(&running, Position::Latest);

    assert!(all_same(&first, &layouts(&mut view, &running)));
    assert_eq!(view.rows(&running, Position::Latest), rows);
}

/// The block of a turn's responses is named by its first, so another response leaves a row of it
/// found.
#[test]
fn holds_a_row_of_an_answer_as_another_response_joins_it() {
    let mut session = session_of(vec![
        answer(&numbered("old", 6)),
        assistant(
            TurnStatus::Streaming,
            vec![says(&numbered("first", 4)), says(&numbered("\nsecond", 4))],
        ),
    ]);
    let mut view = View::new(3);
    let held = view.hold(&session, "first 2");

    edit_items(&mut session, 1, |items| {
        items.push_back(Arc::new(says(&numbered("\nthird", 4))));
    });

    view.assert_top(&session, held, "first 2");
}

#[test]
fn the_banner_is_the_first_entry_and_outlives_a_change_of_width() {
    let mut view = View::new(3);
    view.cache.set_banner(vec![
        Line::default(),
        Line::from("a banner line that a narrow view cuts"),
        Line::default(),
    ]);
    let session = session_of(vec![answer(&numbered("old", 6))]);

    // Its own blank row stands the first turn off it.
    let all = view.all(&session);
    assert_eq!(
        all[1..4],
        ["a banner line that a narrow view cuts", "", "⏺ old 1"]
    );
    let held = view.hold(&session, "banner");

    view.width = 10;
    view.theme = crate::theme::resolve("dracula");
    view.assert_top(&session, held, "a banner");
    // Still one row: the draw clips it at the view's top.
    assert_eq!(view.all(&session)[2], "");
}

/// A row of a turn that is gone, with nothing after it, is not sent up to the banner.
#[test]
fn a_held_row_with_neither_its_turn_nor_a_neighbour_shows_the_live_end() {
    let mut view = View::new(2);
    view.cache
        .set_banner(vec![Line::from("banner"), Line::default()]);
    let mut session = session_of(vec![answer(&numbered("gone", 6))]);
    let held = view.hold(&session, "gone 3");

    session.turns_mut_for_test().clear();
    push(&mut session, answer(&numbered("new", 6)));

    view.assert_top(&session, held, "new 5");
}

#[test]
fn every_row_is_the_whole_transcript_however_far_past_a_view_it_goes() {
    let text = (1..=70_000)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut session = Session::new();
    session.turns_mut_for_test().push(answer(&text));
    let mut cache = TranscriptCache::default();
    cache.set_banner(vec![Line::from("banner")]);

    let rows = cache.every_row(TranscriptProps {
        session: session.into(),
        theme: default_theme(),
        width: 80,
        thinking_tick: 0,
        verbosity: Verbosity::Normal,
        clock_secs: None,
        thinking_clock_secs: None,
        opened: Some(Arc::default()),
        send_key: None,
        edges: Default::default(),
    });

    assert_eq!(rows.len(), 70_001);
    assert_eq!(rows[0].to_string(), "banner");
    assert!(rows[1].to_string().contains("line 1"));
    assert!(rows[70_000].to_string().contains("line 70000"));
}
