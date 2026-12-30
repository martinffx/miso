//! User notes attached to a decision, parsed once at the boundary.
//!
//! Question answers and approval decisions share one rule: a note is trimmed,
//! must fit the user-input limit, and an empty note means "no note".

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoteError {
    #[error("note is empty")]
    Empty,
    #[error("{}", crate::input_limits::INPUT_LIMIT_ERROR)]
    TooLong,
}

/// Trim `note`; blank becomes `None`. Errors only when the note exceeds the input limit.
pub fn normalize_note(note: Option<String>) -> Result<Option<String>, NoteError> {
    let Some(note) = note else {
        return Ok(None);
    };
    if !crate::input_limits::input_fits(&note) {
        return Err(NoteError::TooLong);
    }
    let trimmed = note.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

/// A note on an approve, deny or revise decision: trimmed, non-empty and within the input limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ApprovalNote(String);

impl ApprovalNote {
    pub fn parse(text: &str) -> Result<Self, NoteError> {
        normalize_note(Some(text.to_owned()))?
            .map(Self)
            .ok_or(NoteError::Empty)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ApprovalNote {
    type Error = NoteError;

    fn try_from(text: String) -> Result<Self, NoteError> {
        Self::parse(&text)
    }
}

impl From<ApprovalNote> for String {
    fn from(note: ApprovalNote) -> String {
        note.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_limits::MAX_USER_INPUT_CHARS;

    #[test]
    fn approval_note_rejects_empty_and_whitespace_only_input() {
        assert_eq!(ApprovalNote::parse(""), Err(NoteError::Empty));
        assert_eq!(ApprovalNote::parse(" \n\t "), Err(NoteError::Empty));
    }

    #[test]
    fn approval_note_trims_input() {
        assert_eq!(
            ApprovalNote::parse("  looks fine \n").unwrap().as_str(),
            "looks fine"
        );
    }

    #[test]
    fn approval_note_rejects_input_over_the_limit() {
        let at_limit = "a".repeat(MAX_USER_INPUT_CHARS);
        assert!(ApprovalNote::parse(&at_limit).is_ok());
        let over = "a".repeat(MAX_USER_INPUT_CHARS + 1);
        assert_eq!(ApprovalNote::parse(&over), Err(NoteError::TooLong));
    }

    #[test]
    fn approval_note_is_reparsed_when_deserialized() {
        let note: ApprovalNote = serde_json::from_str("\"  keep \"").unwrap();
        assert_eq!(note.as_str(), "keep");
        assert!(serde_json::from_str::<ApprovalNote>("\"   \"").is_err());
        assert_eq!(serde_json::to_string(&note).unwrap(), "\"keep\"");
    }

    #[test]
    fn question_note_normalisation_trims_and_drops_blank() {
        assert_eq!(normalize_note(None), Ok(None));
        assert_eq!(normalize_note(Some("  ".into())), Ok(None));
        assert_eq!(normalize_note(Some(" hi ".into())), Ok(Some("hi".into())));
        let over = "a".repeat(MAX_USER_INPUT_CHARS + 1);
        assert_eq!(normalize_note(Some(over)), Err(NoteError::TooLong));
    }
}
