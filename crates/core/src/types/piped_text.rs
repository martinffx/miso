//! Piped Text: literal text sent with a prompt, parsed once into a bounded, non-empty value.

use serde::{Deserialize, Serialize};

use crate::input_limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PipedTextError {
    #[error("piped input is empty")]
    Empty,
    #[error("{}", input_limits::PIPED_TEXT_LIMIT_ERROR)]
    TooLarge,
}

/// Literal text sent with a prompt, never read for commands, Skills or File References. Non-empty
/// and at most `MAX_PIPED_TEXT_BYTES` bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PipedText(String);

impl PipedText {
    pub fn parse(text: &str) -> Result<Self, PipedTextError> {
        if text.is_empty() {
            return Err(PipedTextError::Empty);
        }
        if !input_limits::piped_text_fits(text) {
            return Err(PipedTextError::TooLarge);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PipedText {
    type Error = PipedTextError;

    fn try_from(text: String) -> Result<Self, PipedTextError> {
        Self::parse(&text)
    }
}

impl From<PipedText> for String {
    fn from(text: PipedText) -> String {
        text.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_limits::MAX_PIPED_TEXT_BYTES;

    #[test]
    fn piped_text_accepts_the_limit_and_refuses_one_byte_more() {
        let at_limit = "a".repeat(MAX_PIPED_TEXT_BYTES);
        assert_eq!(
            PipedText::parse(&at_limit).unwrap().as_str(),
            at_limit,
            "the limit itself is accepted"
        );
        let over = "a".repeat(MAX_PIPED_TEXT_BYTES + 1);
        assert_eq!(PipedText::parse(&over), Err(PipedTextError::TooLarge));
    }

    #[test]
    fn the_limit_counts_bytes_not_characters() {
        // 'é' is two bytes, so this is 131,072 characters and exactly 262,144 bytes.
        let at_limit = "é".repeat(MAX_PIPED_TEXT_BYTES / 2);
        assert_eq!(at_limit.chars().count(), MAX_PIPED_TEXT_BYTES / 2);
        assert!(PipedText::parse(&at_limit).is_ok(), "at the byte limit");
        let over = "é".repeat(MAX_PIPED_TEXT_BYTES / 2 + 1);
        assert!(over.chars().count() < MAX_PIPED_TEXT_BYTES);
        assert_eq!(PipedText::parse(&over), Err(PipedTextError::TooLarge));
    }

    #[test]
    fn piped_text_refuses_empty_text_but_keeps_whitespace() {
        assert_eq!(PipedText::parse(""), Err(PipedTextError::Empty));
        for blank in [" ", "\n", "\t\n  "] {
            assert_eq!(
                PipedText::parse(blank).unwrap().as_str(),
                blank,
                "whitespace-only text is not empty and is left as given"
            );
        }
    }

    #[test]
    fn piped_text_keeps_its_contents_exactly_as_given() {
        let raw = "  @@ -1 +1 @@\n-/clear\n+ \n\t\n";
        assert_eq!(PipedText::parse(raw).unwrap().as_str(), raw);
    }

    #[test]
    fn decoding_applies_the_same_check_as_construction() {
        let valid = "a".repeat(MAX_PIPED_TEXT_BYTES);
        let decoded: PipedText =
            serde_json::from_str(&serde_json::to_string(&valid).unwrap()).unwrap();
        assert_eq!(decoded.as_str(), valid);

        let over = "a".repeat(MAX_PIPED_TEXT_BYTES + 1);
        let json = serde_json::to_string(&over).unwrap();
        assert!(serde_json::from_str::<PipedText>(&json).is_err());

        let multi_byte = "é".repeat(MAX_PIPED_TEXT_BYTES / 2 + 1);
        let json = serde_json::to_string(&multi_byte).unwrap();
        assert!(serde_json::from_str::<PipedText>(&json).is_err());

        assert!(serde_json::from_str::<PipedText>("\"\"").is_err());
        assert_eq!(
            serde_json::to_string(&PipedText::parse("@@ -1").unwrap()).unwrap(),
            "\"@@ -1\""
        );
    }
}
