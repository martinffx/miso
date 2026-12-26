//! What quitting writes to the shell once the terminal is restored.

use std::io::{self, Write};

use ratatui::backend::IntoCrossterm;
use ratatui::crossterm::queue;
use ratatui::crossterm::style::PrintStyledContent;
use ratatui::style::{Color, Style};
use ratatui::text::Line;

/// Writes `transcript` to `out`, then `reason` to `err`, then `summary` to `out`. The transcript
/// keeps its styles only when `styled`, for a terminal. A write that fails, as to a closed pipe,
/// loses that text and nothing else.
pub(super) fn print(
    out: &mut impl Write,
    err: &mut impl Write,
    styled: bool,
    transcript: &[Line<'static>],
    reason: Option<String>,
    summary: Option<String>,
) {
    if let Err(error) = write_rows(out, styled, transcript) {
        tracing::warn!(%error, "failed to print the transcript");
    }
    if let Some(reason) = reason {
        // There is nowhere left to say that stderr is gone.
        let _ = writeln!(err, "{reason}");
    }
    if let Some(summary) = summary
        && let Err(error) = writeln!(out, "{summary}")
    {
        tracing::warn!(%error, "failed to print the exit summary");
    }
}

fn write_rows(out: &mut impl Write, styled: bool, rows: &[Line<'static>]) -> io::Result<()> {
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

/// A row's text in the styles it is drawn with, without the control characters that the view's
/// buffer drops too.
fn visible_spans(row: &Line<'_>, styled: bool) -> Vec<(String, Style)> {
    row.spans
        .iter()
        .map(|span| {
            let text = span.content.chars().filter(|c| !c.is_control()).collect();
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
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::Span;

    fn printed(styled: bool, rows: &[Line<'static>]) -> String {
        let mut out = Vec::new();
        print(&mut out, &mut Vec::new(), styled, rows, None, None);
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
        let row = Line::from("a\u{1b}]0;title\u{7}b\r\tc");

        assert_eq!(printed(false, &[row]), "a]0;titlebc\n");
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
            &[styled_row()],
            Some("lost".to_owned()),
            Some("resume".to_owned()),
        );
        print(
            &mut Vec::new(),
            &mut Closed,
            false,
            &[],
            Some("lost".to_owned()),
            None,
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

        print(
            &mut log.clone(),
            &mut log.clone(),
            false,
            &[Line::from("one"), Line::from("two")],
            Some("lost".to_owned()),
            Some("summary".to_owned()),
        );

        assert_eq!(*log.0.borrow(), b"one\ntwo\nlost\nsummary\n");
    }
}
