use crate::agent::definitions::AgentCatalog;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileReference {
    pub(crate) token: String,
    pub(crate) path: String,
    pub(crate) normalized_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileReferenceFailure {
    pub(crate) token: String,
    pub(crate) path: String,
    pub(crate) kind: FileReferenceFailureKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileReferenceFailureKind {
    EmptyPath,
    AbsolutePath,
    Traversal,
    UnsupportedCharacter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedFileReference {
    Reference(FileReference),
    Failure(FileReferenceFailure),
}

#[cfg(test)]
pub(crate) fn parse_file_references(text: &str) -> Vec<ParsedFileReference> {
    parse_file_references_with_catalog(text, None)
}

pub(crate) fn parse_file_references_with_catalog(
    text: &str,
    catalog: Option<&AgentCatalog>,
) -> Vec<ParsedFileReference> {
    let mut references = Vec::new();
    let mut paths = HashSet::new();
    let mut index = 0;

    while index < text.len() {
        let Some(at_offset) = text[index..].find('@') else {
            break;
        };
        let at = index + at_offset;
        if !is_boundary(text, at) {
            index = at + '@'.len_utf8();
            continue;
        }

        let after_at = at + '@'.len_utf8();
        let Some((end, path)) = parse_path(text, after_at) else {
            index = after_at;
            continue;
        };
        let token = text[at..end].to_string();
        index = end;

        // Classify the raw path first: ./ is the explicit file escape for collisions.
        if is_agent_reference(&path, catalog) {
            continue;
        }
        match normalize_path(&path) {
            Ok(normalized_path) if paths.insert(normalized_path.clone()) => {
                references.push(ParsedFileReference::Reference(FileReference {
                    token,
                    path,
                    normalized_path,
                }));
            }
            Ok(_) => {}
            Err(kind) => references.push(ParsedFileReference::Failure(FileReferenceFailure {
                token,
                path,
                kind,
            })),
        }
    }

    references
}

pub(crate) fn is_agent_reference(path: &str, catalog: Option<&AgentCatalog>) -> bool {
    !path.starts_with("./") && catalog.is_some_and(|catalog| catalog.get(path).is_some())
}

fn is_boundary(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|character| character.is_whitespace() || matches!(character, '(' | '[' | '{'))
}

fn parse_path(text: &str, start: usize) -> Option<(usize, String)> {
    let rest = &text[start..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end_quote = quoted.find('"')?;
        let path_end = start + '"'.len_utf8() + end_quote;
        return Some((path_end + '"'.len_utf8(), quoted[..end_quote].to_string()));
    }

    let end = rest
        .char_indices()
        .find_map(|(offset, character)| {
            (character.is_whitespace()
                || matches!(character, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'))
            .then_some(offset)
        })
        .unwrap_or(rest.len());
    (end > 0).then(|| (start + end, rest[..end].to_string()))
}

pub(crate) fn normalize_path(path: &str) -> Result<String, FileReferenceFailureKind> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn references(text: &str) -> Vec<ParsedFileReference> {
        parse_file_references(text)
    }

    #[test]
    fn known_agent_mentions_are_classified_before_file_normalization() {
        let catalog = AgentCatalog::default();
        assert_eq!(
            parse_file_references_with_catalog(
                "ask @general to review @./general @other.rs @general/notes",
                Some(&catalog)
            ),
            parse_file_references("@./general @other.rs @general/notes")
        );
    }

    #[test]
    fn parses_references_at_supported_boundaries_in_textual_order() {
        assert_eq!(
            references("@first.rs (@second.rs [@third.rs {@fourth.rs"),
            vec![
                ParsedFileReference::Reference(FileReference {
                    token: "@first.rs".to_string(),
                    path: "first.rs".to_string(),
                    normalized_path: "first.rs".to_string(),
                }),
                ParsedFileReference::Reference(FileReference {
                    token: "@second.rs".to_string(),
                    path: "second.rs".to_string(),
                    normalized_path: "second.rs".to_string(),
                }),
                ParsedFileReference::Reference(FileReference {
                    token: "@third.rs".to_string(),
                    path: "third.rs".to_string(),
                    normalized_path: "third.rs".to_string(),
                }),
                ParsedFileReference::Reference(FileReference {
                    token: "@fourth.rs".to_string(),
                    path: "fourth.rs".to_string(),
                    normalized_path: "fourth.rs".to_string(),
                }),
            ]
        );
    }

    #[test]
    fn parses_quoted_paths_and_strips_closing_punctuation() {
        assert_eq!(
            references("review @\"src/file name.rs\" and @src/main.rs)."),
            vec![
                ParsedFileReference::Reference(FileReference {
                    token: "@\"src/file name.rs\"".to_string(),
                    path: "src/file name.rs".to_string(),
                    normalized_path: "src/file name.rs".to_string(),
                }),
                ParsedFileReference::Reference(FileReference {
                    token: "@src/main.rs".to_string(),
                    path: "src/main.rs".to_string(),
                    normalized_path: "src/main.rs".to_string(),
                }),
            ]
        );
    }

    #[test]
    fn leaves_malformed_and_email_like_tokens_as_ordinary_text() {
        assert!(references("email@example.com @ @\"unterminated \\@literal.rs").is_empty());
    }

    #[test]
    fn reports_recognized_invalid_paths() {
        assert_eq!(
            references("@/absolute @../up @\"\" @\"bad\u{7}path\""),
            vec![
                ParsedFileReference::Failure(FileReferenceFailure {
                    token: "@/absolute".to_string(),
                    path: "/absolute".to_string(),
                    kind: FileReferenceFailureKind::AbsolutePath,
                }),
                ParsedFileReference::Failure(FileReferenceFailure {
                    token: "@../up".to_string(),
                    path: "../up".to_string(),
                    kind: FileReferenceFailureKind::Traversal,
                }),
                ParsedFileReference::Failure(FileReferenceFailure {
                    token: "@\"\"".to_string(),
                    path: "".to_string(),
                    kind: FileReferenceFailureKind::EmptyPath,
                }),
                ParsedFileReference::Failure(FileReferenceFailure {
                    token: "@\"bad\u{7}path\"".to_string(),
                    path: "bad\u{7}path".to_string(),
                    kind: FileReferenceFailureKind::UnsupportedCharacter,
                }),
            ]
        );
    }

    #[test]
    fn normalizes_paths_and_keeps_only_the_first_valid_occurrence() {
        assert_eq!(
            references("@src//./main.rs @src/main.rs @src/lib.rs"),
            vec![
                ParsedFileReference::Reference(FileReference {
                    token: "@src//./main.rs".to_string(),
                    path: "src//./main.rs".to_string(),
                    normalized_path: "src/main.rs".to_string(),
                }),
                ParsedFileReference::Reference(FileReference {
                    token: "@src/lib.rs".to_string(),
                    path: "src/lib.rs".to_string(),
                    normalized_path: "src/lib.rs".to_string(),
                }),
            ]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn accepts_relative_paths_with_colons() {
        assert!(matches!(
            references("@\"a:b\"").as_slice(),
            [ParsedFileReference::Reference(FileReference { path, .. })] if path == "a:b"
        ));
    }
}
