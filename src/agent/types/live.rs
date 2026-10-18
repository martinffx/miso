//! State that exists only while a Session is live. Never written to a Session Record.

/// Live-only state carried by a Session in a `#[serde(skip)]` field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    /// Bumped on every `LiveSession::update`, so the UI can tell cheaply whether anything changed.
    revision: u64,
}

impl LiveState {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision += 1;
    }
}
