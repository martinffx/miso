//! What Find matches in a Session's stored text: the fields of each turn and item the Transcript
//! stands for, counted as the UI's search counts them, and named as its entries are. Only counts
//! are kept, never the text.

use crate::tool::FileDiff;
use crate::types::{
    ApprovedPlan, DelegatedMessageStatus, Item, ItemId, MessageContent, RunOutcome, ToolItem,
    ToolItemStatus, ToolKind, Turn, TurnHeader, TurnId,
};
use serde::{Deserialize, Serialize};

/// The longest query. A match's reach in the UI, four times its folded form, must stay under what
/// its search reads in one step.
pub const MAX_QUERY_BYTES: usize = 1024;

/// The matches an answer names: the newest.
pub const MAX_MATCHES: usize = 1000;

/// A query that can be searched for: not empty, and at most `MAX_QUERY_BYTES`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Query(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("the query is empty")]
    Empty,
    #[error("the query is over {MAX_QUERY_BYTES} bytes")]
    TooLong,
}

impl TryFrom<String> for Query {
    type Error = QueryError;

    fn try_from(query: String) -> Result<Self, QueryError> {
        match query.len() {
            0 => Err(QueryError::Empty),
            1..=MAX_QUERY_BYTES => Ok(Self(query)),
            _ => Err(QueryError::TooLong),
        }
    }
}

impl From<Query> for String {
    fn from(query: Query) -> Self {
        query.0
    }
}

/// Case folding, near enough, from what `std` has: going through upper case makes `ß` `ss` and
/// gives both Greek sigmas one form.
pub fn fold_char(character: char) -> impl Iterator<Item = char> {
    character
        .to_lowercase()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
}

/// A `Query` ready to count, without a folded copy of the text.
pub struct Pattern {
    folded: Vec<char>,
    /// For each prefix of `folded`, the length of its longest proper prefix that also ends it.
    back: Vec<usize>,
}

impl Pattern {
    pub fn new(query: &Query) -> Self {
        // A match never crosses a hard break, so such a query matches nothing.
        let folded: Vec<char> = if query.0.contains('\n') {
            Vec::new()
        } else {
            query.0.chars().flat_map(fold_char).collect()
        };
        let mut back = vec![0; folded.len()];
        let mut held = 0;
        for at in 1..folded.len() {
            while held > 0 && folded[at] != folded[held] {
                held = back[held - 1];
            }
            held += usize::from(folded[at] == folded[held]);
            back[at] = held;
        }
        Self { folded, back }
    }

    /// The matches in `text`, apart: after one, the search goes on at the next character of
    /// `text`.
    pub fn count(&self, text: &str) -> usize {
        if self.folded.is_empty() {
            return 0;
        }
        let (mut count, mut held) = (0, 0);
        for character in text.chars() {
            for folded in fold_char(character) {
                while held > 0 && folded != self.folded[held] {
                    held = self.back[held - 1];
                }
                held += usize::from(folded == self.folded[held]);
                if held == self.folded.len() {
                    (count, held) = (count + 1, 0);
                    break;
                }
            }
        }
        count
    }
}

/// One match of a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    pub turn_id: TurnId,
    /// The Item the Transcript's entry is named by: the first of an answer's, and none for a
    /// turn's own text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ItemId>,
    /// Which of that entry's matches it is, from 0 in the order its text is drawn.
    pub occurrence: usize,
}

/// What a search found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub total: usize,
    /// The newest `MAX_MATCHES`, newest first.
    pub matches: Vec<Match>,
}

impl Found {
    /// What `turns`, oldest first, hold.
    pub fn of<'a>(turns: impl DoubleEndedIterator<Item = (TurnId, &'a TurnMatches)>) -> Self {
        let mut found = Self::default();
        for (turn_id, turn) in turns.rev() {
            for (item_id, count) in turn.entries().into_iter().rev() {
                found.total += count;
                let room = MAX_MATCHES - found.matches.len();
                let newest = (0..count).rev().take(room);
                found.matches.extend(newest.map(|occurrence| Match {
                    turn_id,
                    item_id,
                    occurrence,
                }));
            }
        }
        found
    }
}

/// The matches in what a turn holds besides its Items.
#[derive(Debug, Default)]
pub struct HeaderMatches {
    plan: usize,
    text: usize,
}

impl HeaderMatches {
    pub fn of(header: &TurnHeader, pattern: &Pattern) -> Self {
        let text = match header {
            TurnHeader::User(user) => {
                // A plan's item holds the whole instruction, which its block stands for.
                let items = user.items().iter();
                let texts = items.clone().filter(|item| item.plan().is_none());
                return Self {
                    plan: items
                        .filter_map(|item| item.plan())
                        .next()
                        .map_or(0, |plan| in_plan(plan, pattern)),
                    text: texts.map(|item| pattern.count(item.text())).sum(),
                };
            }
            TurnHeader::DelegatedResult(result) => {
                let attribution = result.attribution();
                let (first, second) = match &attribution.outcome {
                    RunOutcome::Completed { response } => (response, None),
                    RunOutcome::Failed {
                        error,
                        incomplete_response,
                    } => (error, Some(incomplete_response)),
                    RunOutcome::Cancelled {
                        incomplete_response,
                    }
                    | RunOutcome::Interrupted {
                        incomplete_response,
                    } => (incomplete_response, None),
                };
                pattern.count(&attribution.label)
                    + pattern.count(first)
                    + second.map_or(0, |second| pattern.count(second))
            }
            TurnHeader::DelegatedMessage(message) => {
                let reason = match message.delivery() {
                    DelegatedMessageStatus::NotDelivered { reason } => pattern.count(reason),
                    DelegatedMessageStatus::Sending | DelegatedMessageStatus::Delivered => 0,
                };
                reason
                    + match message.content() {
                        MessageContent::Text(text) | MessageContent::UserShellCall(text) => {
                            pattern.count(text)
                        }
                        MessageContent::Stop => 0,
                    }
            }
            // The Transcript draws neither.
            TurnHeader::Assistant(_) | TurnHeader::Summary(_) => 0,
        };
        Self { plan: 0, text }
    }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// Consecutive ones make one answer; an empty one is not part of it.
    Response {
        empty: bool,
    },
    Reasoning,
    /// A Shell Call or a Skill, which a User Turn shows.
    ShownCall {
        shell: bool,
    },
    OtherCall,
}

/// The matches in one Item.
#[derive(Debug)]
pub struct ItemMatches {
    id: ItemId,
    kind: Kind,
    count: usize,
}

impl ItemMatches {
    pub fn of(item: &Item, pattern: &Pattern) -> Self {
        let (id, kind, count) = match item {
            Item::Response(response) => {
                let empty = response.is_empty();
                let count = pattern.count(&response.text());
                (response.id(), Kind::Response { empty }, count)
            }
            Item::Reasoning(reasoning) => {
                let count = pattern.count(&reasoning.text());
                (reasoning.id(), Kind::Reasoning, count)
            }
            Item::Tool(tool) => return Self::of_tool(tool, pattern),
            // A card as a tool's is: its title stands where a tool's input does.
            Item::External(activity) => {
                let count = pattern.count(activity.title()) + pattern.count(activity.output());
                (activity.id(), Kind::OtherCall, count)
            }
        };
        Self { id, kind, count }
    }

    fn of_tool(tool: &ToolItem, pattern: &Pattern) -> Self {
        let kind = tool.kind();
        // An approved plan is shown as the plan, not as the call that holds it twice over.
        let approved = (kind == ToolKind::Other
            && tool.name == "plan"
            && tool.status() == ToolItemStatus::Completed)
            .then(|| ApprovedPlan::from_output(tool.result()?.output()?))
            .flatten();
        let count = match approved {
            Some(plan) => in_plan(&plan, pattern),
            None => {
                let diff = matches!(kind, ToolKind::Edit | ToolKind::Write)
                    .then(|| FileDiff::from_output(tool.result()?.output()?))
                    .flatten();
                pattern.count(tool.input())
                    + tool
                        .model_output()
                        .map_or(0, |output| pattern.count(&output))
                    + diff.map_or(0, |diff| pattern.count(&diff.diff))
            }
        };
        Self {
            id: tool.id(),
            kind: match kind {
                ToolKind::Shell => Kind::ShownCall { shell: true },
                ToolKind::Skill => Kind::ShownCall { shell: false },
                _ => Kind::OtherCall,
            },
            count,
        }
    }
}

/// The matches in one turn, which its header and Items arrive for apart, as in a Session Log.
#[derive(Debug)]
pub struct TurnMatches {
    id: TurnId,
    user: bool,
    header: HeaderMatches,
    items: Vec<ItemMatches>,
}

impl TurnMatches {
    pub fn new(header: &TurnHeader, pattern: &Pattern) -> Self {
        Self {
            id: header.id(),
            user: header.user_items().is_some(),
            header: HeaderMatches::of(header, pattern),
            items: Vec::new(),
        }
    }

    /// A turn as a `Created` line holds it, whole.
    pub fn of(turn: &Turn, pattern: &Pattern) -> Self {
        let mut matches = Self::new(&TurnHeader::from(turn), pattern);
        let items: Vec<ItemMatches> = match turn {
            Turn::User(user) => user
                .tool_items()
                .iter()
                .map(|tool| ItemMatches::of(&Item::Tool((**tool).clone()), pattern))
                .collect(),
            Turn::Assistant(assistant) => assistant
                .items()
                .iter()
                .map(|item| ItemMatches::of(item, pattern))
                .collect(),
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => Vec::new(),
        };
        matches.items = items;
        matches
    }

    /// Takes a later header of the turn, which keeps its Items.
    pub fn set_header(&mut self, header: HeaderMatches) {
        self.header = header;
    }

    /// Replaces the Item with this one's id where it stands, or inserts it after `after`, first
    /// when `None`.
    pub fn put_item(&mut self, after: Option<ItemId>, item: ItemMatches) {
        match self.items.iter().rposition(|held| held.id == item.id) {
            Some(at) => self.items[at] = item,
            None => {
                let at = after.map_or(0, |after| {
                    let held = self.items.iter().rposition(|held| held.id == after);
                    held.map_or(self.items.len(), |held| held + 1)
                });
                self.items.insert(at, item);
            }
        }
    }

    pub fn id(&self) -> TurnId {
        self.id
    }

    /// The matches of each of the Transcript's entries of the turn, in drawn order.
    pub fn entries(&self) -> Vec<(Option<ItemId>, usize)> {
        // A User Shell Call's card shows its turn instead of the text.
        let shell_call = self.user
            && self
                .items
                .iter()
                .any(|item| matches!(item.kind, Kind::ShownCall { shell: true }));
        // The plan's block is named by the turn's id.
        let mut entries = vec![(Some(self.id), self.header.plan)];
        if !shell_call {
            entries.push((None, self.header.text));
        }
        let mut answer: Option<(ItemId, usize)> = None;
        for item in &self.items {
            match item.kind {
                Kind::Response { empty: true } => {}
                Kind::Response { empty: false } => {
                    answer.get_or_insert((item.id, 0)).1 += item.count;
                }
                Kind::Reasoning | Kind::ShownCall { .. } | Kind::OtherCall => {
                    entries.extend(answer.take().map(|(id, count)| (Some(id), count)));
                    // A User Turn's other calls are its context, which stays hidden.
                    if !(self.user && matches!(item.kind, Kind::OtherCall)) {
                        entries.push((Some(item.id), item.count));
                    }
                }
            }
        }
        entries.extend(answer.map(|(id, count)| (Some(id), count)));
        entries
    }
}

fn in_plan(plan: &ApprovedPlan, pattern: &Pattern) -> usize {
    let note = plan.note.as_ref();
    pattern.count(&plan.markdown) + note.map_or(0, |note| pattern.count(note.as_str()))
}
