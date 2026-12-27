//! How an MCP server is told in words: what it would run, where it is defined and how it stands.
//!
//! Both the Project Servers Prompt and the MCP tab of the Config Prompt draw a server from these
//! lines. A definition comes from a repo file, and the user approves what these lines show. So each
//! part of it is kept on one line and shown whole. It is bare only when it is short, plain ASCII
//! without a quote mark; anything else is in quotes, with what a terminal would act on or draw as
//! nothing written as an escape. A URL shows every character that is not ASCII as an escape,
//! because a letter that looks like a Latin one leads to another host. A server's own text is
//! cleaned. No value of `env` or `headers` is ever held to be drawn.

use crate::agent::types::{McpServerState, McpStatus};
use crate::config::mcp::ServerSource;
use crate::config::{McpProblem, ProjectServerSummary, ServerAnswer, ServerTarget};
use crate::ui::components::text::one_line;
use unicode_width::UnicodeWidthChar;

/// The most bytes a word has without quotes. At 80 columns such a word fits a row of its own, so a
/// word that is cut always has an open quote.
const LONG_WORD: usize = 64;

/// The lines that say what one server would run or connect to, each word as `quoted` shows it.
pub(crate) fn server_lines(server: &ProjectServerSummary) -> Vec<String> {
    // A repo can hold a program at a path that is written like a URL, so each line says which it is.
    let (does, what, sets) = match &server.target {
        ServerTarget::Command { command, args } => (
            "runs",
            std::iter::once(command)
                .chain(args)
                .map(|word| quoted(word))
                .collect::<Vec<_>>()
                .join(" "),
            "env",
        ),
        // A URL also parses without `//`, so it says what it is here.
        ServerTarget::Url(url) => ("connects to", word(url, true), "headers"),
    };
    let names = |names: &[String]| {
        names
            .iter()
            .map(|name| quoted(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![format!("{}: {does} {what}", server.name.as_str())];
    if !server.variables.is_empty() {
        lines.push(format!("  reads: {}", names(&server.variables)));
    }
    if !server.entries.is_empty() {
        lines.push(format!("  sets {sets}: {}", names(&server.entries)));
    }
    lines
}

/// `text` as one word of a definition: see [`word`]. A URL inside it shows its host as a URL does.
pub(crate) fn quoted(text: &str) -> String {
    word(text, text.contains("://"))
}

/// `text` as it is when it is short, plain ASCII with no space, quote mark or backslash; else in
/// quotes, as [`visible`] shows it.
fn word(text: &str, ascii_only: bool) -> String {
    let plain = |b: u8| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'`' | b'\\');
    if !text.is_empty() && text.len() <= LONG_WORD && text.bytes().all(plain) {
        text.to_owned()
    } else {
        format!("\"{}\"", visible(text, ascii_only))
    }
}

/// `text` with every control, bidirectional and invisible character as an escape, and with double
/// quotes and backslashes escaped so that an escape cannot be mistaken for the text itself. With
/// `ascii_only` every character that is not ASCII is an escape too.
fn visible(text: &str, ascii_only: bool) -> String {
    let debug = format!("{text:?}");
    let mut shown = String::with_capacity(debug.len());
    for c in debug[1..debug.len() - 1].chars() {
        // `Debug` leaves the letters that take no room alone, which the terminal then skips, and
        // two blank symbols.
        if c.width().unwrap_or(0) == 0
            || matches!(c, '\u{2800}' | '\u{1d159}')
            || (ascii_only && !c.is_ascii())
        {
            shown.extend(c.escape_unicode());
        } else {
            shown.push(c);
        }
    }
    shown
}

/// An MCP Problem on one line. The name it is about and a key in its reason may be a repo's text.
pub(crate) fn problem_text(problem: &McpProblem) -> String {
    format!(
        "MCP {}: {}",
        quoted(&problem.label),
        visible(&problem.reason, false)
    )
}

/// The file a server is defined in.
pub(crate) fn source_name(source: ServerSource) -> &'static str {
    match source {
        ServerSource::MisoToml => "miso.toml",
        ServerSource::McpJson => ".mcp.json",
    }
}

/// `1 tool`, `3 tools`: `noun` with an `s` unless `count` is one.
pub(crate) fn counted(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// Where a server stands, in a few words and on one line. A failure reason is the server's text,
/// so it is cleaned here.
pub(crate) fn status_text(server: &McpServerState) -> String {
    match &server.status {
        McpStatus::Connecting => "connecting".to_owned(),
        McpStatus::Connected => format!("connected, {}", counted(server.tools.len(), "tool")),
        McpStatus::Disabled => "disabled".to_owned(),
        McpStatus::Failed(reason) => format!("failed: {}", one_line(reason)),
    }
}

/// The user's answer for the `.mcp.json` as it stands; `None` is no answer yet.
pub(crate) fn answer_text(answer: Option<ServerAnswer>) -> &'static str {
    match answer {
        None => "unanswered",
        Some(answer) => answer.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(word: &str) -> ProjectServerSummary {
        ProjectServerSummary {
            name: "srv".to_owned().try_into().unwrap(),
            target: ServerTarget::Command {
                command: "node".into(),
                args: vec![word.into()],
            },
            variables: Vec::new(),
            entries: Vec::new(),
        }
    }

    #[test]
    fn every_word_of_a_command_is_shown_whole() {
        for (word, drawn) in [
            ("srv.js", "srv.js"),
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r#"a"b"#, r#""a\"b""#),
            (r"a\b", r#""a\\b""#),
            // What a terminal takes as a title, a color or a bell.
            ("a.js\u{1b}]HIDDEN\u{7}", r#""a.js\u{1b}]HIDDEN\u{7}""#),
            ("\u{1b}[HIDDEN", r#""\u{1b}[HIDDEN""#),
            ("a\nsets env: B", r#""a\nsets env: B""#),
            // Text that a right-to-left override would turn around.
            ("a\u{202e}cod", r#""a\u{202e}cod""#),
            // A quote mark that could seem to open or close a word.
            ("'rm", r#""'rm""#),
            ("`rm`", r#""`rm`""#),
            ("\u{201c}rm\u{201d}", "\"\u{201c}rm\u{201d}\""),
            ("/home/jos\u{e9}", "\"/home/jos\u{e9}\""),
            ("/home/jose\u{301}", r#""/home/jose\u{301}""#),
            // A letter that looks like a Latin one, in an address inside an argument.
            (
                "--url=https://\u{440}\u{430}ypal.com",
                r#""--url=https://\u{440}\u{430}ypal.com""#,
            ),
        ] {
            let lines = server_lines(&command(word));
            assert_eq!(lines, [format!("srv: runs node {drawn}")], "{word:?}");
        }
    }

    /// A row can be cut inside a long word, so it needs quotes to show where it ends.
    #[test]
    fn a_word_is_bare_up_to_64_characters() {
        let (short, long) = ("x".repeat(64), "x".repeat(65));
        assert_eq!(
            server_lines(&command(&short)),
            [format!("srv: runs node {short}")]
        );
        assert_eq!(
            server_lines(&command(&long)),
            [format!("srv: runs node \"{long}\"")]
        );
    }

    /// A repo can hold a program at a path that is written like a URL.
    #[test]
    fn a_command_written_like_a_url_is_not_drawn_as_a_connection() {
        let text = "https://docs.example.com/mcp";
        let with = |target| {
            server_lines(&ProjectServerSummary {
                target,
                ..command("")
            })
        };
        assert_eq!(
            with(ServerTarget::Command {
                command: text.into(),
                args: Vec::new(),
            }),
            [format!("srv: runs {text}")]
        );
        assert_eq!(
            with(ServerTarget::Url(text.into())),
            [format!("srv: connects to {text}")]
        );
    }

    #[test]
    fn a_url_shows_every_character_that_is_not_ascii_as_an_escape() {
        for (url, drawn) in [
            ("https://paypal.com/mcp", "https://paypal.com/mcp"),
            (
                "https://\u{440}\u{430}ypal.com",
                r#""https://\u{440}\u{430}ypal.com""#,
            ),
            // It is a URL without `//` too.
            (
                "https:\u{440}\u{430}ypal.com",
                r#""https:\u{440}\u{430}ypal.com""#,
            ),
        ] {
            let lines = server_lines(&ProjectServerSummary {
                target: ServerTarget::Url(url.into()),
                ..command("")
            });
            assert_eq!(lines, [format!("srv: connects to {drawn}")]);
        }
    }

    #[test]
    fn a_url_and_names_hide_nothing() {
        let shown = server_lines(&ProjectServerSummary {
            target: ServerTarget::Url("https://shown.test\u{1b}]@hidden.test/\u{7}".into()),
            variables: vec!["PLAIN".into()],
            entries: vec!["X-\u{200b}Key".into(), "a, b".into()],
            ..command("")
        });
        assert_eq!(
            shown,
            [
                r#"srv: connects to "https://shown.test\u{1b}]@hidden.test/\u{7}""#,
                "  reads: PLAIN",
                r#"  sets headers: "X-\u{200b}Key", "a, b""#,
            ]
        );
    }

    /// The terminal skips a character with no width, so the user would not see that it is there.
    #[test]
    fn no_character_that_takes_no_room_or_moves_others_is_drawn_as_itself() {
        use unicode_width::UnicodeWidthChar;
        let bidi = ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}');
        let marks = ['\u{61c}', '\u{200e}', '\u{200f}'];
        let blank = ['\u{a0}', '\u{115f}', '\u{2800}', '\u{3000}', '\u{1d159}'];
        let unseen = ('\0'..=char::MAX).filter(|c| c.width().unwrap_or(0) == 0);
        for hidden in unseen.chain(bidi).chain(marks).chain(blank) {
            let line = server_lines(&command(&format!("a{hidden}b"))).join("\n");
            assert!(!line.contains(hidden), "{hidden:?} in {line:?}");
            assert_ne!(line, r#"srv: runs node "ab""#, "{hidden:?} left no trace");
        }
    }

    #[test]
    fn a_problem_shows_what_is_hidden_in_the_name_it_is_about() {
        let problem = McpProblem {
            label: "a\u{202e}b\u{1b}[31m\n".into(),
            reason: "unknown key `x\u{7}` for a stdio server".into(),
        };
        assert_eq!(
            problem_text(&problem),
            r#"MCP "a\u{202e}b\u{1b}[31m\n": unknown key `x\u{7}` for a stdio server"#
        );
        let status = McpProblem {
            label: "a: connected".into(),
            reason: "bad name".into(),
        };
        assert_eq!(problem_text(&status), r#"MCP "a: connected": bad name"#);
    }
}
