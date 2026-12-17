use super::*;
use crate::agent::mcp_permissions::{McpRule, McpRules, ServerName};
use crate::agent::protocol::Decision;
use crate::agent::shell_permissions::McpVerdict;
use crate::agent::types::event::Rejection;
use crate::tool::{ApprovalSubject, McpApproval};

// --- MCP calls: the verdict, "always allow" and the rules shared with Subagents ---------------

fn server(name: &str) -> ServerName {
    name.to_owned().try_into().unwrap()
}

fn mcp_rules(texts: &[&str]) -> McpRules {
    McpRules::lenient(texts.iter().map(|text| (*text).to_owned()).collect())
}

fn permissions_with(
    config: McpRules,
) -> (
    ShellPermissions,
    crate::agent::shell_permissions::SessionRuleWriter,
) {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    (permissions.with_config_mcp(config), writer)
}

fn verdict(permissions: &ShellPermissions, server_name: &str, tool: &str) -> McpVerdict {
    permissions.evaluate_mcp(&server(server_name), tool)
}

fn stored_mcp_rules(session: &Session) -> Vec<String> {
    session
        .mcp_rules()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// A stand-in for the MCP tool: it asks the verdict the real one will, gates on it and records
/// what ran. `command` is the call's identity in the Session, as with `GatedTool`.
struct FakeMcpTool {
    definition: ToolDefinition,
    permissions: ShellPermissions,
    server: ServerName,
    tool: String,
    executed: Arc<Mutex<Vec<String>>>,
}

impl FakeMcpTool {
    /// The model sees `name`; the server knows the tool as `tool`.
    fn new(
        permissions: &ShellPermissions,
        name: &str,
        server_name: &str,
        tool: &str,
    ) -> (Arc<Self>, Arc<Mutex<Vec<String>>>) {
        let executed = Arc::new(Mutex::new(Vec::new()));
        let fake = Arc::new(Self {
            definition: ToolDefinition {
                name: name.into(),
                description: "test".into(),
                parameters: serde_json::json!({"type": "object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            permissions: permissions.clone(),
            server: server(server_name),
            tool: tool.into(),
            executed: Arc::clone(&executed),
        });
        (fake, executed)
    }
}

#[async_trait::async_trait]
impl Tool for FakeMcpTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let command = arguments["command"].as_str().unwrap_or_default().to_owned();
        let approval = (self.permissions.evaluate_mcp(&self.server, &self.tool)
            == McpVerdict::Prompt)
            .then(|| ApprovalRequest {
                title: "Call MCP tool".into(),
                details: serde_json::json!({"command": command}),
                subject: ApprovalSubject::Mcp(Box::new(McpApproval {
                    server: self.server.clone(),
                    tool: self.tool.clone(),
                    arguments: arguments.clone(),
                })),
            });
        context
            .permission(GateRequest {
                approval,
                ..GateRequest::new(arguments)
            })
            .await?;
        self.executed.lock().unwrap().push(command);
        Ok("ran".into())
    }
}

/// Whether the call whose `command` argument is `command` has left the approval wait approved.
fn call_status(session: &Session, command: &str) -> Option<ToolItemStatus> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .find_map(|item| match &**item {
            crate::agent::types::Item::Tool(tool)
                if tool
                    .canonical_arguments()
                    .is_some_and(|args| args["command"] == command) =>
            {
                Some(tool.status())
            }
            _ => None,
        })
}

async fn until_ran(executed: &Arc<Mutex<Vec<String>>>, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while executed.lock().unwrap().len() < count {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the calls start");
}

#[test]
fn no_rule_prompts_and_a_config_rule_a_session_rule_a_wildcard_and_yolo_mode_permit() {
    let (permissions, writer) = permissions_with(mcp_rules(&["docs/search"]));
    assert_eq!(
        verdict(&permissions, "github", "get_issue"),
        McpVerdict::Prompt
    );
    // A Config rule names one tool of one server.
    assert_eq!(
        verdict(&permissions, "docs", "search"),
        McpVerdict::Permitted
    );
    assert_eq!(verdict(&permissions, "docs", "fetch"), McpVerdict::Prompt);

    let mut session = Session::default();
    crate::agent::types::apply_decider(&mut session, |s| {
        s.add_mcp_rules(&[McpRule::try_from("github/get_issue".to_owned()).unwrap()])
    })
    .unwrap();
    writer.sync(&session);
    assert_eq!(
        verdict(&permissions, "github", "get_issue"),
        McpVerdict::Permitted
    );
    assert_eq!(
        verdict(&permissions, "github", "get_pr"),
        McpVerdict::Prompt
    );

    crate::agent::types::apply_decider(&mut session, |s| {
        s.add_mcp_rules(&[McpRule::try_from("github/*".to_owned()).unwrap()])
    })
    .unwrap();
    writer.sync(&session);
    assert_eq!(
        verdict(&permissions, "github", "get_pr"),
        McpVerdict::Permitted
    );
    assert_eq!(verdict(&permissions, "other", "get_pr"), McpVerdict::Prompt);

    crate::agent::types::apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
    writer.sync(&session);
    assert_eq!(
        verdict(&permissions, "other", "anything"),
        McpVerdict::Permitted
    );
}

#[test]
fn an_invalid_config_rule_is_skipped_and_the_rest_still_apply() {
    let (permissions, _writer) =
        permissions_with(mcp_rules(&["nonsense", "a__b/x", "docs/search"]));
    assert_eq!(
        verdict(&permissions, "docs", "search"),
        McpVerdict::Permitted
    );
    assert_eq!(verdict(&permissions, "docs", "fetch"), McpVerdict::Prompt);
}

/// A root loop whose model has called the tools `calls` (`(tool name, command)`) and finished,
/// so every call waits for the user. The tools are `docs/search`, `docs/fetch` and `docs/*`
/// (a tool the server names `*`).
async fn root_with_waiting_mcp_calls(
    calls: &[(&str, &str)],
) -> (LoopHarness, ShellPermissions, Arc<Mutex<Vec<String>>>) {
    root_with_waiting_mcp_calls_under(McpRules::default(), calls).await
}

/// `root_with_waiting_mcp_calls` with `config` as the Config MCP Rules.
async fn root_with_waiting_mcp_calls_under(
    config: McpRules,
    calls: &[(&str, &str)],
) -> (LoopHarness, ShellPermissions, Arc<Mutex<Vec<String>>>) {
    let (permissions, writer) = permissions_with(config);
    let (search, ran) = FakeMcpTool::new(&permissions, "mcp__docs__search", "docs", "search");
    let (fetch, _) = FakeMcpTool::new(&permissions, "mcp__docs__fetch", "docs", "fetch");
    let (star, _) = FakeMcpTool::new(&permissions, "mcp__docs__star", "docs", "*");
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![search as Arc<dyn Tool>, fetch, star],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = streams.recv().await.expect("root stream");
    call_events(&stream, calls);
    done(&stream);
    harness
        .session_until(|event| offered(event).is_some_and(|waiting| waiting.len() == calls.len()))
        .await;
    (harness, permissions, ran)
}

#[tokio::test]
async fn always_allow_releases_waiting_calls_to_the_same_tool_and_not_another_tool() {
    let (mut harness, permissions, ran) = root_with_waiting_mcp_calls(&[
        ("mcp__docs__search", "first"),
        ("mcp__docs__search", "second"),
        ("mcp__docs__fetch", "third"),
    ])
    .await;
    let first = offered(&harness.session()).unwrap()[0].tool_item_id;

    let reply = harness.request(Action::ToolApproval {
        tool_item_id: first,
        decision: Decision::Remember { note: None },
    });
    let event = harness
        .session_until(|event| {
            decisions(event).is_some_and(|calls| calls[1].1 == ApprovalDecision::Approved)
        })
        .await;

    assert_eq!(rejection_of(reply).await, None);
    assert_eq!(
        decisions(&event).unwrap(),
        [
            ("first".to_owned(), ApprovalDecision::Approved),
            ("second".to_owned(), ApprovalDecision::Approved),
            ("third".to_owned(), ApprovalDecision::Awaiting),
        ]
    );
    // Exactly the tool the user saw, on the root, and nothing for the shell.
    assert_eq!(stored_mcp_rules(&event), ["docs/search"]);
    assert!(event.shell_rules().is_empty());
    assert_eq!(verdict(&permissions, "docs", "fetch"), McpVerdict::Prompt);
    until_ran(&ran, 2).await;
    assert_eq!(
        stored_mcp_rules(&harness.record(harness.id).await),
        ["docs/search"]
    );

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn always_allow_on_a_tool_named_star_stores_nothing_and_the_call_keeps_waiting() {
    let (mut harness, permissions, _ran) =
        root_with_waiting_mcp_calls(&[("mcp__docs__star", "starred")]).await;
    let waiting = offered(&harness.session()).unwrap()[0].tool_item_id;

    let reply = harness.request(Action::ToolApproval {
        tool_item_id: waiting,
        decision: Decision::Remember { note: None },
    });

    assert_eq!(rejection_of(reply).await, Some(Rejection::RulesRefused));
    assert!(harness.session().mcp_rules().is_empty());
    // No wildcard was stored, so no other tool of the server is allowed.
    assert_eq!(verdict(&permissions, "docs", "search"), McpVerdict::Prompt);
    assert_eq!(
        call_status(&harness.session(), "starred"),
        Some(ToolItemStatus::AwaitingApproval)
    );

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

/// A child provider whose single response is one call to `docs/search`.
struct McpCallProvider;

impl Provider for McpCallProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "child-item".into(),
                call_id: "child-call".into(),
                name: "mcp__docs__search".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "child-item".into(),
                arguments: serde_json::json!({"command": "child call"}).to_string(),
            },
            ProviderEvent::Done {
                stop_reason: crate::provider::types::StopReason::EndTurn,
            },
        ]))
    }
}

#[tokio::test]
async fn a_rule_remembered_by_a_subagent_is_stored_on_the_root_and_read_by_its_siblings() {
    let (permissions, writer) = permissions_with(McpRules::default());
    let (search, _ran) = FakeMcpTool::new(&permissions, "mcp__docs__search", "docs", "search");
    let mut harness = LoopHarness::root_with_rules(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(McpCallProvider),
        vec![search.clone() as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("delegate").into(),
    });
    let child = harness.child_started(1).await;
    let waiting = harness
        .child_until(child, |c| !c.awaiting_approvals().is_empty())
        .await;
    let item = waiting.awaiting_approvals().first().unwrap().id();

    let reply = harness.request_to(
        child,
        Action::ToolApproval {
            tool_item_id: item,
            decision: Decision::Remember { note: None },
        },
    );
    harness
        .session_until(|session| session.mcp_rules().iter().count() == 1)
        .await;
    harness
        .child_until(child, |c| child_settled_call(c, item))
        .await;

    assert_eq!(rejection_of(reply).await, None);
    assert!(harness.session().live().error().is_none());
    assert_eq!(
        stored_mcp_rules(&harness.record(harness.id).await),
        ["docs/search"]
    );
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(child_record.mcp_rules().is_empty());

    // A sibling reads the root's rule through the same handle: its call needs no approval.
    let (sibling_provider, mut sibling_streams) = inert();
    let mut sibling = LoopHarness::child_with_rules(
        "inspect",
        sibling_provider,
        vec![search as Arc<dyn Tool>],
        ToolLimits::default(),
        permissions.clone(),
    );
    let stream = sibling_streams.recv().await.expect("sibling stream");
    call_events(&stream, &[("mcp__docs__search", "sibling call")]);
    done(&stream);
    let mut prompted = false;
    sibling
        .session_until(|event| {
            prompted |= offered(event).is_some();
            call_status(event, "sibling call") == Some(ToolItemStatus::Completed)
        })
        .await;
    assert!(!prompted, "a call covered by a root rule must not ask");

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_config_rule_reaches_a_subagent_and_only_covers_what_it_names() {
    let (permissions, _writer) = permissions_with(mcp_rules(&["docs/search"]));
    let (search, ran) = FakeMcpTool::new(&permissions, "mcp__docs__search", "docs", "search");
    let (fetch, _) = FakeMcpTool::new(&permissions, "mcp__docs__fetch", "docs", "fetch");
    let (provider, mut streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        vec![search as Arc<dyn Tool>, fetch],
        ToolLimits::default(),
        permissions,
    );
    let stream = streams.recv().await.expect("child stream");
    call_events(
        &stream,
        &[
            ("mcp__docs__search", "allowed"),
            ("mcp__docs__fetch", "asked"),
        ],
    );
    done(&stream);

    let event = child
        .session_until(|event| {
            call_status(event, "allowed") == Some(ToolItemStatus::Completed)
                && offered(event).is_some()
        })
        .await;
    assert_eq!(*ran.lock().unwrap(), ["allowed"]);
    assert_eq!(
        offered(&event).unwrap()[0].request.details["command"],
        "asked"
    );
}

fn mcp_rule(text: &str) -> McpRule {
    McpRule::try_from(text.to_owned()).unwrap()
}

/// The id of the waiting call whose `command` argument is `command`.
fn waiting_call(session: &Session, command: &str) -> uuid::Uuid {
    offered(session)
        .unwrap()
        .iter()
        .find(|call| call.request.details["command"] == command)
        .unwrap_or_else(|| panic!("no call {command} waits"))
        .tool_item_id
}

#[tokio::test]
async fn removing_a_session_mcp_rule_removes_only_that_rule_and_leaves_a_waiting_call_waiting() {
    let (mut harness, permissions, _ran) = root_with_waiting_mcp_calls(&[
        ("mcp__docs__search", "first"),
        ("mcp__docs__fetch", "second"),
        ("mcp__docs__star", "third"),
    ])
    .await;
    let first = waiting_call(&harness.session(), "first");
    harness.send(Action::ToolApproval {
        tool_item_id: first,
        decision: Decision::Remember { note: None },
    });
    let event = harness
        .session_until(|session| {
            session.mcp_rules().iter().count() == 1
                && offered(session).is_some_and(|w| w.len() == 2)
        })
        .await;
    let second = waiting_call(&event, "second");
    harness.send(Action::ToolApproval {
        tool_item_id: second,
        decision: Decision::Remember { note: None },
    });
    harness
        .session_until(|session| session.mcp_rules().iter().count() == 2)
        .await;
    assert_eq!(
        verdict(&permissions, "docs", "search"),
        McpVerdict::Permitted
    );
    assert_eq!(
        verdict(&permissions, "docs", "fetch"),
        McpVerdict::Permitted
    );

    let reply = harness.request(Action::RemoveSessionMcpRule(mcp_rule("docs/search")));
    let event = harness
        .session_until(|session| session.mcp_rules().iter().count() == 1)
        .await;

    assert_eq!(rejection_of(reply).await, None);
    assert_eq!(stored_mcp_rules(&event), ["docs/fetch"]);
    // The next call to the removed tool prompts; the other rule still permits its tool.
    assert_eq!(verdict(&permissions, "docs", "search"), McpVerdict::Prompt);
    assert_eq!(
        verdict(&permissions, "docs", "fetch"),
        McpVerdict::Permitted
    );
    // The call that was already waiting is unaffected.
    assert_eq!(
        call_status(&event, "third"),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert_eq!(
        stored_mcp_rules(&harness.record(harness.id).await),
        ["docs/fetch"]
    );

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_config_mcp_rule_cannot_be_removed_and_a_missing_rule_changes_nothing() {
    let (mut harness, permissions, _ran) = root_with_waiting_mcp_calls_under(
        mcp_rules(&["docs/search"]),
        &[("mcp__docs__fetch", "waiting")],
    )
    .await;
    let waiting = waiting_call(&harness.session(), "waiting");
    harness.send(Action::ToolApproval {
        tool_item_id: waiting,
        decision: Decision::Remember { note: None },
    });
    harness
        .session_until(|session| session.mcp_rules().iter().count() == 1)
        .await;

    // `docs/search` is a Config rule: the Session holds no such rule, so nothing is removed.
    let reply = harness.request(Action::RemoveSessionMcpRule(mcp_rule("docs/search")));
    assert_eq!(rejection_of(reply).await, None);
    assert_eq!(
        verdict(&permissions, "docs", "search"),
        McpVerdict::Permitted
    );
    assert_eq!(stored_mcp_rules(&harness.session()), ["docs/fetch"]);
    assert!(harness.session().live().error().is_none());

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}
