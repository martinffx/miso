//! Splits a canonical shell command into word-only command segments.
//!
//! A command is parsed with tree-sitter-bash and accepted only when it is a plain sequence of
//! literal-word commands joined by `|`, `;`, `&&`, `||`. Everything else (substitution,
//! subshells, control flow, globs, variables, comments, heredocs, background jobs, syntax errors)
//! is `Rejected`, so permission rules can only ever match a fully understood command.
//!
//! Adapted from OpenAI Codex `codex-rs/shell-command/src/bash.rs`
//! (`try_parse_word_only_commands_sequence`, `is_literal_word_or_number`,
//! `parse_double_quoted_string`, `parse_raw_string`), Copyright OpenAI, licensed under the
//! Apache License, Version 2.0 (<https://www.apache.org/licenses/LICENSE-2.0>). Changes: returns
//! typed `Segment`s, treats an empty command as `Rejected`.

use tree_sitter::{Node, Parser, Tree};

/// One simple command: its program and arguments with quoting already removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Segment {
    pub(crate) words: Vec<String>,
}

/// Result of parsing a canonical command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseOutcome {
    /// A structurally valid word-only command sequence, one segment per command, in source order.
    Segments(Vec<Segment>),
    /// Syntax error, unsupported construct, or no command at all.
    Rejected,
}

/// Node kinds a word-only command sequence may contain. Any other named node rejects the command.
const ALLOWED_KINDS: &[&str] = &[
    "program",
    "list",
    "pipeline",
    "command",
    "command_name",
    "word",
    "string",
    "string_content",
    "raw_string",
    "number",
    "concatenation",
    // Only wrapper kinds: every `file_redirect` inside is checked by `is_allowed_redirect`.
    "redirected_statement",
];

/// Operator and quote tokens a word-only command sequence may contain.
const ALLOWED_PUNCT_TOKENS: &[&str] = &["&&", "||", ";", "|", "\"", "'"];

/// Parses `canonical_command` into one [`Segment`] per simple command, or [`ParseOutcome::Rejected`]
/// when it is anything other than literal words joined by `|`, `;`, `&&`, `||`.
pub(crate) fn parse(canonical_command: &str) -> ParseOutcome {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return ParseOutcome::Rejected;
    }
    let Some(tree) = parser.parse(canonical_command, None) else {
        return ParseOutcome::Rejected;
    };
    word_only_segments(&tree, canonical_command)
        .map_or(ParseOutcome::Rejected, ParseOutcome::Segments)
}

fn word_only_segments(tree: &Tree, src: &str) -> Option<Vec<Segment>> {
    if tree.root_node().has_error() {
        return None;
    }

    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    let mut command_nodes = Vec::new();
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if kind == "file_redirect" {
            // Checked as a whole, so its operator, descriptor and destination tokens are not
            // run through the word-only allow-lists below.
            if !is_allowed_redirect(node, src) {
                return None;
            }
            continue;
        }
        if node.is_named() {
            if !ALLOWED_KINDS.contains(&kind) {
                return None;
            }
            if matches!(kind, "word" | "number") && !is_literal_word_or_number(node, src) {
                return None;
            }
            if kind == "command" {
                command_nodes.push(node);
            }
        } else if !(ALLOWED_PUNCT_TOKENS.contains(&kind) || kind.trim().is_empty()) {
            // Parentheses, braces, redirects, backticks, `&`, and every other token reject.
            return None;
        }
        stack.extend(node.children(&mut cursor));
    }

    // The walk is LIFO, so restore source order.
    command_nodes.sort_by_key(Node::start_byte);

    let segments = command_nodes
        .into_iter()
        .map(|node| plain_command_words(node, src).map(|words| Segment { words }))
        .collect::<Option<Vec<_>>>()?;
    (!segments.is_empty()).then_some(segments)
}

fn plain_command_words(cmd: Node<'_>, src: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut cursor = cmd.walk();
    for child in cmd.named_children(&mut cursor) {
        match child.kind() {
            // Redirects were validated during the walk and never contribute words.
            "file_redirect" => {}
            "command_name" => {
                let word_node = child.named_child(0)?;
                if word_node.kind() != "word" {
                    return None;
                }
                words.push(word_node.utf8_text(src.as_bytes()).ok()?.to_owned());
            }
            "word" | "number" => words.push(child.utf8_text(src.as_bytes()).ok()?.to_owned()),
            "string" => words.push(double_quoted_string(child, src)?),
            "raw_string" => words.push(raw_string(child, src)?),
            "concatenation" => {
                // Concatenated arguments such as -g"*.py".
                let mut concatenated = String::new();
                let mut concat_cursor = child.walk();
                for part in child.named_children(&mut concat_cursor) {
                    match part.kind() {
                        "word" | "number" => {
                            concatenated.push_str(part.utf8_text(src.as_bytes()).ok()?);
                        }
                        "string" => concatenated.push_str(&double_quoted_string(part, src)?),
                        "raw_string" => concatenated.push_str(&raw_string(part, src)?),
                        _ => return None,
                    }
                }
                if concatenated.is_empty() {
                    return None;
                }
                words.push(concatenated);
            }
            _ => return None,
        }
    }
    Some(words)
}

/// True for exactly `2>&1`, `>/dev/null` and `2>/dev/null`.
///
/// The operator token is checked, not just the destination: `&>/dev/null` has the same
/// `word("/dev/null")` destination as `>/dev/null`.
fn is_allowed_redirect(node: Node<'_>, src: &str) -> bool {
    let mut cursor = node.walk();
    let parts: Vec<(&str, &str)> = node
        .children(&mut cursor)
        .map(|child| (child.kind(), &src[child.byte_range()]))
        .collect();
    matches!(
        parts.as_slice(),
        [("file_descriptor", "2"), (">&", _), ("number", "1")]
            | [(">", _), ("word", "/dev/null")]
            | [("file_descriptor", "2"), (">", _), ("word", "/dev/null")]
    )
}

fn is_literal_word_or_number(node: Node<'_>, src: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).next().is_none()
        && node.utf8_text(src.as_bytes()).is_ok_and(|word| {
            // A tree-sitter word can still undergo shell expansion or escape removal, so its
            // source spelling is not proof of the runtime argv. Includes Zsh's equals expansion
            // and extended glob syntax because commands may run under Zsh.
            !word.starts_with('=')
                && !word.contains(['{', '}', '*', '?', '[', ']', '\\', '~', '^', '#', '$', '`'])
        })
}

fn double_quoted_string(node: Node<'_>, src: &str) -> Option<String> {
    let mut cursor = node.walk();
    for part in node.named_children(&mut cursor) {
        if part.kind() != "string_content" {
            return None;
        }
    }
    let raw = node.utf8_text(src.as_bytes()).ok()?;
    let stripped = raw
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))?;
    // Double quotes suppress globbing and brace expansion, but not escape removal. Only accept
    // contents whose source spelling is already literal.
    if stripped
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'\\' && matches!(pair[1], b'$' | b'`' | b'"' | b'\\' | b'\n'))
    {
        return None;
    }
    Some(stripped.to_owned())
}

fn raw_string(node: Node<'_>, src: &str) -> Option<String> {
    let raw = node.utf8_text(src.as_bytes()).ok()?;
    raw.strip_prefix('\'')
        .and_then(|text| text.strip_suffix('\''))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use tree_sitter::{Node, Parser};

    /// Each `file_redirect` in the tree, rendered as `[descriptor]operator destination`
    /// from its children, plus whether the tree has a syntax error.
    fn redirect_shapes(src: &str) -> (bool, Vec<String>) {
        fn collect(node: Node<'_>, src: &str, out: &mut Vec<String>) {
            let mut cursor = node.walk();
            if node.kind() == "file_redirect" {
                let parts: Vec<String> = node
                    .children(&mut cursor)
                    .map(|child| {
                        let text = &src[child.byte_range()];
                        match (child.kind(), child.is_named()) {
                            ("file_descriptor", _) => format!("fd({text})"),
                            (kind, true) => format!("{kind}({text})"),
                            (_, false) => format!("op({text})"),
                        }
                    })
                    .collect();
                out.push(parts.join(" "));
            }
            for child in node.children(&mut cursor) {
                collect(child, src, out);
            }
        }

        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_bash::LANGUAGE.into())
            .expect("bash grammar loads");
        let tree = parser.parse(src, None).expect("parse returns a tree");
        let mut shapes = Vec::new();
        collect(tree.root_node(), src, &mut shapes);
        (tree.root_node().has_error(), shapes)
    }

    fn shapes(src: &str) -> Vec<String> {
        let (has_error, shapes) = redirect_shapes(src);
        assert!(!has_error, "{src:?} should parse without errors");
        shapes
    }

    #[test]
    fn bash_grammar_redirect_node_kinds_are_pinned() {
        // The three allowed forms: [file_descriptor] operator destination.
        assert_eq!(shapes("ls 2>&1"), ["fd(2) op(>&) number(1)"]);
        assert_eq!(shapes("ls >/dev/null"), ["op(>) word(/dev/null)"]);
        assert_eq!(shapes("ls 2>/dev/null"), ["fd(2) op(>) word(/dev/null)"]);
        // Whitespace after the operator does not change the shape.
        assert_eq!(shapes("ls > /dev/null"), ["op(>) word(/dev/null)"]);

        // Position: prefix redirects, repeated redirects, and pipeline members.
        assert_eq!(shapes("2>&1 ls"), ["fd(2) op(>&) number(1)"]);
        assert_eq!(
            shapes("ls >/dev/null 2>&1"),
            ["op(>) word(/dev/null)", "fd(2) op(>&) number(1)"]
        );
        assert_eq!(
            shapes("a 2>&1 | b >/dev/null"),
            ["fd(2) op(>&) number(1)", "op(>) word(/dev/null)"]
        );

        // Rejected forms parse cleanly except `1>`, so the operator and destination
        // (not the destination alone) must be checked: `&>` shares `>`'s word shape.
        assert_eq!(shapes("ls &>/dev/null"), ["op(&>) word(/dev/null)"]);
        assert_eq!(shapes("ls >file"), ["op(>) word(file)"]);
        assert_eq!(shapes("ls >>x"), ["op(>>) word(x)"]);
        assert_eq!(shapes("ls <in"), ["op(<) word(in)"]);
        assert_eq!(shapes("ls >|x"), ["op(>|) word(x)"]);
        assert_eq!(shapes("ls 2>&-"), ["fd(2) op(>&-)"]);
        assert_eq!(shapes("ls >&2"), ["op(>&) number(2)"]);
        assert_eq!(shapes("ls 3>&1"), ["fd(3) op(>&) number(1)"]);
        assert_eq!(shapes("ls 2>/dev/null2"), ["fd(2) op(>) word(/dev/null2)"]);
        let (has_error, _) = redirect_shapes("ls 1>");
        assert!(
            has_error,
            "a redirect with no destination is a syntax error"
        );
    }

    use super::{ParseOutcome, Segment, parse};

    fn segments(src: &str) -> Vec<Vec<String>> {
        match parse(src) {
            ParseOutcome::Segments(segments) => segments
                .into_iter()
                .map(|Segment { words }| words)
                .collect(),
            ParseOutcome::Rejected => panic!("{src:?} should parse"),
        }
    }

    fn words(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn parses_simple_pipeline_and_list_segments() {
        assert_eq!(segments("git status"), [words(&["git", "status"])]);
        assert_eq!(
            segments("ls -la | grep foo; echo done && pwd || true"),
            [
                words(&["ls", "-la"]),
                words(&["grep", "foo"]),
                words(&["echo", "done"]),
                words(&["pwd"]),
                words(&["true"]),
            ]
        );
        assert_eq!(
            segments("cargo test --lib 42"),
            [words(&["cargo", "test", "--lib", "42"])]
        );
    }

    #[test]
    fn parses_single_and_double_quoted_literals() {
        assert_eq!(
            segments("echo 'a b' \"c d\""),
            [words(&["echo", "a b", "c d"])]
        );
        assert_eq!(segments("rg -g\"*.py\" x"), [words(&["rg", "-g*.py", "x"])]);
    }

    #[test]
    fn rejects_substitution_backticks_subshell_and_control_flow() {
        for src in [
            "echo $(date)",
            "echo `date`",
            "(ls)",
            "{ ls; }",
            "if true; then ls; fi",
            "for x in a b; do ls; done",
            "while true; do ls; done",
            "! ls",
            "ls | (cat)",
            "FOO=1 ls",
            "echo \"$(date)\"",
            "echo \"a\\$b\"",
            "f() { ls; }",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn rejects_globs_variables_tilde_and_equals_prefixed_words() {
        for src in [
            "ls *.rs",
            "ls ?",
            "ls [ab]",
            "ls {a,b}",
            "echo $HOME",
            "echo \"$HOME\"",
            "ls ~",
            "ls ~/x",
            "echo =ls",
            "echo a\\ b",
            "echo ^x",
            "echo a#b",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn rejects_comments_background_heredoc_and_syntax_errors() {
        for src in [
            "ls # comment",
            "# only a comment",
            "sleep 1 &",
            "ls & pwd",
            "cat <<EOF\nhi\nEOF",
            "cat <<< hi",
            "ls &&",
            "| ls",
            "echo 'unterminated",
            "",
            "   ",
            ";",
            "ls >file",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn allows_exactly_three_redirect_forms_in_any_position() {
        for src in [
            "ls 2>&1",
            "ls >/dev/null",
            "ls 2>/dev/null",
            "ls > /dev/null",
            "ls 2> /dev/null",
        ] {
            assert_eq!(segments(src), [words(&["ls"])], "{src:?}");
        }
        // Prefix position, several redirects, and redirects on pipeline members.
        assert_eq!(segments("2>&1 ls -la"), [words(&["ls", "-la"])]);
        assert_eq!(segments("ls >/dev/null 2>&1"), [words(&["ls"])]);
        assert_eq!(segments("ls 2>&1 >/dev/null 2>/dev/null"), [words(&["ls"])]);
        assert_eq!(
            segments("a x 2>&1 | b y >/dev/null; c z 2>/dev/null && d"),
            [
                words(&["a", "x"]),
                words(&["b", "y"]),
                words(&["c", "z"]),
                words(&["d"])
            ]
        );
        assert_eq!(
            segments("cargo test 2>&1 | tail -5"),
            [words(&["cargo", "test"]), words(&["tail", "-5"])]
        );
    }

    #[test]
    fn rejects_other_redirects_and_targets() {
        for src in [
            "ls >file",
            "ls 1>",
            "ls &>/dev/null",
            "ls >>x",
            "ls >>/dev/null",
            "ls <in",
            "ls </dev/null",
            "ls 2>&-",
            "ls >&2",
            "ls >&1",
            "ls 3>&1",
            "ls 1>&2",
            "ls 1>/dev/null",
            "ls >|x",
            "ls 2>/dev/null2",
            "ls 2>/dev/nul",
            "ls >$F",
            "ls >\"/dev/null\"",
            "ls 2>file",
            "ls >/dev/null 2>file",
            "a | b >file",
            "ls <<< x",
            "ls >(cat)",
            "ls <(cat)",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn rejects_words_that_follow_a_redirect() {
        // tree-sitter-bash folds these into the `file_redirect` as extra destinations, so
        // accepting them would silently drop `a b` from the segment's words.
        for src in ["ls >/dev/null a b", "ls 2>&1 -la", "ls 2>/dev/null x | wc"] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn redirects_do_not_leak_into_segment_words() {
        assert_eq!(segments("ls -la 2>&1"), [words(&["ls", "-la"])]);
        assert_eq!(
            segments("2>/dev/null git status"),
            [words(&["git", "status"])]
        );
    }
}
