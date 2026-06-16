use serde::Deserialize;
use std::time::SystemTime;
use uuid::Uuid;

/// Unique identifier for a session turn.
pub type TurnId = Uuid;

/// Unique identifier for a durable assistant item.
pub type ItemId = Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub(crate) id: Uuid,
    pub(crate) turns: Vec<Turn>,
    pub(crate) pending_user_turn_ids: Vec<TurnId>,
    pub(crate) settings: CallSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    Summary(SummaryTurn),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserTurn {
    pub(crate) id: TurnId,
    pub(crate) content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantTurn {
    pub(crate) id: TurnId,
    pub(crate) items: Vec<Item>,
    pub(crate) status: TurnStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryTurn {
    pub(crate) id: TurnId,
    pub(crate) summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Response(ResponseItem),
    Thinking(ThinkingItem),
    Tool(ToolItem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentBlock {
    Text { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseItem {
    pub(crate) id: ItemId,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingItem {
    pub(crate) id: ItemId,
    pub(crate) text: String,
    pub(crate) status: ThinkingItemStatus,
    pub(crate) started_at: Option<SystemTime>,
    pub(crate) ended_at: Option<SystemTime>,
}

impl ThinkingItem {
    // Used by tests today; will be used by Agent event handling once providers
    // emit normalized thinking-token events.
    #[allow(dead_code)]
    pub(crate) fn new(text: impl Into<String>, status: ThinkingItemStatus) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: text.into(),
            status,
            started_at: None,
            ended_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolItem {
    pub(crate) id: ItemId,
    pub(crate) name: String,
    pub(crate) status: ToolItemStatus,
    pub(crate) input: String,
    pub(crate) output: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolItemStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThinkingItemStatus {
    #[default]
    Running,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TurnStatus {
    #[default]
    Streaming,
    Finalized,
    Interrupted,
}

impl UserTurn {
    pub fn id(&self) -> TurnId {
        self.id
    }

    pub fn text(&self) -> String {
        self.content
            .iter()
            .map(|block| match block {
                ContentBlock::Text { text } => text.as_str(),
            })
            .collect()
    }
}

impl AssistantTurn {
    pub fn status(&self) -> TurnStatus {
        self.status
    }

    pub fn response_text(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Response(response) => Some(response.text.as_str()),
                Item::Thinking(_) | Item::Tool(_) => None,
            })
            .collect()
    }
}

/// A user message arriving at the agent command boundary.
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

impl Default for Session {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            turns: Vec::new(),
            pending_user_turn_ids: Vec::new(),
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

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    pub fn pending_user_turn_ids(&self) -> &[TurnId] {
        &self.pending_user_turn_ids
    }

    pub fn enqueue(&mut self, message: UserMessage) -> TurnId {
        let id = Uuid::new_v4();
        self.turns.push(Turn::User(UserTurn {
            id,
            content: vec![ContentBlock::Text {
                text: message.content,
            }],
        }));
        self.pending_user_turn_ids.push(id);
        id
    }

    pub fn take_pending_user_turns_for_call(&mut self) -> Vec<TurnId> {
        std::mem::take(&mut self.pending_user_turn_ids)
    }

    pub fn start_assistant_turn(&mut self) {
        self.turns.push(Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            items: Vec::new(),
            status: TurnStatus::Streaming,
        }));
    }

    pub fn append_response_text(&mut self, delta: &str) {
        let Some(assistant) = self.active_assistant_turn_mut() else {
            return;
        };

        if let Some(Item::Response(response)) = assistant.items.last_mut() {
            response.text.push_str(delta);
            return;
        }

        assistant.items.push(Item::Response(ResponseItem {
            id: Uuid::new_v4(),
            text: delta.to_string(),
        }));
    }

    pub fn finalize_assistant_turn(&mut self) {
        if let Some(assistant) = self.active_assistant_turn_mut() {
            assistant.status = TurnStatus::Finalized;
        }
    }

    pub fn interrupt_assistant_turn(&mut self) {
        if let Some(assistant) = self.active_assistant_turn_mut() {
            assistant.status = TurnStatus::Interrupted;
        }
    }

    pub fn is_in_flight(&self) -> bool {
        self.turns.iter().rev().any(|turn| {
            matches!(
                turn,
                Turn::Assistant(assistant) if assistant.status == TurnStatus::Streaming
            )
        })
    }

    pub fn last_turn_interrupted(&self) -> bool {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| match turn {
                Turn::Assistant(assistant) => Some(assistant.status == TurnStatus::Interrupted),
                Turn::User(_) | Turn::Summary(_) => None,
            })
            .unwrap_or(false)
    }

    fn active_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.turns.iter_mut().rev().find_map(|turn| match turn {
            Turn::Assistant(assistant) if assistant.status == TurnStatus::Streaming => {
                Some(assistant)
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            items,
            status,
        })
    }

    fn response_item(text: &str) -> Item {
        Item::Response(ResponseItem {
            id: Uuid::new_v4(),
            text: text.to_string(),
        })
    }

    #[test]
    fn user_message_new() {
        let msg = UserMessage::new("hello");
        assert_eq!(msg.content, "hello");
    }

    #[test]
    fn session_default_is_empty() {
        let session = Session::default();
        assert_ne!(session.id, Uuid::nil());
        assert!(session.turns.is_empty());
        assert!(session.pending_user_turn_ids.is_empty());
        assert_eq!(session.settings.model, "gpt-4o-mini");
        assert_eq!(session.settings.reasoning_effort, None);
    }

    #[test]
    fn session_default_ids_are_unique() {
        let first = Session::default();
        let second = Session::default();

        assert_ne!(first.id, second.id);
    }

    #[test]
    fn session_enqueue_creates_user_turn_and_pending_id() {
        let mut session = Session::default();

        let turn_id = session.enqueue(UserMessage::new("hello"));

        assert_eq!(session.pending_user_turn_ids, vec![turn_id]);
        assert_eq!(session.turns.len(), 1);
        assert_eq!(
            session.turns[0],
            Turn::User(UserTurn {
                id: turn_id,
                content: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            })
        );
    }

    #[test]
    fn pending_ids_are_returned_in_order_and_cleared() {
        let mut session = Session::default();
        let first = session.enqueue(UserMessage::new("first"));
        let second = session.enqueue(UserMessage::new("second"));

        let pending = session.take_pending_user_turns_for_call();

        assert_eq!(pending, vec![first, second]);
        assert!(session.pending_user_turn_ids.is_empty());
    }

    #[test]
    fn assistant_turn_start_append_finalize_and_in_flight_detection() {
        let mut session = Session::default();

        assert!(!session.is_in_flight());
        session.start_assistant_turn();
        assert!(session.is_in_flight());

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status, TurnStatus::Streaming);
        assert_eq!(assistant.response_text(), "");

        session.append_response_text("hello");
        session.append_response_text(" world");
        session.finalize_assistant_turn();

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
        assert_eq!(assistant.status, TurnStatus::Finalized);
        assert!(!session.is_in_flight());
    }

    #[test]
    fn interrupt_keeps_partial_text_even_when_pending_user_turns_follow() {
        let mut session = Session::default();
        session.start_assistant_turn();
        session.append_response_text("partial");
        let user_turn_id = session.enqueue(UserMessage::new("follow up"));

        session.interrupt_assistant_turn();

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "partial");
        assert_eq!(assistant.status, TurnStatus::Interrupted);
        assert!(session.last_turn_interrupted());
        assert_eq!(session.pending_user_turn_ids, vec![user_turn_id]);
    }

    #[test]
    fn multiple_response_items_concatenate_without_separator() {
        let assistant = AssistantTurn {
            id: Uuid::new_v4(),
            items: vec![response_item("hello"), response_item(" world")],
            status: TurnStatus::Finalized,
        };

        assert_eq!(assistant.response_text(), "hello world");
    }

    #[test]
    fn append_response_text_updates_streaming_assistant_before_later_user_turns() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![response_item("hello")],
            )],
            ..Session::default()
        };
        session.enqueue(UserMessage::new("follow up"));

        session.append_response_text(" world");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
    }

    #[test]
    fn append_response_text_creates_new_response_after_non_response_items() {
        let mut session = Session {
            turns: vec![assistant_turn(
                TurnStatus::Streaming,
                vec![
                    response_item("hello"),
                    Item::Tool(ToolItem {
                        id: Uuid::new_v4(),
                        name: "bash".to_string(),
                        status: ToolItemStatus::Completed,
                        input: "pwd".to_string(),
                        output: Some("/tmp".to_string()),
                    }),
                ],
            )],
            ..Session::default()
        };

        session.append_response_text(" world");

        let Turn::Assistant(assistant) = &session.turns[0] else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.response_text(), "hello world");
        assert!(matches!(assistant.items.last(), Some(Item::Response(_))));
        assert!(matches!(
            assistant.items.as_slice(),
            [Item::Response(_), Item::Tool(_), Item::Response(_)]
        ));
    }
}
