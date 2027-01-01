//! Compare and send: the ACP updates that bring an editor level with a Session, given a record of
//! what it was already sent. Pure: no IO, and the caller owns the ACP session id.
//!
//! ACP ids are Miso item ids, so live updates, a replay and a catch-up after a lag agree. A user
//! item has no id and is keyed by its turn and index.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v1::schema::{
    ConfigOptionUpdate, ContentChunk, MessageId, Plan, SessionConfigOption, SessionInfoUpdate,
    SessionUpdate, ToolCall, ToolCallUpdate, ToolCallUpdateFields, UsageUpdate,
};

use super::convert::{self, Offer};
use miso_client::{MAX_TITLE_CHARS, UserKey};
use miso_core::identity::same_map;
use miso_core::protocol::ProviderStatus;
use miso_core::tool::context::ToolProgress;
use miso_core::types::{
    Item, ItemId, Session, ToolItem, ToolKind, Turn, TurnId, UserTurn, UserTurnStatus,
};

/// What the editor has of one item.
enum Seen {
    /// The text sent so far, kept whole to tell an extension from a rewrite. `diverged` is set
    /// while the item's text does not extend it, so the warning is given once.
    Text { sent: String, diverged: bool },
    /// The last state sent, and the turn that holds the call.
    Tool { call: Box<ToolCall>, turn: TurnId },
}

struct ItemSent {
    /// The assistant item compared last: the same `Arc` has nothing new.
    from: Option<Arc<Item>>,
    seen: Seen,
}

#[derive(Clone, Copy)]
enum Chunk {
    Message,
    Thought,
}

/// What an editor has been sent of one Session. It outlives Sessions: an item or turn that goes
/// away is not unsent, and comes back without being sent again.
pub(super) struct Sent {
    /// Makes the paths of `edit` and `write` absolute.
    root: PathBuf,
    /// The turns of the last compare, by id: the same `Arc` is skipped.
    turns: HashMap<TurnId, Arc<Turn>>,
    items: HashMap<ItemId, ItemSent>,
    /// User items decided: sent, or ours. A key stays decided.
    users: HashSet<UserKey>,
    /// The live progress of the last compare. It sits beside the turns, so a shared turn may still
    /// have news.
    progress: imbl::HashMap<ItemId, Arc<ToolProgress>>,
    plan: Plan,
    usage: Option<UsageUpdate>,
    title: Option<String>,
    /// The turn `title` was read from.
    title_turn: Option<Arc<Turn>>,
    /// What config options are built from; none until the thread offers any.
    offering: Option<Offering>,
}

/// An offer of config options, and what the editor has of them.
struct Offering {
    offer: Offer,
    sent: Option<Vec<SessionConfigOption>>,
}

impl Sent {
    /// Nothing sent yet, as for `session/load`, which replays the whole Session.
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            turns: HashMap::new(),
            items: HashMap::new(),
            users: HashSet::new(),
            progress: imbl::HashMap::new(),
            plan: Plan::new(Vec::new()),
            usage: None,
            title: None,
            title_turn: None,
            offering: None,
        }
    }

    /// Lets go of the Session compared last, and keeps what the editor was sent of it. The next
    /// compare walks the whole Session again.
    pub(super) fn release(&mut self) {
        self.turns.clear();
        for item in self.items.values_mut() {
            item.from = None;
        }
        self.progress = imbl::HashMap::new();
        self.title_turn = None;
    }

    /// The editor is offered config options from `offer` on. Their first sending is `options`.
    pub(super) fn offering(mut self, offer: Offer) -> Self {
        self.offering = Some(Offering { offer, sent: None });
        self
    }

    /// The options for `session`, which count as sent: the answer to the call that opens a thread
    /// or changes an option. Empty when none are offered.
    pub(super) fn options(&mut self, session: &Session) -> Vec<SessionConfigOption> {
        let Some(offering) = &mut self.offering else {
            return Vec::new();
        };
        let options = convert::config_options(session, &offering.offer);
        offering.sent = Some(options.clone());
        options
    }

    /// Which providers are signed in, as read: their models are offered from the next compare.
    pub(super) fn signed_in(&mut self, statuses: Vec<ProviderStatus>) {
        if let Some(Offering { offer, .. }) = &mut self.offering {
            offer.providers = Some(statuses);
        }
    }

    /// Everything `session` holds counts as sent, for `session/resume`, which attaches without a
    /// replay: later content goes out as what follows, the rest of a half-streamed text as its
    /// suffix and a running call as an update. The plan, usage and title are state, not history,
    /// so the first compare still sends them (the plan only when it is not empty).
    pub(super) fn primed(root: PathBuf, session: &Session) -> Self {
        let mut sent = Self::new(root);
        sent.compare(session, &HashSet::new());
        sent.state_unsent()
    }

    /// As `primed`, for a Subagent on a later Assignment than the editor knew of: only the turns
    /// up to Assistant Turn number `assistant_turns`, which precede it, count as sent.
    pub(super) fn primed_before(root: PathBuf, session: &Session, assistant_turns: usize) -> Self {
        let mut sent = Self::new(root);
        let mut left = assistant_turns;
        for turn in session.turns() {
            if left == 0 {
                break;
            }
            left -= usize::from(matches!(**turn, Turn::Assistant(_)));
            sent.turn(
                turn,
                session,
                &HashSet::new(),
                &HashSet::new(),
                &mut Vec::new(),
            );
        }
        sent.state_unsent()
    }

    /// The plan, usage and title are still to be sent.
    fn state_unsent(mut self) -> Self {
        self.plan = Plan::new(Vec::new());
        self.usage = None;
        self.title = None;
        self.title_turn = None;
        self
    }

    /// The updates that bring the editor up to `session`, in transcript order, and the record
    /// advanced past them. `ours` names the user items this editor sent itself; they are never
    /// echoed.
    pub(super) fn compare(
        &mut self,
        session: &Session,
        ours: &HashSet<UserKey>,
    ) -> Vec<SessionUpdate> {
        let mut out = Vec::new();
        self.title(session, &mut out);
        let moved = self.moved_progress(session);
        let dirty: HashSet<TurnId> = moved
            .iter()
            .filter_map(|id| match self.items.get(id)?.seen {
                Seen::Tool { turn, .. } => Some(turn),
                Seen::Text { .. } => None,
            })
            .collect();
        for turn in session.turns() {
            let id = turn.id();
            let shared = self
                .turns
                .get(&id)
                .is_some_and(|seen| Arc::ptr_eq(seen, turn));
            if shared && !dirty.contains(&id) {
                continue;
            }
            self.turn(turn, session, ours, &moved, &mut out);
        }
        let plan = convert::plan(session.todos());
        if plan != self.plan {
            out.push(SessionUpdate::Plan(plan.clone()));
            self.plan = plan;
        }
        if let Some(usage) = convert::usage(session.usage())
            && self.usage.as_ref() != Some(&usage)
        {
            out.push(SessionUpdate::UsageUpdate(usage.clone()));
            self.usage = Some(usage);
        }
        if let Some(offering) = &mut self.offering {
            let options = convert::config_options(session, &offering.offer);
            if offering.sent.as_ref() != Some(&options) {
                out.push(SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                    options.clone(),
                )));
                offering.sent = Some(options);
            }
        }
        out
    }

    /// The updates for one turn of `session`, whose live progress moved for `moved`.
    fn turn(
        &mut self,
        turn: &Arc<Turn>,
        session: &Session,
        ours: &HashSet<UserKey>,
        moved: &HashSet<ItemId>,
        out: &mut Vec<SessionUpdate>,
    ) {
        let id = turn.id();
        if session.is_oversized(id) {
            // It holds nothing to show, so say so, once.
            if self.turns.insert(id, turn.clone()).is_none() {
                out.push(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    "This turn is too large to show.".into(),
                )));
            }
            return;
        }
        match &**turn {
            Turn::User(user) => self.user_turn(user, session, ours, out),
            Turn::Assistant(assistant) => {
                for item in assistant.items() {
                    self.assistant_item(id, item, session, moved, out);
                }
            }
            // The Subagent is its own thread, and the TUI shows no content for a summary.
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => return,
        }
        self.turns.insert(id, turn.clone());
    }

    /// The first User Turn's title as one line, when it is known and changed.
    fn title(&mut self, session: &Session, out: &mut Vec<SessionUpdate>) {
        let Some((turn, user)) = session
            .turns()
            .iter()
            .find_map(|turn| turn.as_user().map(|user| (turn, user)))
        else {
            return;
        };
        if self
            .title_turn
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, turn))
        {
            return;
        }
        self.title_turn = Some(turn.clone());
        let title = convert::one_line(&user.title(), MAX_TITLE_CHARS);
        if title.is_some() && title != self.title {
            out.extend(title.clone().map(|title| {
                SessionUpdate::SessionInfoUpdate(SessionInfoUpdate::new().title(title))
            }));
            self.title = title;
        }
    }

    /// The tools whose live progress differs from the last compare.
    fn moved_progress(&mut self, session: &Session) -> HashSet<ItemId> {
        let now = session.live().tool_progress();
        if same_map(&self.progress, now) {
            return HashSet::new();
        }
        let differing = |from: &imbl::HashMap<ItemId, Arc<ToolProgress>>,
                         to: &imbl::HashMap<ItemId, Arc<ToolProgress>>| {
            from.iter()
                .filter(|(id, progress)| {
                    to.get(*id)
                        .is_none_or(|other| !Arc::ptr_eq(progress, other))
                })
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        };
        let mut moved: HashSet<ItemId> = differing(now, &self.progress).into_iter().collect();
        moved.extend(differing(&self.progress, now));
        self.progress = now.clone();
        moved
    }

    fn user_turn(
        &mut self,
        user: &UserTurn,
        session: &Session,
        ours: &HashSet<UserKey>,
        out: &mut Vec<SessionUpdate>,
    ) {
        // A User Shell Call shows as its card, not as the `!command` text. A Pending or
        // Materializing turn can still be removed and restored, so it is not echoed yet.
        let echo = !user
            .tool_items()
            .iter()
            .any(|tool| tool.kind() == ToolKind::Shell)
            && !matches!(
                user.status(),
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            );
        for (index, item) in user.items().iter().enumerate() {
            let key = UserKey {
                turn: user.id(),
                index,
            };
            if self.users.contains(&key) {
                continue;
            }
            if ours.contains(&key) {
                self.users.insert(key);
            } else if echo {
                self.users.insert(key);
                if !item.text().is_empty() {
                    let chunk = ContentChunk::new(item.text().into())
                        .message_id(Some(MessageId::new(key.to_string())));
                    out.push(SessionUpdate::UserMessageChunk(chunk));
                }
            }
        }
        // File Reference reads stay hidden, as in the TUI.
        for tool in user.tool_items() {
            if matches!(tool.kind(), ToolKind::Shell | ToolKind::Skill) {
                self.tool(tool.id(), user.id(), None, tool, session, out);
            }
        }
    }

    fn assistant_item(
        &mut self,
        turn: TurnId,
        held: &Arc<Item>,
        session: &Session,
        moved: &HashSet<ItemId>,
        out: &mut Vec<SessionUpdate>,
    ) {
        let id = match &**held {
            Item::External(activity) => activity.id(),
            Item::Response(response) => response.id(),
            Item::Reasoning(reasoning) => reasoning.id(),
            Item::Tool(tool) => tool.id(),
        };
        let unchanged = self
            .items
            .get(&id)
            .and_then(|sent| sent.from.as_ref())
            .is_some_and(|from| Arc::ptr_eq(from, held));
        if unchanged && !moved.contains(&id) {
            return;
        }
        match &**held {
            Item::Response(response) => {
                self.text(id, held, &response.text(), Chunk::Message, out);
            }
            // What the TUI shows as Thinking: the summary, never the raw content.
            Item::Reasoning(reasoning) => {
                self.text(id, held, &reasoning.text(), Chunk::Thought, out);
            }
            Item::External(activity) => {
                use agent_client_protocol::v1::schema::{
                    ContentBlock, ToolCallContent, ToolCallStatus,
                };
                use miso_core::types::ExternalStatus;
                let status = match activity.status() {
                    ExternalStatus::Pending => ToolCallStatus::Pending,
                    ExternalStatus::InProgress => ToolCallStatus::InProgress,
                    ExternalStatus::Completed => ToolCallStatus::Completed,
                    ExternalStatus::Failed | ExternalStatus::Interrupted => ToolCallStatus::Failed,
                };
                let mut call = ToolCall::new(id.to_string(), format!("ACP · {}", activity.title()))
                    .status(status);
                if !activity.output().is_empty() {
                    call = call.content(vec![ToolCallContent::Content(
                        agent_client_protocol::v1::schema::Content::new(ContentBlock::from(
                            activity.output().to_owned(),
                        )),
                    )]);
                }
                self.send_call(id, turn, Some(held.clone()), call, out);
            }
            Item::Tool(tool) => self.tool(id, turn, Some(held.clone()), tool, session, out),
        }
    }

    /// Sends what extends the text sent; a text that no longer does is left as it is.
    fn text(
        &mut self,
        id: ItemId,
        held: &Arc<Item>,
        text: &str,
        chunk: Chunk,
        out: &mut Vec<SessionUpdate>,
    ) {
        let entry = self.items.entry(id).or_insert_with(|| ItemSent {
            from: None,
            seen: Seen::Text {
                sent: String::new(),
                diverged: false,
            },
        });
        entry.from = Some(held.clone());
        let Seen::Text { sent, diverged } = &mut entry.seen else {
            return;
        };
        match text.strip_prefix(sent.as_str()) {
            Some(suffix) => {
                *diverged = false;
                if !suffix.is_empty() {
                    sent.push_str(suffix);
                    let chunk_update = ContentChunk::new(suffix.into())
                        .message_id(Some(MessageId::new(id.to_string())));
                    out.push(match chunk {
                        Chunk::Message => SessionUpdate::AgentMessageChunk(chunk_update),
                        Chunk::Thought => SessionUpdate::AgentThoughtChunk(chunk_update),
                    });
                }
            }
            None if !*diverged => {
                *diverged = true;
                tracing::warn!(%id, "text no longer extends what the editor was sent; leaving it");
            }
            None => {}
        }
    }

    /// The whole call on first sight, later only what changed.
    fn tool(
        &mut self,
        id: ItemId,
        turn: TurnId,
        from: Option<Arc<Item>>,
        tool: &ToolItem,
        session: &Session,
        out: &mut Vec<SessionUpdate>,
    ) {
        let progress = session.live().tool_progress().get(&id).map(|p| &**p);
        let call = convert::tool_call(tool, &self.root, progress);
        self.send_call(id, turn, from, call, out);
    }

    fn send_call(
        &mut self,
        id: ItemId,
        turn: TurnId,
        from: Option<Arc<Item>>,
        call: ToolCall,
        out: &mut Vec<SessionUpdate>,
    ) {
        match self.items.get_mut(&id) {
            Some(ItemSent {
                from: held,
                seen: Seen::Tool { call: last, .. },
            }) => {
                out.extend(update(last, &call).map(SessionUpdate::ToolCallUpdate));
                **last = call;
                *held = from;
            }
            _ => {
                out.push(SessionUpdate::ToolCall(call.clone()));
                self.items.insert(
                    id,
                    ItemSent {
                        from,
                        seen: Seen::Tool {
                            call: Box::new(call),
                            turn,
                        },
                    },
                );
            }
        }
    }
}

/// The fields of `new` that differ from `last`, or `None` when none does.
fn update(last: &ToolCall, new: &ToolCall) -> Option<ToolCallUpdate> {
    let fields = ToolCallUpdateFields::new()
        .kind((last.kind != new.kind).then_some(new.kind))
        .status((last.status != new.status).then_some(new.status))
        .title((last.title != new.title).then(|| new.title.clone()))
        .content((last.content != new.content).then(|| new.content.clone()))
        .locations((last.locations != new.locations).then(|| new.locations.clone()))
        .raw_input(
            (last.raw_input != new.raw_input)
                .then(|| new.raw_input.clone())
                .flatten(),
        );
    (fields != ToolCallUpdateFields::new())
        .then(|| ToolCallUpdate::new(new.tool_call_id.clone(), fields))
}

#[cfg(test)]
mod tests;
