//! How an MCP server is told in words: what it would run, where it is defined and how it stands.
//!
//! Both the Project Servers Prompt and the MCP tab of the Config Prompt draw a server from these
//! lines. A definition comes from a repo file, and the user approves what these lines show. So each
//! part of it is kept on one line and shown whole, with what a terminal would act on or draw as
//! nothing written as an escape. A server's own text is cleaned. No value of `env` or `headers` is
//! ever held to be drawn.

use crate::agent::types::{McpServerState, McpStatus};
use crate::config::mcp::ServerSource;
use crate::config::{McpProblem, ProjectServerSummary, ServerAnswer, ServerTarget};
use crate::ui::views::text::one_line;
use unicode_width::UnicodeWidthChar;

/// The lines that say what one server would run, each word as `quoted` shows it.
pub(crate) fn server_lines(server: &ProjectServerSummary) -> Vec<String> {
    let (what, sets) = match &server.target {
        ServerTarget::Command { command, args } => (
            std::iter::once(command)
                .chain(args)
                .map(|word| quoted(word))
                .collect::<Vec<_>>()
                .join(" "),
            "env",
        ),
        ServerTarget::Url(url) => (quoted(url), "headers"),
    };
    let names = |names: &[String]| {
        names
            .iter()
            .map(|name| quoted(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![format!("{}: {what}", server.name.as_str())];
    if !server.variables.is_empty() {
        lines.push(format!("  reads: {}", names(&server.variables)));
    }
    if !server.entries.is_empty() {
        lines.push(format!("  sets {sets}: {}", names(&server.entries)));
    }
    lines
}

/// `word` as it is, or in quotes with escapes when it is empty, has a space that would split it, or
/// holds something the user could not see.
fn quoted(word: &str) -> String {
    let shown = visible(word);
    if word.is_empty() || word.contains(char::is_whitespace) || shown != word {
        format!("\"{shown}\"")
    } else {
        shown
    }
}

/// `text` with every control, bidirectional and invisible character as an escape, and with quotes
/// and backslashes escaped so that an escape cannot be mistaken for the text itself.
fn visible(text: &str) -> String {
    let debug = format!("{text:?}");
    let mut shown = String::with_capacity(debug.len());
    for c in debug[1..debug.len() - 1].chars() {
        // `Debug` leaves the letters that take no room alone, which the terminal then skips, and
        // two blank symbols.
        if c.width().unwrap_or(0) == 0 || matches!(c, '\u{2800}' | '\u{1d159}') {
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
        visible(&problem.label),
        visible(&problem.reason)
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
        ] {
            let lines = server_lines(&command(word));
            assert_eq!(lines, [format!("srv: node {drawn}")], "{word:?}");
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
                r#"srv: "https://shown.test\u{1b}]@hidden.test/\u{7}""#,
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
            assert_ne!(line, "srv: node ab", "{hidden:?} left no trace");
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
            r"MCP a\u{202e}b\u{1b}[31m\n: unknown key `x\u{7}` for a stdio server"
        );
    }
}
