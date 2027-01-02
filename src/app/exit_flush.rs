//! What quitting writes to the shell once the terminal is restored.

use std::io::{self, Write};

use ratatui::backend::IntoCrossterm;
use ratatui::buffer::CellWidth;
use ratatui::crossterm::queue;
use ratatui::crossterm::style::PrintStyledContent;
use ratatui::style::{Color, Style};
use ratatui::text::Line;

/// Writes `reason` to `err`, then `summary` to `out`, with a blank line ahead of them when a
/// transcript was `printed` and something follows it. The summary keeps its styles only when
/// `styled`, for a terminal. A write that fails, as to a closed pipe, loses that text and nothing
/// else.
pub(super) fn print(
    out: &mut impl Write,
    err: &mut impl Write,
    styled: bool,
    printed: bool,
    reason: Option<String>,
    summary: &[Line<'static>],
) {
    if printed && (reason.is_some() || !summary.is_empty()) {
        // A failure here shows again, and is logged, at the summary.
        let _ = writeln!(out);
    }
    if let Some(reason) = reason {
        // There is nowhere left to say that stderr is gone.
        let _ = writeln!(err, "{reason}");
    }
    if let Err(error) = write_rows(out, styled, summary) {
        tracing::warn!(%error, "failed to print the exit summary");
    }
}

/// Writes `rows`, as of a transcript, with their styles only when `styled`.
pub(super) fn write_rows(
    out: &mut impl Write,
    styled: bool,
    rows: &[Line<'static>],
) -> io::Result<()> {
    let mut out = io::BufWriter::new(out);
    for row in rows {
        let mut spans = visible_spans(row, styled);
        trim_padding(&mut spans);
        for (text, style) in spans {
            if styled {
                queue!(
                    out,
                    PrintStyledContent(style.into_crossterm().apply(text.as_str()))
                )?;
            } else {
                out.write_all(text.as_bytes())?;
            }
        }
        writeln!(out)?;
    }
    out.flush()
}

/// A row's text in the styles it is drawn with, without what the view's buffer drops too:
/// control characters and graphemes of no width.
fn visible_spans(row: &Line<'_>, styled: bool) -> Vec<(String, Style)> {
    row.spans
        .iter()
        .map(|span| {
            let text = span
                .styled_graphemes(Style::default())
                .map(|grapheme| grapheme.symbol)
                .filter(|symbol| symbol.cell_width() > 0)
                .collect();
            let style = if styled {
                row.style.patch(span.style)
            } else {
                Style::default()
            };
            (text, style)
        })
        .collect()
}

/// Drops the spaces that pad a row to the view's width, unless a background shows them.
fn trim_padding(spans: &mut Vec<(String, Style)>) {
    while let Some((text, style)) = spans.last_mut() {
        if style.bg.is_some_and(|bg| bg != Color::Reset) {
            return;
        }
        text.truncate(text.trim_end_matches(' ').len());
        if !text.is_empty() {
            return;
        }
        spans.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::{ModelUsage, SessionUsage};
    use miso_ui::exit_summary::{self, ResumableSession};
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::Span;

    fn printed(styled: bool, rows: &[Line<'static>]) -> String {
        let mut out = Vec::new();
        write_rows(&mut out, styled, rows).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn styled_row() -> Line<'static> {
        Line::from(vec![
            Span::styled("bold", Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(" red", Style::new().fg(Color::Red)),
            Span::raw("   "),
        ])
    }

    #[test]
    fn output_that_is_not_a_terminal_gets_no_escape_codes_and_no_padding() {
        let filled = Line::from("> hi    ").style(Style::new().bg(Color::Blue));

        assert_eq!(
            printed(false, &[styled_row(), Line::default(), filled]),
            "bold red\n\n> hi\n"
        );
    }

    #[test]
    fn a_terminal_gets_the_rows_styles() {
        let text = printed(true, &[styled_row()]);

        assert!(text.contains("\u{1b}[1mbold"), "{text:?}");
        assert!(text.contains(" red"), "{text:?}");
        // The padding with no background to show is left off.
        assert!(text.ends_with("m\n"), "{text:?}");
    }

    #[test]
    fn a_background_keeps_its_padding() {
        let filled = Line::from("> hi    ").style(Style::new().bg(Color::Blue));

        let text = printed(true, &[filled]);

        assert!(text.contains("> hi    \u{1b}["), "{text:?}");
    }

    #[test]
    fn control_characters_are_dropped_as_the_view_drops_them() {
        let row = Line::from("a\u{1b}]0;title\u{7}b\r\tc\u{202e}d\u{200b}e\u{feff}f");

        assert_eq!(printed(false, &[row]), "a]0;titlebcdef\n");
    }

    #[test]
    fn combining_marks_and_joined_emoji_survive() {
        let text = "e\u{301} \u{1f469}\u{200d}\u{1f4bb}";
        // A halfwidth katakana sound mark takes a cell, although its width is 0.
        let sound_mark = "\u{ff9e}";

        assert_eq!(printed(false, &[Line::from(text)]), format!("{text}\n"));
        assert_eq!(
            printed(false, &[Line::from(sound_mark)]),
            format!("{sound_mark}\n")
        );
    }

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn a_closed_pipe_is_no_panic_and_the_reason_still_shows() {
        let mut err = Vec::new();

        print(
            &mut Closed,
            &mut err,
            true,
            true,
            Some("lost".to_owned()),
            &[Line::from("resume")],
        );
        print(
            &mut Vec::new(),
            &mut Closed,
            false,
            false,
            Some("lost".to_owned()),
            &[],
        );

        assert_eq!(err, b"lost\n");
    }

    /// One log for both, to see what comes after what.
    #[derive(Clone, Default)]
    struct Log(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_transcript_comes_first_then_why_the_ui_ended_then_the_summary() {
        let log = Log::default();

        write_rows(
            &mut log.clone(),
            false,
            &[Line::from("one"), Line::from("two")],
        )
        .unwrap();
        print(
            &mut log.clone(),
            &mut log.clone(),
            false,
            true,
            Some("lost".to_owned()),
            &[Line::from("summary")],
        );

        assert_eq!(*log.0.borrow(), b"one\ntwo\n\nlost\nsummary\n");
    }

    #[test]
    fn a_blank_line_sets_the_transcript_apart_only_from_what_follows_it() {
        let shell = |rows: &[Line<'static>], reason: Option<&str>, summary: &[Line<'static>]| {
            let log = Log::default();
            write_rows(&mut log.clone(), false, rows).unwrap();
            print(
                &mut log.clone(),
                &mut log.clone(),
                false,
                !rows.is_empty(),
                reason.map(str::to_owned),
                summary,
            );
            String::from_utf8(log.0.take()).unwrap()
        };
        let rows = [Line::from("one")];
        let summary = [Line::from("summary")];

        assert_eq!(shell(&rows, None, &summary), "one\n\nsummary\n");
        assert_eq!(shell(&rows, Some("lost"), &[]), "one\n\nlost\n");
        assert_eq!(shell(&rows, None, &[]), "one\n");
        assert_eq!(shell(&[], Some("lost"), &summary), "lost\nsummary\n");
    }

    #[test]
    fn the_summary_is_coloured_for_a_terminal_and_free_of_escape_bytes_elsewhere() {
        let header = Line::from(vec![
            Span::styled("cat", Style::new().fg(Color::Red)),
            Span::raw("  cwd: /tmp/\u{1b}[2Jx"),
        ]);
        let mut usage = SessionUsage::default();
        usage.by_model.push_back(ModelUsage {
            model: "openai/a\u{1b}]0;t\u{7}".parse().unwrap(),
            tokens: Default::default(),
            cost: Default::default(),
            cost_incomplete: false,
        });
        let summary = exit_summary::lines(
            vec![header],
            &ResumableSession {
                id: Default::default(),
                usage,
            },
        );
        let shell = |styled| {
            let mut out = Vec::new();
            print(&mut out, &mut Vec::new(), styled, false, None, &summary);
            String::from_utf8(out).unwrap()
        };

        let plain = shell(false);
        assert!(!plain.contains('\u{1b}'), "{plain:?}");
        assert!(plain.starts_with("cat  cwd: /tmp/[2Jx\n"), "{plain:?}");
        assert!(plain.contains("openai/a]0;t"), "{plain:?}");
        let styled = shell(true);
        assert!(styled.contains("\u{1b}[38;5;1mcat"), "{styled:?}");
        assert!(!styled.contains("\u{1b}[2J"), "{styled:?}");
        assert!(!styled.contains("\u{1b}]"), "{styled:?}");
    }
}
