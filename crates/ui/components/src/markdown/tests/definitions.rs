use super::{drawn, inline};

#[test]
fn a_definition_no_link_uses_is_drawn_as_typed() {
    let cases: &[(&str, &[&str])] = &[
        ("[INFO]: started", &["⏺ [INFO]: started"]),
        ("[1]: https://a.b", &["⏺ [1]: https://a.b"]),
        (
            "[a]: https://a.b \"The title\"",
            &["⏺ [a]: https://a.b \"The title\""],
        ),
        (
            "[a]: one\n[b]: two\n[c]: three",
            &["⏺ [a]: one", "  [b]: two", "  [c]: three"],
        ),
        (
            "[INFO]: a\n\n[INFO]: b\n\n[info]: c",
            &["⏺ [INFO]: a", "", "  [INFO]: b", "", "  [info]: c"],
        ),
        ("- [INFO]: started", &["⏺ • [INFO]: started"]),
        ("> [INFO]: started", &["⏺ > [INFO]: started"]),
    ];
    for (source, expected) in cases {
        assert_eq!(drawn(source), *expected, "{source:?}");
    }
}

#[test]
fn a_used_definition_stays_hidden() {
    for (source, expected) in [
        ("[x][r]", "⏺ x (https://a.b)"),
        ("[r][]", "⏺ r (https://a.b)"),
        ("[r]", "⏺ r (https://a.b)"),
        ("[R]", "⏺ R (https://a.b)"),
        ("![r]", "⏺ r"),
    ] {
        let source = format!("{source}\n\n[r]: https://a.b");
        assert_eq!(drawn(&source), [expected], "{source:?}");
    }
}

#[test]
fn used_and_unused_definitions_mix() {
    assert_eq!(
        drawn("[INFO]: up\n[docs]: https://a.dev\n\nSee [docs]."),
        ["⏺ [INFO]: up", "", "  See docs (https://a.dev)."]
    );
    assert_eq!(
        drawn("> [INFO]: up\n> [docs]: https://a.dev\n>\n> See [docs]."),
        ["⏺ > [INFO]: up", "  >", "  > See docs (https://a.dev)."]
    );
    assert_eq!(
        drawn("[docs]: https://a.dev\n[INFO]: up\n\nSee [docs]."),
        ["⏺ [INFO]: up", "", "  See docs (https://a.dev)."]
    );
}

#[test]
fn what_only_looks_like_a_definition_in_code_is_untouched() {
    assert_eq!(
        drawn("```\n[x]: y\n```\n\n    [x]: y\n\n`[x]: y`\n\n[z]: w"),
        [
            "⏺ [x]: y",
            "",
            "      [x]: y",
            "",
            "  [x]: y",
            "",
            "  [z]: w"
        ]
    );
}

#[test]
fn a_repeat_read_as_a_link_to_a_later_one_uses_neither() {
    let typed = "[INFO]: started\n[INFO]: listening\n\n[INFO]: stopped";
    for source in [
        typed.to_string(),
        typed.replace("\n[INFO]: l", "\n[WARN]: slow\n[INFO]: l"),
        typed.replace("\n\n", "\n\n- "),
        typed.replace("\n\n", "\n\n> "),
    ] {
        let mut rows = drawn(&source).join("\n");
        for mark in ["⏺ ", "  ", "• "] {
            rows = rows.replace(mark, "");
        }
        assert_eq!(rows, source.replace("- ", ""), "{source:?}");
    }
    for end in 0..=typed.len() {
        let (finished, tail) = typed[..end].rsplit_once('\n').unwrap_or_default();
        // As typed, a bare `[INFO]` below a finished line is a link that uses it.
        if tail == "[INFO]" {
            continue;
        }
        let rows = drawn(&typed[..end]);
        let rows: Vec<_> = rows
            .iter()
            .map(|r| r.trim_start_matches(['⏺', ' ']))
            .collect();
        let lines: Vec<_> = finished.trim_end().lines().collect();
        assert_eq!(rows.get(..lines.len()), Some(&lines[..]), "{end}");
    }
}

#[test]
fn repeated_definitions_cannot_stall_a_render() {
    for separator in ["\n", "\n\n"] {
        let source = format!("[a]: b{separator}").repeat(10_000);
        assert_eq!(drawn(&source)[0], "⏺ [a]: b", "{separator:?}");
    }
}

#[test]
fn a_line_that_starts_like_a_definition_does_not_use_one() {
    let cases: &[(&str, &[&str])] = &[
        (
            "[INFO]: started\n[INFO]: listening on port 80",
            &["⏺ [INFO]: started", "  [INFO]: listening on port 80"],
        ),
        (
            "[INFO]: started\n\n[INFO]: listening on port 80",
            &["⏺ [INFO]: started", "", "  [INFO]: listening on port 80"],
        ),
        (
            "- [INFO]: started\n- [INFO]: listening on port 80",
            &["⏺ • [INFO]: started", "  • [INFO]: listening on port 80"],
        ),
        (
            "1. [INFO]: started\n2. [INFO]: listening on port 80",
            &["⏺ 1. [INFO]: started", "  2. [INFO]: listening on port 80"],
        ),
        (
            "> [INFO]: started\n> [INFO]: listening on port 80",
            &["⏺ > [INFO]: started", "  > [INFO]: listening on port 80"],
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(drawn(source), *expected, "{source:?}");
    }
}

#[test]
fn other_references_followed_by_a_colon_use_their_definition() {
    for (cited, expected) in [
        (
            "See [docs]: it explains",
            "⏺ See docs (https://a.dev): it explains",
        ),
        ("[docs][]: all", "⏺ docs (https://a.dev): all"),
        ("[the][docs]: all", "⏺ the (https://a.dev): all"),
        ("See [docs].", "⏺ See docs (https://a.dev)."),
    ] {
        let source = format!("{cited}\n\n[docs]: https://a.dev");
        assert_eq!(drawn(&source), [expected], "{source:?}");
    }
}

#[test]
fn a_definition_in_an_unwrapped_fence_is_drawn_as_typed() {
    let rows = drawn("```md\n| a |\n|---|\n| 1 |\n\n[INFO]: started\n```");
    assert_eq!(rows.last().map(String::as_str), Some("  [INFO]: started"));
}

#[test]
fn inline_keeps_a_definition() {
    for source in ["[INFO]: started", "see\n\n[1]: https://a.b"] {
        assert_eq!(inline(source), source);
    }
}
