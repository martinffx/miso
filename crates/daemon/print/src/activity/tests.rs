use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use miso_client::{ChildSnapshot, ListedSubagent, Replicas, Snapshot};
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::tool::{ApprovalRequest, ApprovalSubject, ToolError, ToolOutput, ToolResult};
use miso_core::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item,
    ResponseItem, Session, ToolItem, ToolItemStatus, Turn, TurnStatus,
};
use serde_json::{Value, json};

use super::{Printed, activity};

fn text(text: &str) -> Item {
    Item::Response(ResponseItem::for_test(text))
}

fn call(name: &str, arguments: Value, status: ToolItemStatus) -> Item {
    let approval = ApprovalRequest {
        subject: ApprovalSubject::Other,
        title: "approve".into(),
        details: json!({}),
    };
    let input = arguments.to_string();
    let result = match status {
        ToolItemStatus::AwaitingApproval => {
            return Item::Tool(ToolItem::fixture_gated(
                name, input, status, arguments, approval,
            ));
        }
        ToolItemStatus::Running => None,
        ToolItemStatus::Completed => Some(Ok(ToolOutput::from("output".to_string()))),
        ToolItemStatus::Denied => Some(Err(ToolError::denied("denied by user"))),
        other => panic!("no fixture for {other:?}"),
    }
    .map(|execution| ToolResult::from_execution(execution, true));
    Item::Tool(ToolItem::fixture(name, input, status, result).with_gate(arguments, approval))
}

fn shell(command: &str, status: ToolItemStatus) -> Item {
    call("shell", json!({ "command": command }), status)
}

fn turn(items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now(),
        items,
    ))
}

fn root(turns: Vec<Turn>) -> Session {
    Session::with_turns_for_test(turns)
}

fn child_of(root: &Session, turns: Vec<Turn>) -> Session {
    let assignment = DelegatedAssignment {
        provenance: AssignmentProvenance::DelegatingAssistant,
        text: "look".into(),
    };
    let delegation = DelegationMetadata::new(
        root.id(),
        "call".into(),
        "explore".into(),
        None,
        assignment,
        "look".into(),
    );
    Session::delegated_from(Session::with_turns_for_test(turns), delegation)
}

fn replicas(root: &Session, children: &[&Session]) -> Replicas {
    let (snapshot, loaded) = snapshot(root, children);
    let mut replicas = Replicas::new(snapshot);
    for child in loaded {
        replicas.load(child);
    }
    replicas
}

/// An attach Snapshot of `root` and the Subagent Sessions it lists.
fn snapshot(root: &Session, children: &[&Session]) -> (Snapshot, Vec<ChildSnapshot>) {
    let listed = children
        .iter()
        .map(|child| ListedSubagent::of(child).expect("a Subagent"))
        .collect();
    let loaded = children
        .iter()
        .map(|child| ChildSnapshot {
            session_id: child.id(),
            seq: 1,
            session: (*child).clone(),
            live: Vec::new(),
            provider_pause: None,
            context_breakdown: None,
        })
        .collect();
    let snapshot = Snapshot {
        seq: 1,
        session: root.clone(),
        live: Vec::new(),
        context_breakdown: None,
        subagents: listed,
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    };
    (snapshot, loaded)
}

/// A wait that ends `seconds` from now, or ended that long ago.
fn pause(reason: PauseReason, seconds: i64) -> Option<ProviderPause> {
    let retry_at = Utc::now() + TimeDelta::seconds(seconds);
    Some(ProviderPause { reason, retry_at })
}

/// The root and one Subagent, each waiting as given.
fn waiting(
    root: &Session,
    child: &Session,
    root_pause: Option<ProviderPause>,
    child_pause: Option<ProviderPause>,
) -> Replicas {
    let (mut snapshot, mut loaded) = snapshot(root, &[child]);
    snapshot.provider_pause = root_pause;
    loaded[0].provider_pause = child_pause;
    let mut replicas = Replicas::new(snapshot);
    for child in loaded {
        replicas.load(child);
    }
    replicas
}

/// The lines without their countdown, which reads the real clock.
fn reasons(lines: Vec<String>) -> Vec<String> {
    let reason = |line: String| match line.split_once(" · retrying in ") {
        Some((reason, _)) => reason.to_string(),
        None => line,
    };
    lines.into_iter().map(reason).collect()
}

/// For a prompt sent to an empty Session.
fn nothing_printed() -> Printed {
    Printed::before_prompt(&replicas(&Session::new(), &[]))
}

fn lines(items: Vec<Item>) -> Vec<String> {
    activity(
        &replicas(&root(vec![turn(items)]), &[]),
        &mut nothing_printed(),
    )
}

/// `session` with the call at `index` of its only turn moved on to the state of `item`.
fn moved_on(session: &Session, index: usize, item: Item) -> Session {
    let mut session = session.clone();
    {
        let mut turns = session.turns_mut_for_test();
        let items = turns[0].as_assistant_mut().unwrap().items_mut_for_test();
        let (Item::Tool(old), Item::Tool(mut new)) = (&*items[index], item) else {
            panic!("both items are calls");
        };
        new.id = old.id;
        items[index] = Arc::new(Item::Tool(new));
    }
    session
}

#[test]
fn each_call_and_each_denial_is_printed_once() {
    let waiting = root(vec![turn(vec![
        shell("cargo test", ToolItemStatus::Running),
        shell("git push", ToolItemStatus::AwaitingApproval),
    ])]);
    let mut printed = nothing_printed();
    let mut next = |session: &Session| activity(&replicas(session, &[]), &mut printed);
    assert_eq!(next(&waiting), ["> shell(cargo test)"]);
    assert!(next(&waiting).is_empty());

    let settled = moved_on(&waiting, 0, shell("cargo test", ToolItemStatus::Completed));
    let settled = moved_on(&settled, 1, shell("git push", ToolItemStatus::Denied));
    assert_eq!(next(&settled), ["denied: shell(git push)"]);
    assert!(next(&settled).is_empty());
}

#[test]
fn text_is_printed_only_once_a_later_call_shows_it_is_not_the_answer() {
    let done = || shell("ls", ToolItemStatus::Completed);
    assert_eq!(
        lines(vec![
            text("looking"),
            done(),
            text("still"),
            done(),
            text("3.14")
        ]),
        ["looking", "> shell(ls)", "still", "> shell(ls)"]
    );
    assert!(lines(vec![text("3.14")]).is_empty());
    let waiting = shell("ls", ToolItemStatus::AwaitingApproval);
    assert!(lines(vec![text("looking"), waiting]).is_empty());
}

#[test]
fn text_that_ended_a_turn_is_printed_once_a_later_turn_makes_a_call() {
    let first = turn(vec![text("waiting for the Subagent")]);
    let second = turn(vec![shell("ls", ToolItemStatus::Running), text("3.14")]);
    let mut printed = nothing_printed();
    let mut next = |turns| activity(&replicas(&root(turns), &[]), &mut printed);
    assert!(next(vec![first.clone()]).is_empty());
    assert_eq!(
        next(vec![first, second]),
        ["waiting for the Subagent", "> shell(ls)"]
    );
}

#[test]
fn turns_from_before_this_prompt_are_never_printed() {
    let old = turn(vec![
        text("old text"),
        shell("old", ToolItemStatus::Completed),
        text("old answer"),
    ]);
    let before = root(vec![old.clone()]);
    let child = child_of(&before, vec![old.clone()]);
    let mut printed = Printed::before_prompt(&replicas(&before, &[&child]));
    let new = turn(vec![shell("new", ToolItemStatus::Completed)]);
    let after = root(vec![old, new]);
    assert_eq!(
        activity(&replicas(&after, &[&child]), &mut printed),
        ["> shell(new)"]
    );
}

#[test]
fn a_subagent_joined_after_the_prompt_prints_only_what_it_did_since() {
    let root = root(Vec::new());
    let old = Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now() - TimeDelta::hours(1),
        vec![shell("old", ToolItemStatus::Completed)],
    ));
    let mut child = child_of(&root, vec![old]);
    let (at_prompt, _) = snapshot(&root, &[&child]);
    let mut printed = Printed::before_prompt(&Replicas::new(at_prompt));

    let new = turn(vec![shell("new", ToolItemStatus::Completed)]);
    child.turns_mut_for_test().push(new);

    assert_eq!(
        activity(&replicas(&root, &[&child]), &mut printed),
        ["> shell(new)"]
    );
}

#[test]
fn subagents_calls_are_included() {
    let root = root(vec![turn(vec![call(
        "subagent",
        json!({ "task": "look" }),
        ToolItemStatus::Running,
    )])]);
    let child = child_of(
        &root,
        vec![turn(vec![
            text("reading"),
            shell("ls", ToolItemStatus::Completed),
            shell("git push", ToolItemStatus::Denied),
            text("its result"),
        ])],
    );
    let mut printed = nothing_printed();
    let mut next = || activity(&replicas(&root, &[&child]), &mut printed);
    assert_eq!(
        next(),
        [
            "> subagent",
            "reading",
            "> shell(ls)",
            "denied: shell(git push)"
        ]
    );
    assert!(next().is_empty());
}

#[test]
fn a_line_names_the_command_or_the_file_and_is_one_safe_line() {
    let done = ToolItemStatus::Completed;
    assert_eq!(
        lines(vec![
            text("one\n\u{1b}[31mtwo\u{7}"),
            text(" \n"),
            shell("echo a\n\u{1b}[2Jecho b\r", done),
            call("edit", json!({ "path": "src/a.rs" }), done),
            call("mcp__x\u{1b}[2J", json!({ "path": "p" }), done),
        ]),
        [
            "one two",
            "> shell(echo a echo b)",
            "> edit(src/a.rs)",
            "> mcp__x"
        ]
    );
}

#[test]
fn each_wait_is_printed_once_and_a_later_one_again() {
    let root = root(Vec::new());
    let child = child_of(&root, Vec::new());
    let mut printed = nothing_printed();
    let mut next = |pause| {
        let replicas = waiting(&root, &child, pause, None);
        reasons(activity(&replicas, &mut printed))
    };
    let first = pause(PauseReason::RateLimited, 3_600);
    assert_eq!(next(first), ["rate limited"]);
    assert!(next(first).is_empty());
    // A longer pause is a new wait.
    assert_eq!(
        next(pause(PauseReason::RateLimited, 7_200)),
        ["rate limited"]
    );
    assert!(next(None).is_empty());
    assert_eq!(
        next(pause(PauseReason::Overloaded, 3_600)),
        ["provider overloaded"]
    );
}

#[test]
fn a_wait_that_has_passed_prints_nothing() {
    let root = root(Vec::new());
    let child = child_of(&root, Vec::new());
    let past = pause(PauseReason::RateLimited, -1);
    let replicas = waiting(&root, &child, past, past);
    assert!(activity(&replicas, &mut nothing_printed()).is_empty());
}

#[test]
fn each_session_has_its_own_wait() {
    let root = root(Vec::new());
    let child = child_of(&root, Vec::new());
    let shared = pause(PauseReason::RateLimited, 3_600);
    let mut printed = nothing_printed();
    let mut next = |root_pause, child_pause| {
        let replicas = waiting(&root, &child, root_pause, child_pause);
        reasons(activity(&replicas, &mut printed))
    };
    assert_eq!(next(None, shared), ["rate limited"]);
    assert_eq!(next(shared, shared), ["rate limited"]);
    assert!(next(shared, shared).is_empty());
}
