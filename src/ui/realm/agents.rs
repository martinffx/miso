use super::slash::PickerItem;
use crate::agent::types::{RunOutcome, Session};

#[derive(Debug)]
pub(crate) struct Inspector {
    pub session_id: uuid::Uuid,
    pub scroll: usize,
}

pub(crate) fn status(session: &Session) -> &'static str {
    match session.delegation().and_then(|d| d.outcome.as_ref()) {
        None => "running",
        Some(RunOutcome::Completed { .. }) => "completed",
        Some(RunOutcome::Failed { .. }) => "failed · incomplete",
        Some(RunOutcome::Cancelled { .. }) => "cancelled · incomplete",
        Some(RunOutcome::Interrupted { .. }) => "interrupted · incomplete",
    }
}

pub(crate) fn picker_items<'a>(sessions: impl Iterator<Item = &'a Session>) -> Vec<PickerItem> {
    let mut children: Vec<_> = sessions.filter(|s| s.delegation().is_some()).collect();
    children.sort_by_key(|s| s.id());
    children
        .into_iter()
        .map(|s| {
            let d = s.delegation().unwrap();
            PickerItem::new(
                s.id().to_string(),
                format!("{} · {}", d.label, d.definition),
                status(s),
            )
        })
        .collect()
}

pub(crate) fn progress_chunks(
    progress: &crate::tool::context::ToolProgress,
) -> Vec<crate::agent::shell::ShellOutputChunk> {
    progress
        .data
        .as_ref()
        .and_then(|data| data.get("chunks"))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_else(|| {
            vec![crate::agent::shell::ShellOutputChunk::Stdout(
                progress.text.clone(),
            )]
        })
}
