//! What a run shows on stderr while it works.

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use miso_client::Replicas;
use miso_core::provider::types::ProviderPause;
use miso_core::text::one_line;
use miso_core::types::{
    Item, ItemId, ResponseItem, Session, ToolItem, ToolItemStatus, ToolKind, TurnId,
};

use crate::answer::answer_items;

/// What `activity` leaves out: the turns from before the prompt, and the items and waits already
/// printed.
pub(crate) struct Printed {
    earlier: HashSet<TurnId>,
    /// The Subagents listed but not loaded at the prompt, whose earlier turns `earlier` cannot
    /// name: theirs from before `since` are left out.
    unloaded: HashSet<u128>,
    since: SystemTime,
    items: HashSet<ItemId>,
    /// The last wait printed for each Session, by its id.
    waits: HashMap<u128, ProviderPause>,
}

impl Printed {
    /// Nothing printed yet, for a prompt sent after everything `replicas` holds now.
    pub(crate) fn before_prompt(replicas: &Replicas) -> Self {
        Self {
            earlier: sessions(replicas)
                .flat_map(Session::turns)
                .map(|turn| turn.id())
                .collect(),
            unloaded: replicas.listed_only().map(|(id, _)| id.as_u128()).collect(),
            since: SystemTime::now(),
            items: HashSet::new(),
            waits: HashMap::new(),
        }
    }
}

/// The stderr lines not yet printed, for the root and its Subagents, which it adds to `printed`.
///
/// A call has one line, once it has started or settled. Text has one once a later call has: until
/// then it may be the answer, or still be streaming. A Provider Pause has one for each wait.
pub(crate) fn activity(replicas: &Replicas, printed: &mut Printed) -> Vec<String> {
    let mut lines = new_lines(replicas, printed, |items| {
        items
            .iter()
            .rposition(|item| {
                matches!(item, Item::External(_))
                    || matches!(item, Item::Tool(tool) if has_begun(tool))
            })
            .map_or(0, |last| last + 1)
    });
    lines.extend(new_waits(replicas, printed));
    lines
}

fn new_waits(replicas: &Replicas, printed: &mut Printed) -> Vec<String> {
    let now = SystemTime::now();
    sessions(replicas)
        .filter_map(|session| {
            let pause = session.live().provider_pause()?;
            let line = pause.text(now.into())?;
            (printed.waits.insert(session.id().as_u128(), pause) != Some(pause)).then_some(line)
        })
        .collect()
}

/// The lines `activity` still held back when the run finished, without the answer.
pub(crate) fn leftover(replicas: &Replicas, printed: &mut Printed) -> Vec<String> {
    let answer = answer_items(replicas.root()).map(ResponseItem::id);
    printed.items.extend(answer);
    new_lines(replicas, printed, |items| items.len())
}

/// The lines not yet printed of the first `shown` items of each Session.
fn new_lines(
    replicas: &Replicas,
    printed: &mut Printed,
    shown: impl Fn(&[&Item]) -> usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    for session in sessions(replicas) {
        let unloaded = printed.unloaded.contains(&session.id().as_u128());
        let items: Vec<&Item> = session
            .turns()
            .iter()
            .filter(|turn| !printed.earlier.contains(&turn.id()))
            .filter_map(|turn| turn.as_assistant())
            .filter(|turn| !unloaded || SystemTime::from(turn.started_at()) >= printed.since)
            .flat_map(|turn| turn.items().iter().map(|item| &**item))
            .collect();
        for item in &items[..shown(&items)] {
            let (id, line) = match item {
                Item::Tool(tool) if has_begun(tool) => (tool.id(), call_line(tool)),
                Item::Response(response) => (response.id(), one_line(&response.text())),
                Item::External(activity) => (
                    activity.id(),
                    format!("ACP · {}", one_line(activity.title())),
                ),
                Item::Tool(_) | Item::Reasoning(_) => continue,
            };
            if printed.items.insert(id) && !line.trim().is_empty() {
                lines.push(line.trim().to_string());
            }
        }
    }
    lines
}

fn sessions(replicas: &Replicas) -> impl Iterator<Item = &Session> {
    std::iter::once(replicas.root()).chain(replicas.subagents().map(|child| child.session))
}

/// Before this a call may still be denied, which has a line of its own.
fn has_begun(tool: &ToolItem) -> bool {
    !matches!(
        tool.status(),
        ToolItemStatus::Pending | ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved
    )
}

fn call_line(tool: &ToolItem) -> String {
    let key = match tool.kind() {
        ToolKind::Shell => Some("command"),
        ToolKind::Read | ToolKind::Write | ToolKind::Edit => Some("path"),
        ToolKind::Todo | ToolKind::Skill | ToolKind::Question | ToolKind::Other => None,
    };
    let subject = key.and_then(|key| tool.canonical_arguments()?.get(key)?.as_str());
    let name = one_line(tool.name());
    let call = match subject {
        Some(subject) => format!("{name}({})", one_line(subject)),
        None => name,
    };
    match tool.status() {
        ToolItemStatus::Denied => format!("denied: {call}"),
        _ => format!("> {call}"),
    }
}

#[cfg(test)]
mod tests;
