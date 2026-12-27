//! Append-only streamed text with O(log n) appends and O(1) clones.

use imbl::Vector;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

/// Streamed text held as a persistent list of chunks. Appending shares the
/// existing chunks with every clone instead of copying the whole reply.
/// Serialized as one string, so the on-disk format is unchanged.
#[derive(Debug, Clone, Default)]
pub struct Text {
    chunks: Vector<Arc<str>>,
}

impl Text {
    pub fn push_str(&mut self, delta: &str) {
        if !delta.is_empty() {
            self.chunks.push_back(Arc::from(delta));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Appends the whole text to `out` without joining it first.
    pub fn append_to(&self, out: &mut String) {
        self.chunks.iter().for_each(|chunk| out.push_str(chunk));
    }

    /// The whole text. Borrowed when it is a single chunk, joined otherwise.
    pub fn as_cow(&self) -> Cow<'_, str> {
        match self.chunks.len() {
            0 => Cow::Borrowed(""),
            1 => Cow::Borrowed(&self.chunks[0]),
            _ => Cow::Owned(self.to_string()),
        }
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        let mut out = Self::default();
        out.push_str(text);
        out
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chunks.iter().try_for_each(|chunk| f.write_str(chunk))
    }
}

/// Equal when the concatenations are equal, whatever the chunking.
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.bytes())
            .eq(other.chunks.iter().flat_map(|chunk| chunk.bytes()))
    }
}

impl Eq for Text {}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.bytes())
            .eq(other.bytes())
    }
}

impl Serialize for Text {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equality_ignores_chunking() {
        let mut split = Text::default();
        split.push_str("hel");
        split.push_str("lo wor");
        split.push_str("ld");
        let mut other = Text::default();
        other.push_str("hello ");
        other.push_str("world");
        assert_eq!(split, other);
        other.push_str("!");
        assert_ne!(split, other);
    }

    #[test]
    fn serializes_as_one_json_string_and_reads_back() {
        let mut text = Text::default();
        text.push_str("hello, ");
        text.push_str("wor\"ld");
        let json = serde_json::to_string(&text).unwrap();
        assert_eq!(json, serde_json::to_string("hello, wor\"ld").unwrap());
        let back: Text = serde_json::from_str(&json).unwrap();
        assert_eq!(back, text);
        assert_eq!(back.to_string(), "hello, wor\"ld");
    }

    #[test]
    fn appended_deltas_read_as_their_concatenation() {
        let mut text = Text::default();
        assert!(text.is_empty());
        for delta in ["a", "", "bc", "d"] {
            text.push_str(delta);
        }
        assert_eq!(text.as_cow(), "abcd");
        assert_eq!(text, Text::from("abcd"));
    }

    #[test]
    fn a_clone_is_unaffected_by_later_appends() {
        let mut text = Text::from("one");
        let before = text.clone();
        text.push_str(" two");
        assert_eq!(before.as_cow(), "one");
        assert_eq!(text.as_cow(), "one two");
    }
}
