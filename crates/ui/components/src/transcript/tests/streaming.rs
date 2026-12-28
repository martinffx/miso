//! A streaming answer keeps the layout of its finished blocks, which must never show.

use super::*;
use crate::markdown::copy::{markdown, plain_text};

/// What each update is compared at: too narrow for a table, for some of its cells, and for none.
const STREAM_WIDTHS: [u16; 3] = [14, 34, 100];

const DOCUMENTS: &[&str] = &[
    // Lists that a line rejoins, lazy lines, nesting and items of several blocks.
    "1. a\n\n2. b\n\n2\n\n3. c\n10. d\n\ntext\n\n- a\n- b\n\n\n- c\nlazy line\n* d\n+ e\n",
    "- a\n\n  second\n\n  - nested\n    1. deep\n\n       more\n\n      code\n- - -\n- \n\n    x\n\nend\n",
    "  - indented\n    - more\n\n    text in it\n\n   - three\n\n    code after\n\nlast",
    // Quotes, with lazy lines and blocks inside.
    "> a\nlazy\n> - b\n> - c\n\n> new\n>\n> > deep\n> ```rust\n> fn a() {}\n\nnot quoted\n",
    // Headings by underline, rules and what could be either.
    "Title\n===\ntext\n---\n\n---\n***\n\n# One\n## Two\ntext\n# Three\n\na\nb\n--\n-\n",
    // Tables: from a paragraph's last line, ended by a blank one, with cells that wrap.
    "words\n| a | b |\n|---|:-:|\n| `one` | **two** words that wrap |\n| x |\n\n| a | b |\n| - | - |\n\
     no table\n\na | b\n-|-\n1 | 日本語 \\| x\n# end\n",
    // Fences: open in a list, longer, of tildes, empty, unknown, and of Markdown.
    "```rust\nfn a() {\n\n    \"one /* */\n}\n```\ntext\n~~~\n```\n~~~\n````md\n```\n````\n```\n```\n\
     - ```py\n  a = 1\n\n\nout\n\n```nosuch\n  x\n```\n",
    "```markdown\n| a | b |\n|---|---|\n| 1 | 2 |\n```\nafter\n\n```md\n# no table\n```\n\n\
     ```md\n| a |\n|---|\n",
    "    code\n\n    more\n\n\n text\n    lazy\n\n\tcode\ttabs\n\n- x\n\n      code in it\n",
    // Comments, tags and blocks that draw nothing.
    "<!-- one -->\n\nfirst\n\n<!-- two\n\nstill -->\nafter\n<div>\nhtml\n</div>\n\n<b>x</b> y\n\n\
     ```\n```\n\n<!-- end -->\n\n```\n```\n\n<!-- open",
    "<!-- a -->\n<!-- b -->\n\n```\n```\n<!-- c -->\n\n![](x)\n\ntext\n",
    // Definitions, which change text above them, used and not, and what only looks like one.
    "See [a] and [b][c].\n\n- [a] too\n\n[a]: https://a.b\n\nmore [a]\n\n[INFO]: up\n[INFO]: down\n",
    "```py\nx = a[1]: b\n```\n\ny[2]: z\n\n> [q]:\n> https://q.r\n\n[q]\n",
    // Wide characters, marks, entities and what is stripped.
    "日本語 **e**\u{301} 👨‍👩‍👧\n\n- 日本\n\n&#27;[31m &amp;\u{1b}[31mred\u{1b}[0m\r\n\r\nend\u{1b}]0;t\u{7}\n",
    "**open\n\nstill** `code\n\nmore` [link](https://a.b\n\n) *a*\\\nb  \nc\n",
];

/// Everything that a view, a selection or find reads of a layout.
fn assert_same(kept: &TextLayout, fresh: &TextLayout, of: &str) {
    assert_eq!(kept.rows(), fresh.rows(), "{of}");
    let end = fresh.offset_at(fresh.rows().len(), 0);
    let read = |layout: &TextLayout| -> Vec<_> {
        (0..layout.rows().len())
            .flat_map(|row| [layout.offset_at(row, 0), layout.offset_at(row, u16::MAX)])
            .map(|at| {
                let line = layout.line_of(at);
                let place = (layout.position_of(at), layout.offset_of(line.0, line.1));
                (at, line, place, layout.in_table(line.0), layout.cut(at, 10))
            })
            .collect()
    };
    assert_eq!(read(kept), read(fresh), "{of}");
    assert_eq!(kept.text(0..end), fresh.text(0..end), "{of}");
    assert_eq!(kept.offset_at(kept.rows().len(), 0), end, "{of}");
    let copied = |layout: &TextLayout, from| {
        let lines: Vec<_> = layout.selected_lines(from..end).collect();
        (plain_text(&lines), markdown(&lines))
    };
    let middle = fresh.offset_at(fresh.rows().len() / 2, 3);
    for from in [0, middle] {
        assert_eq!(copied(kept, from), copied(fresh, from), "{of}");
    }
}

/// Lays `session` out in `view`, which may keep what it can, and in a new one.
fn assert_as_fresh(view: &mut View, session: &Session, of: &str) {
    let mut fresh = View::new(view.height);
    fresh.width = view.width;
    fresh.theme = view.theme.clone();
    fresh.verbosity = view.verbosity;
    fresh.opened = view.opened.clone();
    let (kept, fresh) = (layouts(view, session), layouts(&mut fresh, session));
    assert_eq!(kept.len(), fresh.len(), "{of}");
    for (kept, fresh) in kept.iter().zip(&fresh) {
        assert_same(kept, fresh, &format!("width {}, {of}", view.width));
    }
}

fn streaming_answer(text: &str) -> Session {
    session_of(vec![assistant(TurnStatus::Streaming, vec![says(text)])])
}

/// Streams `pieces` into one answer at every width, comparing after each.
fn assert_streams<'a>(pieces: impl Iterator<Item = &'a str>) {
    let mut session = streaming_answer("");
    let mut views = STREAM_WIDTHS.map(|width| {
        let mut view = View::new(u16::MAX);
        view.width = width;
        view.theme = crate::theme::catppuccin_theme();
        view
    });
    let mut so_far = String::new();
    for piece in pieces {
        so_far.push_str(piece);
        append_text(&mut session, 0, 0, piece);
        for view in &mut views {
            assert_as_fresh(view, &session, &format!("{so_far:?}"));
        }
    }
}

/// Pseudo-random numbers, the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % end
    }

    /// `text` in pieces of up to `longest` characters.
    fn pieces(&mut self, text: &str, longest: usize) -> Vec<String> {
        let mut chars = text.chars().peekable();
        let mut pieces = Vec::new();
        while chars.peek().is_some() {
            let length = 1 + self.below(longest);
            pieces.push(chars.by_ref().take(length).collect());
        }
        pieces
    }
}

#[test]
fn every_prefix_draws_as_a_fresh_answer() {
    for document in DOCUMENTS {
        assert_streams(document.split_inclusive(|_| true));
    }
}

#[test]
fn chunks_of_any_size_draw_as_a_fresh_answer() {
    let mut random = Random(7);
    let all = DOCUMENTS[..11].join("\n\n");
    for longest in [5, 40, 400] {
        assert_streams(random.pieces(&all, longest).iter().map(String::as_str));
    }
}

/// Lines that open, continue, join or end blocks, by what is in front of them.
const LINES: &[&str] = &[
    "",
    "",
    "",
    "a",
    "b c",
    "  a",
    "    a",
    "      a",
    "\ta",
    "- a",
    "- ",
    "  - b",
    "    - c",
    "* a",
    "1. a",
    "2. b",
    "2) b",
    "10. c",
    "   text",
    "> a",
    "> - a",
    ">",
    "> > b",
    "> ```",
    "# h",
    "===",
    "---",
    "- - -",
    "***",
    "```",
    "```rust",
    "~~~",
    "````",
    "  ```",
    "    ```",
    "```md",
    "| a | b |",
    "|---|---|",
    "a | b",
    "-|-",
    "| 1 | 2 |",
    "<!-- a -->",
    "<!--",
    "-->",
    "<div>",
    "</div>",
    "<b>",
    "<pre>",
    "</pre>",
    "**a",
    "a**",
    "`b",
    "[a]",
    "[a][b]",
    "x[1]: y",
    "\\",
    "a  ",
    "a\\",
    "&#27;[1m",
];

/// Streams `count` random documents, one in ten with a definition.
fn assert_random_documents(seed: u64, count: usize) {
    let mut random = Random(seed);
    for _ in 0..count {
        let mut document = String::new();
        for _ in 0..3 + random.below(12) {
            document.push_str(LINES[random.below(LINES.len())]);
            document.push('\n');
        }
        if random.below(10) == 0 {
            document.push_str("[a]: https://a.b\n");
        }
        assert_streams(random.pieces(&document, 6).iter().map(String::as_str));
    }
}

#[test]
fn random_blocks_draw_as_a_fresh_answer() {
    assert_random_documents(1, 150);
}

#[test]
#[ignore = "a longer run: cargo test --release --locked -p miso-ui-components \
            many_random_blocks_draw_as_a_fresh_answer -- --ignored"]
fn many_random_blocks_draw_as_a_fresh_answer() {
    assert_random_documents(2, 40_000);
}

#[test]
fn an_edited_or_shorter_source_draws_as_a_fresh_answer() {
    let sources = [
        "1. a\n\ntext\n",
        // What follows the finished list now joins it.
        "1. a\n\n2. b\n",
        "1. a\n",
        "",
        "# other\n\n1. a\n\ntext",
        "# other\n\n1. a\n\ntext and [a]\n\n[a]: https://a.b",
        "# other\n\n1. a\n\ntext and [a]\n\nno more",
        "# othet\n\n1. a\n\ntext and [a]\n\nno more",
    ];
    for width in STREAM_WIDTHS {
        let mut view = View::new(u16::MAX);
        view.width = width;
        let mut session = streaming_answer("");
        for source in sources.iter().chain(sources.iter().rev()) {
            // The same Item, so that it is the same answer.
            edit_items(&mut session, 0, |items| {
                let Item::Response(response) = Arc::make_mut(&mut items[0]) else {
                    panic!("not a response");
                };
                let mut edited = serde_json::to_value(ResponseItem::for_test(source)).unwrap();
                edited["id"] = serde_json::json!(response.id());
                *response = serde_json::from_value(edited).unwrap();
            });
            assert_as_fresh(&mut view, &session, &format!("{source:?}"));
        }
    }
}

#[test]
fn a_changed_width_theme_or_verbosity_draws_as_a_fresh_answer() {
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![
            says(DOCUMENTS[5]),
            call("read", "a.rs", ToolItemStatus::Completed, "one\ntwo"),
            says(DOCUMENTS[6]),
        ],
    )]);
    let mut view = View::new(u16::MAX);
    let changes: [fn(&mut View); 4] = [
        |view| view.width = 23,
        |view| view.theme = crate::theme::dracula_theme(),
        |view| view.verbosity = Verbosity::Verbose,
        |view| view.width = 90,
    ];
    for change in changes {
        change(&mut view);
        for piece in ["\n\n```rust\nlet a", " = 1;\n```\n\n", "- a\n\nend"] {
            append_text(&mut session, 0, 2, piece);
            assert_as_fresh(&mut view, &session, piece);
        }
    }
}

#[test]
fn an_answer_below_a_group_that_opens_draws_as_fresh_in_quiet_mode() {
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![
            says(DOCUMENTS[5]),
            call("read", "a.rs", ToolItemStatus::Completed, "one\ntwo"),
            says("# Answer\n\ntext\n\n"),
        ],
    )]);
    let mut view = View::new(u16::MAX);
    view.verbosity = Verbosity::Quiet;
    assert_as_fresh(&mut view, &session, "closed");
    let all = view.all(&session);
    let header = all.iter().position(|row| row.contains("1 tool called"));
    view.open(&session, header.expect("a group"));

    let old = layouts(&mut view, &session);
    append_text(&mut session, 0, 2, "- a\n\nend");
    assert_as_fresh(&mut view, &session, "open");

    let new = layouts(&mut view, &session);
    let (old, new) = (old.last().unwrap(), new.last().unwrap());
    assert!(
        Arc::ptr_eq(&old.rows()[0], &new.rows()[0]),
        "it is built on"
    );
}

#[test]
fn a_turn_of_answers_and_cards_draws_as_fresh_until_it_settles() {
    let mut session = session_of(vec![user("go"), assistant(TurnStatus::Streaming, vec![])]);
    let mut view = View::new(u16::MAX);
    let mut count = 0;
    for document in &DOCUMENTS[..6] {
        for item in [
            Item::Reasoning(ReasoningItem::new(*document, ReasoningItemStatus::Running)),
            says(""),
            call("read", "a.rs", ToolItemStatus::Completed, "one"),
        ] {
            edit_items(&mut session, 1, |items| items.push_back(Arc::new(item)));
            count += 1;
            assert_as_fresh(&mut view, &session, document);
        }
        // An answer may still grow above the card after it.
        for piece in document.split_inclusive('\n') {
            append_text(&mut session, 1, count - 2, piece);
            assert_as_fresh(&mut view, &session, piece);
        }
    }
    let before = layouts(&mut view, &session);

    {
        let mut turns = session.turns_mut_for_test();
        let Turn::Assistant(turn) = &turns[1] else {
            panic!("not an Assistant Turn");
        };
        let items = turn.items().iter().map(|item| Item::clone(item)).collect();
        turns[1] = assistant(TurnStatus::Finalized, items);
    }

    assert_as_fresh(&mut view, &session, "settled");
    // The answers did not change, so neither did their layouts.
    let after = layouts(&mut view, &session);
    let kept = after
        .iter()
        .filter(|new| before.iter().any(|old| Arc::ptr_eq(old, new)));
    assert!(kept.count() >= 6);
}

#[test]
fn an_update_shares_the_rows_of_finished_blocks() {
    let mut session = streaming_answer("# One\n\ntext\n\n```rust\nfn a() {}\n```\n\nlast\nli");
    let mut view = View::new(u16::MAX);
    let old = layouts(&mut view, &session);

    append_text(&mut session, 0, 0, "ne\n\n- more");
    let new = layouts(&mut view, &session);

    let shared = old[0].rows().iter().zip(new[0].rows());
    let shared = shared.take_while(|(old, new)| Arc::ptr_eq(old, new));
    assert_eq!(shared.count(), 5, "all rows but those of the last block");
    assert_eq!(text(&[Line::clone(&new[0].rows()[7])]), ["  line"]);
}
