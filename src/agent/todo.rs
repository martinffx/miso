use serde::{Deserialize, Serialize};

pub const MAX_TODOS: usize = 20;
pub const MAX_TODO_CONTENT_CHARS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Todo,
    InProgress,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoUpdate {
    pub todos: Vec<TodoItem>,
}

impl TodoUpdate {
    pub(crate) fn decode(value: serde_json::Value) -> Result<Self, String> {
        let update: Self = serde_json::from_value(value).map_err(|error| error.to_string())?;
        validate_todos(update.todos.iter()).map_err(str::to_owned)?;
        Ok(update)
    }

    pub(crate) fn from_result(result: &crate::miso_core::tool::ToolResult) -> Result<Self, String> {
        let data = result
            .output()
            .and_then(|output| output.data.as_deref())
            .ok_or_else(|| "successful todo result is missing its checklist snapshot".to_owned())?;
        Self::decode(data.clone())
    }
}

pub(crate) fn validate_todos<'a>(
    todos: impl ExactSizeIterator<Item = &'a TodoItem> + Clone,
) -> Result<(), &'static str> {
    if todos.len() > MAX_TODOS {
        return Err("a checklist may contain at most 20 items, including done items");
    }
    for item in todos.clone() {
        if item.content.trim().is_empty() {
            return Err("todo content must not be blank");
        }
        if item.content.chars().count() > MAX_TODO_CONTENT_CHARS {
            return Err("todo content must not exceed 1000 Unicode characters");
        }
    }
    if todos
        .filter(|item| item.status == TodoStatus::InProgress)
        .count()
        > 1
    {
        return Err("only one todo may be in_progress");
    }
    Ok(())
}
