#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashInvocation<'a> {
    pub name: &'a str,
    pub args: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedSlash<'a> {
    Text,
    Empty,
    Invocation(SlashInvocation<'a>),
}

pub(crate) fn parse(input: &str) -> ParsedSlash<'_> {
    if !input.starts_with('/') {
        return ParsedSlash::Text;
    }

    let remainder = &input[1..];
    if remainder.trim().is_empty() {
        return ParsedSlash::Empty;
    }

    let split_at = remainder
        .find(char::is_whitespace)
        .unwrap_or(remainder.len());
    let name = &remainder[..split_at];
    let args = remainder[split_at..].trim_start_matches(char::is_whitespace);

    ParsedSlash::Invocation(SlashInvocation { name, args })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_and_rest() {
        assert_eq!(
            parse("/help now"),
            ParsedSlash::Invocation(SlashInvocation {
                name: "help",
                args: "now",
            })
        );
    }

    #[test]
    fn treats_empty_slash_as_picker_trigger() {
        assert_eq!(parse("/"), ParsedSlash::Empty);
    }

    #[test]
    fn treats_leading_whitespace_slash_as_text() {
        assert_eq!(parse(" /help"), ParsedSlash::Text);
    }
}
