use serde::Deserialize;
use uuid::Uuid;

/// Unique identifier for a conversation entry.
pub type EntryId = Uuid;

/// A single entry in the conversation log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    id: EntryId,
    role: Role,
    content: EntryContent,
    status: EntryStatus,
}

impl Entry {
    pub fn new_text(role: Role, text: impl Into<String>, status: EntryStatus) -> Self {
        Self {
            id: Uuid::new_v4(),
            role,
            content: EntryContent::Text(text.into()),
            status,
        }
    }

    pub fn new_user(text: impl Into<String>) -> Self {
        Self::new_text(Role::User, text, EntryStatus::Finalized)
    }

    pub fn new_assistant_streaming() -> Self {
        Self::new_text(Role::Assistant, String::new(), EntryStatus::Streaming)
    }

    pub fn append_text(&mut self, delta: &str) {
        let EntryContent::Text(ref mut text) = self.content;
        text.push_str(delta);
    }

    pub fn id(&self) -> EntryId {
        self.id
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn content(&self) -> &EntryContent {
        &self.content
    }

    pub fn text(&self) -> Option<&str> {
        match &self.content {
            EntryContent::Text(text) => Some(text.as_str()),
        }
    }

    pub fn has_text(&self) -> bool {
        self.text().is_some_and(|text| !text.is_empty())
    }

    pub fn status(&self) -> EntryStatus {
        self.status
    }

    pub fn mark_status(&mut self, status: EntryStatus) {
        self.status = status;
    }
}

/// Who spoke in this entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

/// The content of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryContent {
    Text(String),
    // ToolCall and ToolResult are stubbed for v2
}

/// The lifecycle status of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EntryStatus {
    /// Entry is being built, text is growing.
    #[default]
    Streaming,
    /// Complete, ready for scrollback.
    Finalized,
    /// Partial, kept but marked as cut.
    Interrupted,
}

/// A user message waiting to be submitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage {
    pub content: String,
}

impl UserMessage {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
        }
    }
}

/// Per-call settings that can change mid-session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSettings {
    pub model: String,
    pub reasoning_effort: Option<Effort>,
}

impl Default for CallSettings {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".to_string(),
            reasoning_effort: None,
        }
    }
}

impl CallSettings {
    pub fn with_model(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }
}

/// Reasoning effort level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

/// The session owns the conversation log and queued messages.
///
/// The log is the conversation that happened. The queue is what the user
/// has said while the agent was busy — already said, already part of the
/// conversation, not a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    id: Uuid,
    log: Vec<Entry>,
    queue: Vec<UserMessage>,
    settings: CallSettings,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            log: Vec::new(),
            queue: Vec::new(),
            settings: CallSettings::default(),
        }
    }
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_settings(settings: CallSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn log(&self) -> &[Entry] {
        &self.log
    }

    pub fn queue(&self) -> &[UserMessage] {
        &self.queue
    }

    pub fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub fn push_entry(&mut self, entry: Entry) {
        self.log.push(entry);
    }

    pub fn last_entry(&self) -> Option<&Entry> {
        self.log.last()
    }

    pub fn has_queued_messages(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn set_model(&mut self, model: String) {
        self.settings.model = model;
    }

    /// Enqueue a user message to be submitted on the next cycle.
    pub fn enqueue(&mut self, message: UserMessage) {
        self.queue.push(message);
    }

    /// Drain the queue into the log as finalized user entries.
    pub fn drain_queue_into_log(&mut self) {
        for msg in self.queue.drain(..) {
            self.log.push(Entry::new_user(msg.content));
        }
    }

    /// Returns true if the last entry is streaming (i.e., a cycle is in flight).
    pub fn is_in_flight(&self) -> bool {
        self.log
            .last()
            .is_some_and(|e| e.status() == EntryStatus::Streaming)
    }

    /// Returns the in-flight entry if any.
    pub fn in_flight_entry_mut(&mut self) -> Option<&mut Entry> {
        self.log
            .last_mut()
            .filter(|e| e.status() == EntryStatus::Streaming)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_new_user_has_correct_fields() {
        let entry = Entry::new_user("hello");
        assert_eq!(entry.role(), Role::User);
        assert_eq!(entry.content(), &EntryContent::Text("hello".to_string()));
        assert_eq!(entry.status(), EntryStatus::Finalized);
    }

    #[test]
    fn entry_new_assistant_streaming_is_empty() {
        let entry = Entry::new_assistant_streaming();
        assert_eq!(entry.role(), Role::Assistant);
        assert_eq!(entry.content(), &EntryContent::Text(String::new()));
        assert_eq!(entry.status(), EntryStatus::Streaming);
    }

    #[test]
    fn entry_append_text_grows_content() {
        let mut entry = Entry::new_assistant_streaming();
        entry.append_text("hello");
        entry.append_text(" world");
        assert_eq!(
            entry.content(),
            &EntryContent::Text("hello world".to_string())
        );
    }

    #[test]
    fn entry_id_is_unique() {
        let e1 = Entry::new_user("a");
        let e2 = Entry::new_user("b");
        assert_ne!(e1.id(), e2.id());
    }

    #[test]
    fn user_message_new() {
        let msg = UserMessage::new("hello");
        assert_eq!(msg.content, "hello");
    }

    #[test]
    fn session_default_is_empty() {
        let session = Session::default();
        assert_ne!(session.id(), Uuid::nil());
        assert!(session.log().is_empty());
        assert!(session.queue().is_empty());
        assert_eq!(session.settings().model, "gpt-4o-mini");
        assert_eq!(session.settings().reasoning_effort, None);
    }

    #[test]
    fn session_default_ids_are_unique() {
        let first = Session::default();
        let second = Session::default();

        assert_ne!(first.id(), second.id());
    }

    #[test]
    fn session_enqueue_adds_to_queue() {
        let mut session = Session::default();
        session.enqueue(UserMessage::new("hello"));
        assert_eq!(session.queue().len(), 1);
        assert_eq!(session.queue()[0].content, "hello");
    }

    #[test]
    fn session_drain_queue_moves_to_log() {
        let mut session = Session::default();
        session.enqueue(UserMessage::new("hello"));
        session.enqueue(UserMessage::new("world"));
        session.drain_queue_into_log();
        assert!(session.queue().is_empty());
        assert_eq!(session.log().len(), 2);
        assert_eq!(session.log()[0].role(), Role::User);
        assert_eq!(session.log()[1].role(), Role::User);
    }

    #[test]
    fn session_is_in_flight_when_last_entry_streaming() {
        let mut session = Session::default();
        assert!(!session.is_in_flight());
        session.push_entry(Entry::new_user("hello"));
        assert!(!session.is_in_flight());
        session.push_entry(Entry::new_assistant_streaming());
        assert!(session.is_in_flight());
    }

    #[test]
    fn session_in_flight_entry_mut_returns_last_when_streaming() {
        let mut session = Session::default();
        assert!(session.in_flight_entry_mut().is_none());
        session.push_entry(Entry::new_user("hello"));
        assert!(session.in_flight_entry_mut().is_none());
        session.push_entry(Entry::new_assistant_streaming());
        let entry = session.in_flight_entry_mut().unwrap();
        assert_eq!(entry.role(), Role::Assistant);
        entry.append_text("partial");
        assert_eq!(
            session.last_entry().unwrap().content(),
            &EntryContent::Text("partial".to_string())
        );
    }
}
