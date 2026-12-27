//! Pure string helpers for text drawn into a terminal.

/// Return text that is safe to render into a terminal as plain text.
///
/// LLM/provider output is untrusted display data. Strip terminal escape/control
/// sequences rather than letting them reach the terminal emulator.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut column = 0usize;

    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            strip_escape_sequence(&mut chars);
            continue;
        }

        if ch == '\n' {
            output.push(ch);
            column = 0;
        } else if ch == '\t' {
            let spaces = 4 - (column % 4);
            output.push_str(&" ".repeat(spaces));
            column += spaces;
        } else if !ch.is_control() {
            output.push(ch);
            column += if ch.is_ascii() {
                1
            } else {
                unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
            };
        }
    }

    output
}

/// `text` as one safe line: no escapes, controls or line breaks.
///
/// Sanitizing expands tabs and drops the other control characters, so only `\n` can remain.
pub fn one_line(text: &str) -> String {
    sanitize_terminal_text(text).replace('\n', " ")
}

fn strip_escape_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => strip_until_csi_final(chars),
        Some(']') => strip_until_osc_terminator(chars),
        Some(_) | None => {}
    }
}

fn strip_until_csi_final(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for ch in chars.by_ref() {
        if ('\u{40}'..='\u{7e}').contains(&ch) {
            break;
        }
    }
}

fn strip_until_osc_terminator(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(ch) = chars.next() {
        if ch == '\u{7}' {
            break;
        }
        if ch == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
            break;
        }
    }
}
