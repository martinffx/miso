//! Text for an editor that reads every text block as Markdown. What a command or an output says
//! is data, and must be shown as it is.

/// `text` in a fenced code block whose fence is longer than any run of backticks in it, so that
/// nothing inside can close it or turn into Markdown or HTML.
pub(super) fn fenced(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat((longest + 1).max(3));
    let end = if text.ends_with('\n') { "" } else { "\n" };
    format!("{fence}\n{text}{end}{fence}")
}

/// `text` with what would make it read differently from what runs shown as `\u{..}`: control
/// characters other than newline and tab, and the characters that reorder, hide or pad text. A
/// joiner or tag sequence inside an emoji is shown escaped too: safe over pretty.
pub(super) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if hides(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

fn hides(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
                | '\u{180b}'..='\u{180e}' | '\u{180f}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0e}' | '\u{feff}'
                | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}'
        )
}

#[cfg(test)]
mod tests {
    use super::escaped;

    #[test]
    fn characters_that_hide_or_pad_are_shown_escaped() {
        for c in [
            '\u{180b}',
            '\u{180f}',
            '\u{2065}',
            '\u{2800}',
            '\u{fe00}',
            '\u{fe0e}',
            '\u{fff9}',
            '\u{1bca0}',
            '\u{1d173}',
            '\u{e0100}',
            '\u{e01ef}',
            '\u{34f}',
            '\u{115f}',
            '\u{1160}',
            '\u{2028}',
            '\u{2029}',
            '\u{3164}',
            '\u{ffa0}',
            '\u{e0000}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{202e}',
            '\u{200b}',
        ] {
            assert_eq!(
                escaped(&format!("a{c}b")),
                format!("a\\u{{{:x}}}b", c as u32)
            );
        }
    }

    #[test]
    fn ordinary_text_and_emoji_without_joiners_are_unchanged() {
        for text in ["é 日本\ttab\nline", "🙂 👍🏽 ❤\u{fe0f} 🇬🇧"] {
            assert_eq!(escaped(text), text);
        }
    }

    /// Safe over pretty: a joiner or a tag sequence inside an emoji is shown escaped.
    #[test]
    fn joined_and_tagged_emoji_are_shown_escaped() {
        assert!(escaped("👨\u{200d}👩\u{200d}👧").contains("\\u{200d}"));
        assert!(escaped("🏴\u{e0067}\u{e007f}").contains("\\u{e0067}"));
    }
}
