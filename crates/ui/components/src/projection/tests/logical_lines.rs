//! Fixed output of the wrap, span by span and style by style, so that a change to how lines are
//! built cannot move a cell.

use super::*;
use crate::agent_header::final_line;
use crate::theme::UiTheme;
use miso_core::types::{ResultAttribution, ResultDeliveryState, RunOutcome};
use ratatui::style::{Color, Style};

const WIDTHS: [u16; 4] = [0, 1, 20, 80];

/// The styles the snapshots tell apart, each with its own colour, so a swapped style shows.
fn theme() -> UiTheme {
    let mut theme = default_theme();
    for (_, style, field) in tagged(&mut theme) {
        *field = style;
    }
    theme
}

fn tagged(theme: &mut UiTheme) -> [(char, Style, &mut Style); 15] {
    let style = |index| Style::default().fg(Color::Indexed(index));
    [
        ('M', style(1), &mut theme.muted),
        ('B', style(2), &mut theme.user_block),
        ('U', style(3), &mut theme.user_block_text),
        ('P', style(4), &mut theme.item_card_prefix),
        ('C', style(5), &mut theme.item_card_body),
        ('T', style(6), &mut theme.thinking_accent),
        ('S', style(7), &mut theme.shell_accent),
        ('r', style(8), &mut theme.read_accent),
        ('E', style(9), &mut theme.edit_accent),
        ('R', style(10), &mut theme.pre_text),
        ('A', style(11), &mut theme.diff_add),
        ('D', style(12), &mut theme.diff_delete),
        ('K', style(13), &mut theme.badge_ok),
        ('X', style(14), &mut theme.badge_bad),
        ('Q', style(15), &mut theme.accent_bold),
    ]
}

fn tag(style: Style) -> String {
    if style == Style::default() {
        return "_".to_string();
    }
    tagged(&mut theme())
        .iter()
        .find(|(_, known, _)| *known == style)
        .map_or_else(
            || format!("{{{:?} on {:?}}}", style.fg, style.bg),
            |(tag, ..)| tag.to_string(),
        )
}

/// One row as its line style and `tag[content]` per span, long runs of spaces as `·count`.
fn row(line: &Line<'static>) -> String {
    let spans: String = line
        .spans
        .iter()
        .map(|span| format!("{}[{}]", tag(span.style), squeeze(&span.content)))
        .collect();
    format!("{}:{spans}", tag(line.style))
}

fn squeeze(text: &str) -> String {
    let mut out = String::new();
    let mut spaces = 0;
    for ch in text.chars().map(Some).chain([None]) {
        if ch == Some(' ') {
            spaces += 1;
            continue;
        }
        if spaces > 4 {
            out.push_str(&format!("·{spaces}"));
        } else {
            out.push_str(&" ".repeat(spaces));
        }
        spaces = 0;
        out.extend(ch);
    }
    out
}

fn snapshot(render: impl Fn(u16) -> Vec<Line<'static>>) -> String {
    let mut out = String::new();
    for width in WIDTHS {
        out.push_str(&format!("== {width}\n"));
        let rows: Vec<String> = render(width).iter().map(row).collect();
        // One cell wide is one row per character, so those rows share a line.
        out.push_str(&rows.join(if width == 1 { " " } else { "\n" }));
        out.push('\n');
    }
    out
}

fn final_lines(attribution: &ResultAttribution, theme: &UiTheme, width: u16) -> Vec<Line<'static>> {
    final_line(attribution, theme, width).rows(width)
}

#[track_caller]
fn assert_rows(actual: String, expected: &str) {
    assert!(
        actual == expected.trim_start_matches('\n'),
        "rows changed:\n{actual}"
    );
}

fn assert_blocks(blocks: Vec<RenderBlock>, verbosity: Verbosity, expected: &str) {
    let blocks = RenderedBlocks { blocks };
    assert_rows(
        snapshot(|width| render_blocks_to_lines(&blocks, &theme(), width, verbosity)),
        expected,
    );
}

fn card(kind: ItemKind, title: &str, body: Vec<RenderedContentBlock>) -> ItemCard {
    ItemCard {
        marker: CardMarker::Item,
        kind,
        title: title.to_string(),
        summary: None,
        badge: None,
        body,
        tail: None,
        body_in_normal: false,
        repeat: Repeat::Single,
    }
}

fn paragraph(text: &str) -> RenderedContentBlock {
    RenderedContentBlock::Paragraph(ParagraphBlock {
        text: text.to_string(),
    })
}

fn pre(lines: &[(&str, RenderedPreLineKind)]) -> RenderedContentBlock {
    RenderedContentBlock::Pre(PreBlock {
        lines: lines
            .iter()
            .map(|(text, kind)| RenderedPreLine {
                text: text.to_string(),
                kind: *kind,
            })
            .collect(),
    })
}

fn shell_card(tail: ShellTail) -> RenderBlock {
    RenderBlock::ItemCard(ItemCard {
        summary: Some("make".to_string()),
        badge: Some(BadgeRender {
            text: "running".to_string(),
            tone: BadgeTone::Ok,
        }),
        tail: Some(tail),
        ..card(ItemKind::Shell, "bash", Vec::new())
    })
}

#[test]
fn shell_cards_cut_their_tail_to_fit() {
    assert_blocks(
        vec![
            shell_card(ShellTail {
                lines: vec!["one".to_string(), "a longer line of output".to_string()],
                earlier_lines: 2,
                elapsed_secs: Some(14),
            }),
            shell_card(ShellTail {
                elapsed_secs: Some(3),
                ..ShellTail::default()
            }),
        ],
        Verbosity::Verbose,
        r#"
== 0
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]
_:C[  ⎿  ]M[... 2 earlier lines]
_:C[·5]R[one]
_:C[·5]R[a longer line of output]M[  (14s)]
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]
_:C[  ⎿  ]M[(3s)]
== 1
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)] _:C[  ⎿  ]M[.] _:C[·5]R[o] _:C[·5]R[a]M[  (14s)] _:K[⏺]_[ ]S[bash]C[(]C[make]C[)] _:C[  ⎿  ]M[(3s)]
== 20
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]_[·8]
_:C[  ⎿  ]M[... 2 earlier ]_[ ]
_:C[·5]R[one]_[·12]
_:C[·5]R[a longe]M[  (14s)]_[ ]
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]_[·8]
_:C[  ⎿  ]M[(3s)]_[·11]
== 80
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]_[·68]
_:C[  ⎿  ]M[... 2 earlier lines]_[·56]
_:C[·5]R[one]_[·72]
_:C[·5]R[a longer line of output]M[  (14s)]_[·45]
_:K[⏺]_[ ]S[bash]C[(]C[make]C[)]_[·68]
_:C[  ⎿  ]M[(3s)]_[·71]
"#,
    );
}

#[test]
fn card_bodies_wrap_under_their_gutter_and_count_hidden_lines() {
    assert_blocks(
        vec![
            RenderBlock::ItemCard(card(
                ItemKind::Read,
                "read",
                vec![
                    paragraph("\nalpha beta gamma delta\n\nfour\nfive\nsix\nseven"),
                    paragraph("late"),
                ],
            )),
            RenderBlock::ItemCard(card(
                ItemKind::Thinking,
                "hm\n\nlong thoughts, wrapped by character",
                Vec::new(),
            )),
        ],
        Verbosity::Verbose,
        r#"
== 0
_:P[⏺]_[ ]r[read]
_:
_:C[    alpha beta gamma delta]
_:
_:C[    four]
_:C[    five]
_:
_:M[    ]M[... 3 lines hidden]
_:T[hm]
_:T[]
_:T[long thoughts, wrapped by character]
== 1
_:P[⏺]_[ ]r[read] _:_[ ] _:C[    a] _:C[    l] _:C[    p] _:C[    h] _:C[    a] _:C[    b] _:C[    e] _:C[    t] _:C[    a] _:C[    g] _:C[    a] _:C[    m] _:C[    m] _:C[    a] _:C[    d] _:C[    e] _:C[    l] _:C[    t] _:C[    a] _:_[ ] _:C[    f] _:C[    o] _:C[    u] _:C[    r] _:C[    f] _:C[    i] _:C[    v] _:C[    e] _:_[ ] _:M[    ]M[... 3 lines hidden] _:T[h] _:T[m] _:T[]T[ ] _:T[l] _:T[o] _:T[n] _:T[g] _:T[ ] _:T[t] _:T[h] _:T[o] _:T[u] _:T[g] _:T[h] _:T[t] _:T[s] _:T[,] _:T[ ] _:T[w] _:T[r] _:T[a] _:T[p] _:T[p] _:T[e] _:T[d] _:T[ ] _:T[b] _:T[y] _:T[ ] _:T[c] _:T[h] _:T[a] _:T[r] _:T[a] _:T[c] _:T[t] _:T[e] _:T[r]
== 20
_:P[⏺]_[ ]r[read]_[·14]
_:_[·20]
_:C[    alpha beta ]_[·5]
_:C[    gamma delta]_[·5]
_:_[·20]
_:C[    four]_[·12]
_:C[    five]_[·12]
_:_[·20]
_:M[    ]M[... 3 lines hidden]
_:T[hm]T[·18]
_:T[]T[·20]
_:T[long thoughts, wrap]T[ ]
_:T[ped by character]T[    ]
== 80
_:P[⏺]_[ ]r[read]_[·74]
_:_[·80]
_:C[    alpha beta gamma delta]_[·54]
_:_[·80]
_:C[    four]_[·72]
_:C[    five]_[·72]
_:_[·80]
_:M[    ]M[... 3 lines hidden]_[·58]
_:T[hm]T[·78]
_:T[]T[·80]
_:T[long thoughts, wrapped by character]T[·45]
"#,
    );
}

#[test]
fn normal_runs_draw_their_last_header() {
    let repeated = |repeat| {
        RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::User,
            repeat,
            ..card(ItemKind::Read, "read", vec![paragraph("body")])
        })
    };
    assert_blocks(
        vec![
            repeated(Repeat::Folded),
            repeated(Repeat::Last {
                count: 2,
                tone: BadgeTone::Bad,
            }),
        ],
        Verbosity::Normal,
        r#"
== 0
_:X[>]_[ ]r[read]C[ ×2]
== 1
_:X[>]_[ ]r[read]C[ ×2]
== 20
_:X[>]_[ ]r[read]C[ ×2]_[·11]
== 80
_:X[>]_[ ]r[read]C[ ×2]_[·71]
"#,
    );
}

#[test]
fn diffs_wrap_by_character() {
    use RenderedPreLineKind::{Add, Context, Delete};
    assert_blocks(
        vec![RenderBlock::ItemCard(card(
            ItemKind::Edit,
            "edit",
            vec![pre(&[
                ("", Context),
                (" fn main() {", Context),
                ("-    old();", Delete),
                ("+    a_much_longer_call(with, arguments);", Add),
            ])],
        ))],
        Verbosity::Verbose,
        r#"
== 0
_:P[⏺]_[ ]E[edit]
_:R[  - ]
_:R[·5fn main() {]
_:D[    -    old();]
_:A[    +    a_much_longer_call(with, arguments);]
== 1
_:P[⏺]_[ ]E[edit] _:R[  - ] _:R[·5] _:R[    f] _:R[    n] _:R[·5] _:R[    m] _:R[    a] _:R[    i] _:R[    n] _:R[    (] _:R[    )] _:R[·5] _:R[    {] _:D[    -] _:D[·5] _:D[·5] _:D[·5] _:D[·5] _:D[    o] _:D[    l] _:D[    d] _:D[    (] _:D[    )] _:D[    ;] _:A[    +] _:A[·5] _:A[·5] _:A[·5] _:A[·5] _:A[    a] _:A[    _] _:A[    m] _:A[    u] _:A[    c] _:A[    h] _:A[    _] _:A[    l] _:A[    o] _:A[    n] _:A[    g] _:A[    e] _:A[    r] _:A[    _] _:A[    c] _:A[    a] _:A[    l] _:A[    l] _:A[    (] _:A[    w] _:A[    i] _:A[    t] _:A[    h] _:A[    ,] _:A[·5] _:A[    a] _:A[    r] _:A[    g] _:A[    u] _:A[    m] _:A[    e] _:A[    n] _:A[    t] _:A[    s] _:A[    )] _:A[    ;]
== 20
_:P[⏺]_[ ]E[edit]_[·14]
_:R[  - ]_[·16]
_:R[·5fn main() {]_[    ]
_:D[    -    old();]_[·5]
_:A[    +    a_much_lon]_[ ]
_:A[    ger_call(with, ]_[ ]
_:A[    arguments);]_[·5]
== 80
_:P[⏺]_[ ]E[edit]_[·74]
_:R[  - ]_[·76]
_:R[·5fn main() {]_[·64]
_:D[    -    old();]_[·65]
_:A[    +    a_much_longer_call(with, arguments);]_[·35]
"#,
    );
}

#[test]
fn user_blocks_fill_their_row() {
    let user = |text: &str, queued| {
        RenderBlock::UserBlock(UserBlock {
            texts: vec![text.to_string()],
            state: if queued {
                UserBlockState::Queued(None)
            } else {
                UserBlockState::Sent
            },
        })
    };
    assert_blocks(
        vec![
            user("fix the\tbug in the parser\n\nplease", false),
            user("later", true),
        ],
        Verbosity::Verbose,
        r#"
== 0
B:U[> fix the bug in the parser]
B:U[  ]
B:U[  please]
B:M[> later]
== 1
B:U[> f] B:U[  i] B:U[  x] B:U[   ] B:U[  t] B:U[  h] B:U[  e] B:U[   ] B:U[  b] B:U[  u] B:U[  g] B:U[   ] B:U[  i] B:U[  n] B:U[   ] B:U[  t] B:U[  h] B:U[  e] B:U[   ] B:U[  p] B:U[  a] B:U[  r] B:U[  s] B:U[  e] B:U[  r] B:U[  ] B:U[  p] B:U[  l] B:U[  e] B:U[  a] B:U[  s] B:U[  e] B:M[> l] B:M[  a] B:M[  t] B:M[  e] B:M[  r]
== 20
B:U[> fix the bug in th ]
B:U[  e parser·10]
B:U[·20]
B:U[  please·12]
B:M[> later·13]
== 80
B:U[> fix the bug in the parser·53]
B:U[·80]
B:U[  please·72]
B:M[> later·73]
"#,
    );
}

#[test]
fn wide_and_zero_width_characters_wrap_by_cells() {
    let text = "日本語の 長い文章です e\u{301}tude 👍👍";
    assert_blocks(
        vec![
            RenderBlock::UserBlock(UserBlock {
                texts: vec![text.to_string()],
                state: UserBlockState::Sent,
            }),
            RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![
                    paragraph(text),
                    pre(&[(text, RenderedPreLineKind::Context)]),
                ],
            }),
        ],
        Verbosity::Verbose,
        r#"
== 0
B:U[> 日本語の 長い文章です étude 👍👍]
_:C[⏺ 日本語の 長い文章です étude 👍👍]
_:R[⏺ 日本語の 長い文章です étude 👍👍]
== 1
B:U[> 日] B:U[  本] B:U[  語] B:U[  の] B:U[   ] B:U[  長] B:U[  い] B:U[  文] B:U[  章] B:U[  で] B:U[  す] B:U[   ] B:U[  é] B:U[  t] B:U[  u] B:U[  d] B:U[  e] B:U[   ] B:U[  👍] B:U[  👍] _:C[⏺ 日] _:C[  本] _:C[  語] _:C[  の] _:C[  長] _:C[  い] _:C[  文] _:C[  章] _:C[  で] _:C[  す] _:C[  é] _:C[  t] _:C[  u] _:C[  d] _:C[  e] _:C[  👍] _:C[  👍] _:R[⏺ 日] _:R[  本] _:R[  語] _:R[  の] _:R[   ] _:R[  長] _:R[  い] _:R[  文] _:R[  章] _:R[  で] _:R[  す] _:R[   ] _:R[  é] _:R[  t] _:R[  u] _:R[  d] _:R[  e] _:R[   ] _:R[  👍] _:R[  👍]
== 20
B:U[> 日本語の 長い文章 ]
B:U[  です étude 👍👍   ]
_:C[⏺ 日本語の ]_[·9]
_:C[  長い文章です ]_[·5]
_:C[  étude 👍👍]_[·8]
_:R[⏺ 日本語の 長い文章]_[ ]
_:R[  です étude 👍👍]_[   ]
== 80
B:U[> 日本語の 長い文章です étude 👍👍·46]
_:C[⏺ 日本語の 長い文章です étude 👍👍]_[·46]
_:R[⏺ 日本語の 長い文章です étude 👍👍]_[·46]
"#,
    );
}

#[test]
fn delegated_results_are_one_fitted_header() {
    let outcomes = [
        (
            RunOutcome::Completed {
                response: "done".into(),
            },
            "_:K[⏺ ]_[completed]",
        ),
        (
            RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: String::new(),
            },
            "_:X[⏺ ]_[failed]",
        ),
    ];
    for ((outcome, narrow), expected) in outcomes.into_iter().zip([
        r#"
== 0
_:K[⏺ ]{Some(White) on Some(Blue)}[ general ]_[ Inspect the 日本 parser · completed]
== 1
_:K[c]
== 20
_:K[⏺ ]{Some(White) on Some(Blue)}[ gene ]_[ · completed]
== 80
_:K[⏺ ]{Some(White) on Some(Blue)}[ general ]_[ Inspect the 日本 parser · completed]
"#,
        r#"
== 0
_:X[⏺ ]{Some(White) on Some(Blue)}[ general ]_[ Inspect the 日本 parser · failed · boom]
== 1
_:X[f]
== 20
_:X[⏺ ]{Some(White) on Some(Blue)}[ general ]_[ · failed]
== 80
_:X[⏺ ]{Some(White) on Some(Blue)}[ general ]_[ Inspect the 日本 parser · failed · boom]
"#,
    ]) {
        let attribution = ResultAttribution {
            child_session_id: Uuid::nil(),
            definition: "general".into(),
            color: Some(miso_core::types::AgentColor::Blue),
            label: "Inspect the 日本 parser".into(),
            assignment_number: 0,
            outcome,
            delivery: ResultDeliveryState::Accepted,
        };
        assert_rows(
            snapshot(|width| final_lines(&attribution, &theme(), width)),
            expected,
        );
        // 12 columns hold the dot and the outcome, but not the badge.
        let rows: Vec<String> = final_lines(&attribution, &theme(), 12)
            .iter()
            .map(row)
            .collect();
        assert_eq!(rows, [narrow]);
    }
}

#[test]
fn a_streaming_answer_and_the_finished_one_agree_on_the_complete_lines() {
    let complete = "a first paragraph that wraps over several rows\n\n日本語の長い文章です";
    let answer = |status, text: &str| {
        let mut session = Session::default();
        session
            .turns_mut_for_test()
            .push(assistant_turn(status, &[text]));
        session
    };
    let streaming = answer(TurnStatus::Streaming, &format!("{complete}\npartial"));
    let finished = answer(TurnStatus::Finalized, complete);

    for width in 0..=80 {
        let streaming =
            render_session_lines_with_style(&(&streaming).into(), &theme(), width).to_vec();
        let finished =
            render_session_lines_with_style(&(&finished).into(), &theme(), width).to_vec();
        assert!(
            finished.len() <= streaming.len(),
            "width {width}: {finished:?} {streaming:?}"
        );
    }
}
