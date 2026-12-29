//! Splits a canonical shell command into word-only command segments.
//!
//! A command is accepted only when it is a plain sequence of literal-word commands joined by
//! `|`, `;`, `&&`, `||`, with the redirects `2>&1`, `>/dev/null` and `2>/dev/null` (and, only for
//! a caller that checks the files, `>file` and `2>file`: [`parse_with_redirects`]). Everything
//! else (substitution, subshells, control flow, globs, variables, tilde, comments, heredocs,
//! background jobs, reserved words, syntax errors) is `Rejected`, so a permission rule can only
//! ever match a fully understood command. This is an allow-list lexer, not a shell parser: it
//! recognizes a small safe subset and fails closed on any character outside it, which keeps it
//! independent of bash versus zsh and of any C toolchain.
//!
//! Validated against `brush-parser` as an oracle: over 3M random shell-ish strings, every command
//! this lexer accepted was also accepted by brush with identical words.

/// One simple command: its program and arguments with quoting already removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Segment {
    pub(crate) words: Vec<String>,
}

/// Result of parsing a canonical command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseOutcome {
    /// A word-only command sequence, one segment per command, in source order.
    Segments(Vec<Segment>),
    /// Syntax this lexer does not recognize, or no command at all.
    Rejected,
}

/// Shell reserved words. As the program word they start compound syntax rather than a command.
const RESERVED: &[&str] = &[
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "while",
    "until",
    "do",
    "done",
    "case",
    "esac",
    "in",
    "function",
    "select",
    "time",
    "coproc",
    // zsh only: `repeat 3 cmd` runs `cmd` three times, `foreach ... end` loops.
    "repeat",
    "foreach",
    "nocorrect",
    "end",
    "always",
];

/// Parses `canonical_command` into one [`Segment`] per simple command, or
/// [`ParseOutcome::Rejected`] when it is anything other than literal words joined by
/// `|`, `;`, `&&`, `||`.
pub(crate) fn parse(canonical_command: &str) -> ParseOutcome {
    match parse_with_redirects(canonical_command) {
        Some((segments, files)) if files.is_empty() => ParseOutcome::Segments(segments),
        _ => ParseOutcome::Rejected,
    }
}

/// [`parse`], but `> file` and `2> file` with one unquoted literal word are read too. Returns the
/// segments and those files, which the caller must check; `None` when it cannot read the command.
pub(crate) fn parse_with_redirects(canonical_command: &str) -> Option<(Vec<Segment>, Vec<String>)> {
    lex(canonical_command)
}

#[derive(Default)]
struct Builder {
    segments: Vec<Segment>,
    words: Vec<String>,
    word: Option<String>,
}

impl Builder {
    fn push(&mut self, c: char) {
        self.word.get_or_insert_with(String::new).push(c);
    }

    /// Finishes the word in progress. An empty word (`''`) is rejected.
    fn end_word(&mut self) -> Option<()> {
        match self.word.take() {
            Some(word) if word.is_empty() => None,
            Some(word) => {
                self.words.push(word);
                Some(())
            }
            None => Some(()),
        }
    }

    /// Finishes the segment in progress. An empty segment or a reserved program word is rejected.
    fn end_segment(&mut self) -> Option<()> {
        self.end_word()?;
        if self.words.is_empty() || RESERVED.contains(&self.words[0].as_str()) {
            return None;
        }
        self.segments.push(Segment {
            words: std::mem::take(&mut self.words),
        });
        Some(())
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || "_./,:@%+-".contains(c)
}

fn lex(src: &str) -> Option<(Vec<Segment>, Vec<String>)> {
    let chars: Vec<char> = src.chars().collect();
    let mut builder = Builder::default();
    let mut files = Vec::new();
    let mut i = 0;
    // True while the only thing since the last `;` is whitespace, so one dangling `;` can end the
    // command (`ls;`) where a dangling `|`, `&&` or `||` still cannot.
    let mut after_semicolon = false;
    while i < chars.len() {
        let c = chars[i];
        if !matches!(c, ' ' | '\t' | ';') {
            after_semicolon = false;
        }
        match c {
            ' ' | '\t' => {
                builder.end_word()?;
                i += 1;
            }
            '|' => {
                builder.end_segment()?;
                i += if chars.get(i + 1) == Some(&'|') { 2 } else { 1 };
            }
            '&' => {
                if chars.get(i + 1) != Some(&'&') {
                    return None;
                }
                builder.end_segment()?;
                i += 2;
            }
            ';' => {
                builder.end_segment()?;
                after_semicolon = true;
                i += 1;
            }
            '\'' | '"' => {
                let close = chars[i + 1..].iter().position(|&x| x == c)? + i + 1;
                let body = &chars[i + 1..close];
                // Single quotes are literal; double quotes still expand `$`, backtick and `\`.
                let forbidden: &[char] = if c == '\'' {
                    &['\n']
                } else {
                    &['$', '`', '\\', '!', '\n']
                };
                if body.iter().any(|x| forbidden.contains(x)) {
                    return None;
                }
                builder.word.get_or_insert_with(String::new).extend(body);
                i = close + 1;
            }
            '>' if builder.word.is_none() => i = redirect(&chars, i, &mut files)?,
            '2' if builder.word.is_none() && chars.get(i + 1) == Some(&'>') => {
                i = redirect(&chars, i, &mut files)?;
            }
            // `=` never starts a word (zsh `=cmd`, which an empty quote pair before it does not
            // prevent: `echo ""=ls` is `echo =ls` there) and never appears in the program word
            // (`FOO=1 ls` is an assignment, not a command).
            '=' if builder.word.as_deref().is_some_and(|word| !word.is_empty())
                && !builder.words.is_empty() =>
            {
                builder.push(c);
                i += 1;
            }
            c if is_word_char(c) => {
                builder.push(c);
                i += 1;
            }
            _ => return None,
        }
    }
    if !(after_semicolon && builder.word.is_none() && builder.words.is_empty()) {
        builder.end_segment()?;
    }
    Some((builder.segments, files))
}

/// Returns the index after the redirect starting at `start` (`2>&1`, `>file`, `2>file`, optionally
/// spaced after `>`), or `None` for any other redirect. A file other than `/dev/null` is added to
/// `files`. The redirect must end at whitespace, an operator, or the end of input.
fn redirect(chars: &[char], start: usize, files: &mut Vec<String>) -> Option<usize> {
    let mut i = start;
    let stderr = chars[i] == '2';
    if stderr {
        i += 1;
    }
    i += 1; // the `>`
    let end = if stderr && chars.get(i) == Some(&'&') {
        if chars.get(i + 1) != Some(&'1') {
            return None;
        }
        i + 2
    } else {
        while matches!(chars.get(i), Some(' ' | '\t')) {
            i += 1;
        }
        let file: String = chars[i..]
            .iter()
            .take_while(|c| is_word_char(**c))
            .collect();
        if file.is_empty() {
            return None;
        }
        i += file.chars().count();
        if file != "/dev/null" {
            files.push(file);
        }
        i
    };
    matches!(chars.get(end), None | Some(' ' | '\t' | '|' | '&' | ';')).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::{ParseOutcome, Segment, parse, parse_with_redirects};

    #[test]
    fn redirects_to_files_are_read_only_on_request_and_name_their_files() {
        for (src, files) in [
            ("ls >out.log", &["out.log"][..]),
            ("ls > /tmp/x.log 2>&1", &["/tmp/x.log"]),
            ("ls 2> err | wc >n; pwd", &["err", "n"]),
            ("ls >/dev/null 2>err", &["err"]),
            ("ls 2>/dev/null2", &["/dev/null2"]),
        ] {
            let (segments, found) = parse_with_redirects(src).expect(src);
            assert_eq!(found, files, "{src:?}");
            assert!(
                segments.iter().all(|segment| segment.words.len() == 1),
                "{src:?}"
            );
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
        let (_, found) = parse_with_redirects("ls >/dev/null 2>&1").unwrap();
        assert!(found.is_empty());
    }

    #[test]
    fn redirects_that_are_not_one_literal_file_stay_unreadable() {
        for src in [
            "ls >",
            "ls > ;",
            "ls >>x",
            "ls >|x",
            "ls >&2",
            "ls 1>x",
            "ls &>x",
            "ls <x",
            "ls >$F",
            "ls >/tmp/$(date)",
            "ls >/tmp/*",
            "ls >~/x",
            "ls >'x'",
            "ls >x'y'",
            "ls >x=y",
            "ls >a>b",
            "ls >x&",
            "ls >(cat)",
            "> x",
        ] {
            assert_eq!(parse_with_redirects(src), None, "{src:?}");
        }
    }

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
    fn words_after_a_redirect_stay_in_the_segment() {
        assert_eq!(segments("ls >/dev/null a b"), [words(&["ls", "a", "b"])]);
        assert_eq!(segments("ls 2>&1 -la"), [words(&["ls", "-la"])]);
        assert_eq!(
            segments("ls 2>/dev/null x | wc"),
            [words(&["ls", "x"]), words(&["wc"])]
        );
    }

    #[test]
    fn rejects_reserved_words_as_the_program() {
        for src in [
            "if",
            "then ls",
            "else",
            "elif",
            "fi",
            "for x in a",
            "while true",
            "until true",
            "do ls",
            "done",
            "case x in",
            "esac",
            "in",
            "function f",
            "select x",
            "time ls",
            "coproc ls",
            "ls; then rm x",
            "ls | do x",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
        // Only the program word is reserved; the same words are fine as arguments.
        assert_eq!(
            segments("echo if then done"),
            [words(&["echo", "if", "then", "done"])]
        );
    }

    #[test]
    fn rejects_shell_specific_expansions_and_glued_redirects() {
        for src in [
            "echo !x",
            "echo \"a!\"",
            "=ls",
            "echo ^x",
            "echo a\nb",
            "echo 'a\nb'",
            "ls2>&1",
            "echo \"x\">/dev/null",
            "ls >/dev/null\"x\"",
            "ls 2>&12",
            "ls >/dev/null&",
            "ls ''",
            "FOO=1 ls",
            "\"FOO\"=1 ls",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn empty_quote_prefix_does_not_start_an_equals_expansion() {
        // zsh treats the word as beginning with an unquoted `=`: `echo ""=ls` prints /bin/ls.
        for src in ["echo \"\"=ls", "echo ''=ls", "echo \"\"\"\"=ls"] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
        // A non-empty word before the `=` is an ordinary argument everywhere.
        assert_eq!(segments("echo a=b"), [words(&["echo", "a=b"])]);
        assert_eq!(segments("echo \"a\"=b"), [words(&["echo", "a=b"])]);
    }

    #[test]
    fn zsh_only_reserved_words_are_rejected_and_never_proposed() {
        for src in [
            "repeat 3 ls",
            "foreach x (a b)",
            "nocorrect ls",
            "end",
            "always",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
        // Only the program word is reserved.
        assert_eq!(
            segments("echo repeat foreach end"),
            [words(&["echo", "repeat", "foreach", "end"])]
        );
    }

    #[test]
    fn one_trailing_semicolon_is_accepted() {
        assert_eq!(segments("ls;"), [words(&["ls"])]);
        assert_eq!(segments("git status ;"), [words(&["git", "status"])]);
        assert_eq!(segments("ls; pwd;"), [words(&["ls"]), words(&["pwd"])]);
        // Anything else dangling is still an incomplete command.
        for src in [
            ";", "ls;;", "ls ; ;", "ls ;;", "ls &&", "ls ||", "ls |", "ls; |",
        ] {
            assert_eq!(parse(src), ParseOutcome::Rejected, "{src:?}");
        }
    }

    #[test]
    fn allows_equals_after_the_program_word() {
        assert_eq!(
            segments("cargo test --features=a,b x=1"),
            [words(&["cargo", "test", "--features=a,b", "x=1"])]
        );
    }

    #[test]
    fn rejects_empty_segments_and_stray_operators() {
        for src in [
            "ls ||| x",
            "ls ;; x",
            "ls | | x",
            "&& ls",
            "ls &&&& x",
            "ls ; ; x",
            "| ls",
            "ls |",
        ] {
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
