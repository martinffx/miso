use crate::definitions::AgentCatalog;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileReferenceFailureKind {
    EmptyPath,
    AbsolutePath,
    Traversal,
    UnsupportedCharacter,
}

pub fn normalize_path(path: &str) -> Result<String, FileReferenceFailureKind> {
    if path.is_empty() {
        return Err(FileReferenceFailureKind::EmptyPath);
    }
    if path.starts_with('/') || (cfg!(windows) && path.starts_with('\\')) {
        return Err(FileReferenceFailureKind::AbsolutePath);
    }
    if cfg!(windows) && path.as_bytes().get(1) == Some(&b':') {
        return Err(FileReferenceFailureKind::AbsolutePath);
    }
    if path.contains('"') || path.chars().any(char::is_control) {
        return Err(FileReferenceFailureKind::UnsupportedCharacter);
    }

    let mut normalized = Vec::new();
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    for component in path.split(separators) {
        match component {
            "" | "." => {}
            ".." => return Err(FileReferenceFailureKind::Traversal),
            component => normalized.push(component),
        }
    }
    (!normalized.is_empty())
        .then(|| normalized.join("/"))
        .ok_or(FileReferenceFailureKind::EmptyPath)
}

/// Whether an `@` mention names an agent in `catalog` rather than a file; `./` always means a file.
pub fn is_agent_reference(path: &str, catalog: Option<&AgentCatalog>) -> bool {
    !path.starts_with("./") && catalog.is_some_and(|catalog| catalog.get(path).is_some())
}

/// An `@` mention in user-authored text, before it is read as an agent or a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtToken<'a> {
    /// The byte range of the whole token, the `@` and any quotes included.
    pub range: Range<usize>,
    /// The path as written, without the `@` and any quotes.
    pub path: &'a str,
}

/// Every `@` token in `text` in textual order, repeats included.
pub fn at_tokens(text: &str) -> impl Iterator<Item = AtToken<'_>> {
    let mut index = 0;
    std::iter::from_fn(move || {
        loop {
            let at = index + text[index..].find('@')?;
            index = at + '@'.len_utf8();
            if !is_boundary(text, at) {
                continue;
            }
            if let Some((end, path)) = parse_path(text, index) {
                index = end;
                return Some(AtToken {
                    range: at..end,
                    path,
                });
            }
        }
    })
}

fn is_boundary(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|character| character.is_whitespace() || matches!(character, '(' | '[' | '{'))
}

fn parse_path(text: &str, start: usize) -> Option<(usize, &str)> {
    let rest = &text[start..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end_quote = quoted.find('"')?;
        let path_end = start + '"'.len_utf8() + end_quote;
        return Some((path_end + '"'.len_utf8(), &quoted[..end_quote]));
    }

    let end = rest
        .char_indices()
        .find_map(|(offset, character)| {
            (character.is_whitespace()
                || matches!(character, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'))
            .then_some(offset)
        })
        .unwrap_or(rest.len());
    (end > 0).then(|| (start + end, &rest[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<(&str, &str)> {
        at_tokens(text)
            .map(|token| (&text[token.range.clone()], token.path))
            .collect()
    }

    #[test]
    fn yields_every_token_with_its_byte_range_repeats_included() {
        let text = "é @a.rs, (@\"b c.rs\") @a.rs.";
        assert_eq!(
            tokens(text),
            [
                ("@a.rs", "a.rs"),
                ("@\"b c.rs\"", "b c.rs"),
                ("@a.rs.", "a.rs."),
            ]
        );
        assert_eq!(at_tokens(text).next().map(|token| token.range), Some(3..8));
    }

    #[test]
    fn skips_tokens_off_a_boundary_bare_or_unterminated() {
        assert!(tokens("a@b.com \\@x @ @\"open").is_empty());
    }
}
