use super::*;
use agent_client_protocol::v1::schema::{ContentBlock, PlanEntry};
use miso_core::protocol::AgentError;
use miso_core::todo::{TodoItem, TodoStatus};
use miso_core::types::event::LiveDelta;
use miso_core::types::{
    UserMessage, apply_certain_decider, apply_complete_reasoning, apply_decider,
    apply_reasoning_summary, apply_response_text, apply_start_assistant_turn,
};
use std::collections::BTreeMap;

fn root() -> PathBuf {
    PathBuf::from("/work/space")
}

fn none() -> HashSet<UserKey> {
    HashSet::new()
}

// ---- building a Session through the real deciders and streaming deltas

/// A User Turn the model has taken up: Pending, Ready, Submitting, Done.
fn user_turn(session: &mut Session, text: &str) -> TurnId {
    let id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.mark_user_turn_ready(id)).unwrap();
    apply_certain_decider(session, |s| s.select_ready_user_turns());
    apply_decider(session, |s| s.mark_submitting_user_turns_done(&[id])).unwrap();
    id
}

fn tool_call(session: &mut Session, name: &str, call: &str, input: &str) -> ItemId {
    apply_decider(session, |s| {
        s.append_provider_tool_call(format!("fc_{call}"), call, name, input)
    })
    .unwrap()
}

fn run_tool(session: &mut Session, id: ItemId) {
    apply_decider(session, |s| {
        s.prepare_provider_tool(id, miso_core::tool::GateRequest::new(serde_json::json!({})))
    })
    .unwrap();
    apply_decider(session, |s| s.start_provider_tool_item(id)).unwrap();
}

fn settle_tool(session: &mut Session, id: ItemId, text: &str) {
    apply_decider(session, |s| {
        s.settle_provider_tool(
            id,
            miso_core::tool::ToolResult::from_execution(Ok(text.into()), true),
        )
    })
    .unwrap();
}

fn progress(session: &mut Session, id: ItemId, text: &str) {
    let delta = LiveDelta::ToolProgress {
        item_id: id,
        progress: ToolProgress {
            text: text.into(),
            data: None,
            started_at: None,
        },
    };
    *session = session.stream(&delta).unwrap();
}

fn todos(session: &mut Session, contents: &[&str]) {
    let todos = contents
        .iter()
        .map(|content| TodoItem {
            content: (*content).into(),
            status: TodoStatus::Todo,
        })
        .collect();
    apply_decider(session, |s| s.replace_todos(todos)).unwrap();
}

fn usage(session: &mut Session) {
    let usage = serde_json::from_value(serde_json::json!({
        "tokens": {"input": 10, "cached": 0, "output": 5},
        "cost": "Unknown",
        "context": {"used": 15, "window": 1000},
    }))
    .unwrap();
    apply_certain_decider(session, |s| {
        s.record_usage(&"openai/gpt-a".parse().unwrap(), usage)
    });
}

fn assistant_items(session: &Session) -> Vec<Arc<Item>> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter().cloned())
        .collect()
}

// ---- reading what was sent

/// What the editor ends up showing, from the updates joined: text by message id, each tool
/// call with its updates applied, and the last plan, usage and title; with the order in which
/// ids first appeared.
#[derive(Debug, Default, PartialEq)]
struct Shown {
    order: Vec<String>,
    texts: BTreeMap<String, (&'static str, String)>,
    tools: BTreeMap<String, ToolCall>,
    plan: Vec<PlanEntry>,
    usage: Option<UsageUpdate>,
    title: Option<String>,
}

impl Shown {
    fn add(&mut self, updates: Vec<SessionUpdate>) {
        for update in updates {
            match update {
                SessionUpdate::UserMessageChunk(chunk) => self.chunk("user", chunk),
                SessionUpdate::AgentMessageChunk(chunk) => self.chunk("agent", chunk),
                SessionUpdate::AgentThoughtChunk(chunk) => self.chunk("thought", chunk),
                SessionUpdate::ToolCall(call) => {
                    let id = call.tool_call_id.to_string();
                    assert!(
                        self.tools.insert(id.clone(), call).is_none(),
                        "{id} sent twice"
                    );
                    self.order.push(id);
                }
                SessionUpdate::ToolCallUpdate(update) => {
                    let call = self
                        .tools
                        .get_mut(&update.tool_call_id.to_string())
                        .expect("an update follows its call");
                    let fields = update.fields;
                    call.kind = fields.kind.unwrap_or(call.kind);
                    call.status = fields.status.unwrap_or(call.status);
                    call.title = fields.title.unwrap_or_else(|| call.title.clone());
                    call.content = fields.content.unwrap_or_else(|| call.content.clone());
                    call.locations = fields.locations.unwrap_or_else(|| call.locations.clone());
                    call.raw_input = fields.raw_input.or_else(|| call.raw_input.clone());
                }
                SessionUpdate::Plan(plan) => self.plan = plan.entries,
                SessionUpdate::UsageUpdate(usage) => self.usage = Some(usage),
                SessionUpdate::SessionInfoUpdate(info) => {
                    self.title = info.title.value().cloned();
                }
                other => panic!("unexpected update {other:?}"),
            }
        }
    }

    fn chunk(&mut self, kind: &'static str, chunk: ContentChunk) {
        let ContentBlock::Text(text) = chunk.content else {
            panic!("text only");
        };
        let id = chunk
            .message_id
            .expect("every chunk has an id")
            .0
            .to_string();
        let entry = self.texts.entry(id.clone()).or_insert_with(|| {
            self.order.push(id);
            (kind, String::new())
        });
        entry.1.push_str(&text.text);
    }
}

fn shown(updates: Vec<SessionUpdate>) -> Shown {
    let mut shown = Shown::default();
    shown.add(updates);
    shown
}

fn message_text(updates: &[SessionUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::UserMessageChunk(chunk) => {
                match &chunk.content {
                    ContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

// ---- the property: pieces and the whole agree

type Stage = fn(&mut Session);

fn stages() -> Vec<Stage> {
    vec![
        |s| {
            user_turn(s, "fix the\nbug");
        },
        |s| apply_start_assistant_turn(s).unwrap(),
        |s| apply_reasoning_summary(s, None, "think").unwrap(),
        |s| apply_reasoning_summary(s, None, "ing").unwrap(),
        |s| apply_complete_reasoning(s, None, vec!["thinking".into()], vec![], None).unwrap(),
        |s| apply_response_text(s, "Hel").unwrap(),
        |s| apply_response_text(s, "lo wörld").unwrap(),
        |s| {
            tool_call(s, "read", "c1", r#"{"path":"a.rs"}"#);
        },
        |s| {
            let id = last_tool(s);
            run_tool(s, id);
        },
        |s| {
            let id = last_tool(s);
            progress(s, id, "partial");
        },
        |s| {
            let id = last_tool(s);
            settle_tool(s, id, "all of it");
        },
        |s| apply_response_text(s, "Done.").unwrap(),
        |s| todos(s, &["a", "b"]),
        usage,
        |s| todos(s, &[]),
    ]
}

fn last_tool(session: &Session) -> ItemId {
    assistant_items(session)
        .iter()
        .rev()
        .find_map(|item| match &**item {
            Item::Tool(tool) => Some(tool.id()),
            _ => None,
        })
        .unwrap()
}

#[test]
fn piece_by_piece_and_all_at_once_give_the_same_content_and_ids() {
    let mut session = Session::default();
    let mut sent = Sent::new(root());
    let mut pieces = Shown::default();
    for stage in stages() {
        stage(&mut session);
        pieces.add(sent.compare(&session, &none()));
    }

    let whole = shown(Sent::new(root()).compare(&session, &none()));

    assert_eq!(pieces, whole);
    assert_eq!(whole.texts.len(), 4, "user, thought, two replies' ids");
    assert_eq!(whole.title.as_deref(), Some("fix the bug"));
    assert!(whole.plan.is_empty(), "the emptied list clears the plan");
    let ids: Vec<String> = assistant_items(&session)
        .iter()
        .map(|item| match &**item {
            Item::Response(r) => r.id().to_string(),
            Item::Reasoning(r) => r.id().to_string(),
            Item::External(a) => a.id().to_string(),
            Item::Tool(t) => t.id().to_string(),
        })
        .collect();
    let sent_ids: Vec<&String> = whole.order.iter().filter(|id| ids.contains(id)).collect();
    assert_eq!(
        sent_ids,
        ids.iter().collect::<Vec<_>>(),
        "Miso ids, in transcript order"
    );
}

#[test]
fn a_second_compare_sends_nothing() {
    let mut session = Session::default();
    for stage in stages() {
        stage(&mut session);
    }
    let mut sent = Sent::new(root());
    assert!(!sent.compare(&session, &none()).is_empty());

    assert!(sent.compare(&session, &none()).is_empty());
    assert!(sent.compare(&session.clone(), &none()).is_empty());
}

#[test]
fn a_user_turn_mixing_tui_and_editor_items_echoes_only_the_tuis() {
    let mut session = Session::default();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("from the editor"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(id, UserMessage::new("from the TUI"))
    })
    .unwrap();
    let ours = HashSet::from([UserKey { turn: id, index: 0 }]);
    let mut sent = Sent::new(root());

    assert!(
        message_text(&sent.compare(&session, &ours)).is_empty(),
        "a Pending turn can still be restored, so it is held"
    );
    apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    let updates = sent.compare(&session, &none());

    assert_eq!(
        message_text(&updates),
        ["from the TUI"],
        "ours stays decided"
    );
    assert!(sent.compare(&session, &none()).is_empty());
}

#[test]
fn a_primed_record_sends_only_new_content() {
    let mut session = Session::default();
    user_turn(&mut session, "go");
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "half a ").unwrap();
    let tool = tool_call(&mut session, "read", "c1", r#"{"path":"a.rs"}"#);
    run_tool(&mut session, tool);
    let mut sent = Sent::primed(root(), &session);

    settle_tool(&mut session, tool, "contents");
    apply_response_text(&mut session, "reply").unwrap();
    let updates = sent.compare(&session, &none());

    assert_eq!(
        message_text(&updates),
        ["reply"],
        "no history, no user echo"
    );
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update, SessionUpdate::ToolCall(_)))
    );
}

#[test]
fn a_primed_record_still_sends_the_suffix_and_the_update_of_what_was_running() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "half a ").unwrap();
    let tool = tool_call(&mut session, "read", "c1", r#"{"path":"a.rs"}"#);
    run_tool(&mut session, tool);
    let mut sent = Sent::primed(root(), &session);

    apply_response_text(&mut session, "sentence").unwrap();
    settle_tool(&mut session, tool, "contents");
    let updates = sent.compare(&session, &none());

    assert_eq!(message_text(&updates), ["sentence"]);
    assert!(
        updates
            .iter()
            .any(|update| matches!(update, SessionUpdate::ToolCallUpdate(_)))
    );
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update, SessionUpdate::ToolCall(_)))
    );
}

#[test]
fn a_primed_record_still_sends_the_plan_usage_and_title_once() {
    let mut session = Session::default();
    user_turn(&mut session, "plan it");
    todos(&mut session, &["a"]);
    usage(&mut session);
    let mut sent = Sent::primed(root(), &session);

    let first = shown(sent.compare(&session, &none()));

    assert!(!first.plan.is_empty() && first.usage.is_some());
    assert_eq!(first.title.as_deref(), Some("plan it"));
    assert!(first.texts.is_empty() && first.tools.is_empty());
    assert!(sent.compare(&session, &none()).is_empty());
}

#[test]
fn rewritten_text_is_left_alone() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_reasoning_summary(&mut session, None, "abc").unwrap();
    let mut sent = Sent::new(root());
    assert_eq!(shown(sent.compare(&session, &none())).texts.len(), 1);

    apply_complete_reasoning(
        &mut session,
        None,
        vec!["xyz and more".into()],
        vec![],
        None,
    )
    .unwrap();

    assert!(sent.compare(&session, &none()).is_empty());
    assert!(sent.compare(&session, &none()).is_empty());
}

#[test]
fn a_call_is_sent_whole_once_then_only_what_changed() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool = tool_call(&mut session, "shell", "c1", "");
    let mut sent = Sent::new(root());
    let first = sent.compare(&session, &none());
    assert!(matches!(first.as_slice(), [SessionUpdate::ToolCall(_)]));

    run_tool(&mut session, tool);
    let second = sent.compare(&session, &none());

    let [SessionUpdate::ToolCallUpdate(update)] = second.as_slice() else {
        panic!("one update: {second:?}");
    };
    assert!(update.fields.status.is_some());
    assert!(update.fields.kind.is_none() && update.fields.title.is_none());
}

#[test]
fn progress_on_a_turn_that_did_not_change_is_still_sent() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool = tool_call(&mut session, "read", "c1", r#"{"path":"a.rs"}"#);
    run_tool(&mut session, tool);
    let mut sent = Sent::new(root());
    sent.compare(&session, &none());

    progress(&mut session, tool, "so far");
    let updates = sent.compare(&session, &none());

    assert!(matches!(
        updates.as_slice(),
        [SessionUpdate::ToolCallUpdate(_)]
    ));
    assert!(sent.compare(&session, &none()).is_empty());
}

#[test]
fn an_emptied_todo_list_clears_the_plan_only_if_one_was_sent() {
    let mut session = Session::default();
    todos(&mut session, &["a"]);
    todos(&mut session, &[]);
    assert!(Sent::new(root()).compare(&session, &none()).is_empty());

    todos(&mut session, &["a"]);
    let mut sent = Sent::new(root());
    assert_eq!(shown(sent.compare(&session, &none())).plan.len(), 1);
    todos(&mut session, &[]);
    let cleared = sent.compare(&session, &none());
    assert!(matches!(cleared.as_slice(), [SessionUpdate::Plan(plan)] if plan.entries.is_empty()));
}

#[test]
fn a_removed_turn_comes_back_without_a_repeat_and_later_items_are_not_lost() {
    let mut session = Session::default();
    user_turn(&mut session, "one");
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "answer").unwrap();
    let mut sent = Sent::new(root());
    sent.compare(&session, &none());
    let removed = session.turns_mut_for_test().remove(1);

    let later = user_turn(&mut session, "later");
    let updates = sent.compare(&session, &none());
    assert_eq!(message_text(&updates), ["later"]);

    session.turns_mut_for_test().push(removed);
    assert!(
        sent.compare(&session, &none()).is_empty(),
        "same ids, nothing repeated"
    );
    assert!(later != TurnId::nil());
}

#[test]
fn items_come_out_in_transcript_order() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_reasoning_summary(&mut session, None, "a").unwrap();
    apply_complete_reasoning(&mut session, None, vec!["a".into()], vec![], None).unwrap();
    apply_response_text(&mut session, "b").unwrap();
    tool_call(&mut session, "read", "c1", "");
    apply_reasoning_summary(&mut session, Some("p2".into()), "c").unwrap();

    let updates = Sent::new(root()).compare(&session, &none());

    let kinds: Vec<&str> = updates
        .iter()
        .map(|update| match update {
            SessionUpdate::AgentThoughtChunk(_) => "thought",
            SessionUpdate::AgentMessageChunk(_) => "message",
            SessionUpdate::ToolCall(_) => "tool",
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(kinds, ["thought", "message", "tool", "thought"]);
}

#[test]
fn the_title_is_one_line_and_sent_once() {
    let mut session = Session::default();
    user_turn(&mut session, "  fix\n\nthe   bug ");
    let mut sent = Sent::new(root());

    assert_eq!(
        shown(sent.compare(&session, &none())).title.as_deref(),
        Some("fix the bug")
    );
    apply_start_assistant_turn(&mut session).unwrap();
    assert!(shown(sent.compare(&session, &none())).title.is_none());
}

#[test]
fn a_clean_context_build_is_titled_by_its_plan_and_echoes_its_text() {
    let message = miso_core::types::UserMessage {
        plan: Some(miso_core::types::ApprovedPlan {
            path: "/plans/draft.md".into(),
            markdown: "# Cache the listing".into(),
            note: None,
        }),
        ..miso_core::types::UserMessage::new("Implement the approved plan at /plans/draft.md.")
    };
    let mut session = Session::default();
    let turn =
        miso_core::types::apply_decider(&mut session, |s| s.create_pending_user_turn(message))
            .unwrap();
    miso_core::types::apply_decider(&mut session, |s| s.mark_user_turn_ready(turn)).unwrap();
    miso_core::types::apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    miso_core::types::apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&[turn]))
        .unwrap();

    let first = shown(Sent::new(root()).compare(&session, &none()));

    assert_eq!(first.title.as_deref(), Some("Cache the listing"));
    assert!(
        first
            .texts
            .values()
            .any(|(_, text)| text.contains("Implement the approved plan")),
        "{:?}",
        first.texts
    );
}

#[test]
fn a_live_error_is_not_content() {
    let session = Session::default().apply_live(&miso_core::types::LiveChange::Error(Some(
        AgentError::Other("boom".into()),
    )));
    assert!(Sent::new(root()).compare(&session, &none()).is_empty());
}
