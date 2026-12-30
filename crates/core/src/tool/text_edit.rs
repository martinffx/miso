//! The exact-text replacement rule behind the `edit` tool and plan draft edits.

use super::ToolFailure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEditError {
    /// `old_string` is empty or equal to `new_string`.
    Invalid,
    NoMatch,
    AmbiguousMatch,
    /// The result would exceed the caller's byte limit.
    TooLarge,
}

impl From<TextEditError> for ToolFailure {
    fn from(error: TextEditError) -> Self {
        match error {
            TextEditError::Invalid => Self::InvalidArguments,
            TextEditError::NoMatch => Self::NoMatch,
            TextEditError::AmbiguousMatch => Self::AmbiguousMatch,
            TextEditError::TooLarge => Self::TooLarge,
        }
    }
}

/// A replacement of exact text that must match once, unless every match is to be replaced.
#[derive(Debug)]
pub struct TextEdit<'a> {
    old: &'a str,
    new: &'a str,
    replace_all: bool,
}

impl<'a> TextEdit<'a> {
    pub fn new(old: &'a str, new: &'a str, replace_all: bool) -> Result<Self, TextEditError> {
        if old.is_empty() || old == new {
            return Err(TextEditError::Invalid);
        }
        Ok(Self {
            old,
            new,
            replace_all,
        })
    }

    /// The edited text and the number of replacements. The result's size is checked against
    /// `max_bytes` before it is allocated.
    pub fn apply(&self, text: &str, max_bytes: usize) -> Result<(String, usize), TextEditError> {
        let matches = text.match_indices(self.old).count();
        if matches == 0 {
            return Err(TextEditError::NoMatch);
        }
        if matches > 1 && !self.replace_all {
            return Err(TextEditError::AmbiguousMatch);
        }
        let length = self
            .new
            .len()
            .checked_mul(matches)
            .and_then(|added| added.checked_add(text.len() - self.old.len() * matches));
        if length.is_none_or(|length| length > max_bytes) {
            return Err(TextEditError::TooLarge);
        }
        Ok((text.replacen(self.old, self.new, matches), matches))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(
        text: &str,
        old: &str,
        new: &str,
        replace_all: bool,
        max_bytes: usize,
    ) -> Result<(String, usize), TextEditError> {
        TextEdit::new(old, new, replace_all)?.apply(text, max_bytes)
    }

    #[test]
    fn replaces_one_unique_match_or_every_non_overlapping_one() {
        assert_eq!(
            apply("one two", "two", "three", false, 100),
            Ok(("one three".into(), 1))
        );
        assert_eq!(apply("aaaa", "aa", "b", true, 100), Ok(("bb".into(), 2)));
    }

    #[test]
    fn refuses_missing_and_ambiguous_matches() {
        assert_eq!(
            apply("aa", "b", "c", true, 100),
            Err(TextEditError::NoMatch)
        );
        assert_eq!(
            apply("aa", "a", "c", false, 100),
            Err(TextEditError::AmbiguousMatch)
        );
    }

    #[test]
    fn refuses_an_edit_that_names_no_change() {
        for (old, new) in [("", "a"), ("a", "a")] {
            assert_eq!(apply("a", old, new, true, 100), Err(TextEditError::Invalid));
        }
    }

    #[test]
    fn the_result_may_reach_the_limit_but_not_pass_it() {
        assert_eq!(apply("aa", "a", "bb", true, 4), Ok(("bbbb".into(), 2)));
        assert_eq!(
            apply("aa", "a", "bb", true, 3),
            Err(TextEditError::TooLarge)
        );
    }
}
