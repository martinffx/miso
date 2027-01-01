//! Shell approvals at the editor: asked once a call waits on the user, answered into a decision,
//! withdrawn when another Client settles the call. Every answer that is not one of the options
//! offered decides nothing.

use agent_client_protocol::v1::schema::{
    ContentBlock, PermissionOptionKind, RequestPermissionOutcome, SessionUpdate, ToolCallContent,
};
use serde_json::json;

use super::harness::{Asked, Daemon, Editor, Stored, eventually, submitted};
use super::open::{Open, start_reply};
use super::reopen::back;
use crate::threads::Threads;
use miso_core::protocol::{Action, Decision, Reply};
use miso_core::shell::Justification;
use miso_core::shell_permissions::PermissionRule;
use miso_core::tool::{ApprovalRequest, GateRequest, ShellApproval};
use miso_core::types::event::Rejection;
use miso_core::types::event::SessionDraft;
use miso_core::types::{Approver, ItemId, ReviewReason, Session};

/// What the shell tool asks for `command`: rules offered for "Always allow", and the Justification
/// of an Unsandboxed Request.
pub(super) fn shell_approval(
    command: &str,
    offer: &[&str],
    justification: Option<&str>,
) -> ApprovalRequest {
    ApprovalRequest {
        title: "Run shell command".into(),
        details: json!({
            "command": command,
            "timeout_ms": 120000,
            "workspace_root": "/work/space",
            "shell": "/bin/zsh",
        }),
        subject: miso_core::tool::ApprovalSubject::Shell(ShellApproval {
            command: command.into(),
            offer: offer
                .iter()
                .map(|rule| PermissionRule::try_from((*rule).to_owned()).unwrap())
                .collect(),
            justification: justification
                .map(|reason| Box::new(Justification::try_from(reason.to_owned()).unwrap())),
        }),
    }
}

/// A call of the streaming turn that waits on the user, and its id.
pub(super) fn gate(draft: &mut SessionDraft, name: &str, approval: ApprovalRequest) -> ItemId {
    // The call's own arguments carry the command, as the card shows it.
    let arguments =
        json!({"command": approval.subject.shell().map_or("x", |s| s.command.as_str())});
    let call = draft
        .apply_decider(|s| {
            s.append_provider_tool_call(
                format!("fc_{name}"),
                format!("call_{name}"),
                "shell",
                arguments.to_string(),
            )
        })
        .unwrap();
    let request = GateRequest {
        arguments,
        approval: Some(approval),
        exclusive_resource: None,
    };
    draft
        .apply_decider(|s| s.prepare_provider_tool(call, request))
        .unwrap();
    call
}

pub(super) fn await_response(draft: &mut SessionDraft) {
    draft.apply_certain_decider(Session::await_tool_response);
}

impl Open {
    /// An assistant turn is streaming.
    pub(super) fn working(&mut self) {
        self.type_in(None, "go");
        self.take_up();
    }

    /// The calls `approvals` wait on the user, in one commit.
    pub(super) fn wait(&mut self, approvals: Vec<(&str, ApprovalRequest)>) -> Vec<ItemId> {
        let mut ids = Vec::new();
        let updates = self.script.commit(None, |draft| {
            for (name, approval) in approvals {
                ids.push(gate(draft, name, approval));
            }
            await_response(draft);
        });
        self.conn.feed(updates);
        ids
    }

    /// The Daemon commits `steps` on the root.
    pub(super) fn commit(&mut self, steps: impl FnOnce(&mut SessionDraft)) {
        let updates = self.script.commit(None, steps);
        self.conn.feed(updates);
    }

    /// Checks that nothing was decided so far: the next call the Daemon gets is a prompt sent now.
    pub(super) async fn nothing_decided(&mut self) {
        let (_prompted, _request) = self.prompt("after");
    }
}

/// The text blocks of the request, in order.
fn blocks_of(asked: &Asked) -> Vec<String> {
    asked
        .request
        .tool_call
        .fields
        .content
        .iter()
        .flatten()
        .filter_map(|content| match content {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn approve(item: ItemId, decision: Decision) -> Action {
    Action::ToolApproval {
        tool_item_id: item,
        decision,
    }
}

/// The editor is asked about the call that waits, with the updates that came before.
async fn asked_about_one(open: &mut Open) -> Asked {
    let (_, asked) = open.editor.asked().await;
    asked
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_permissions_keep_their_opaque_choices_and_policy_owner() {
    use miso_core::types::{ExternalChoice, ExternalOption, ExternalPermission, LiveChange};
    let mut open = Open::new().await;
    open.working();
    let request_id = ItemId::new_v4();
    open.commit(|draft| {
        let delta = draft
            .session()
            .external_activity_delta(miso_core::types::ActivityUpdate {
                call_id: "same".into(),
                title: Some("Attempt".into()),
                status: None,
                output: None,
            })
            .unwrap();
        draft.stream(&delta).unwrap();
        draft.emit(LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
            ExternalPermission {
                call_id: "same".into(),
                id: request_id,
                title: "Run tests".into(),
                options: vec![
                    ExternalOption {
                        id: "cli-ok".into(),
                        name: "Permit just now".into(),
                        kind: ExternalChoice::AllowOnce,
                    },
                    ExternalOption {
                        id: "cli-no".into(),
                        name: "Never permit".into(),
                        kind: ExternalChoice::RejectAlways,
                    },
                ],
            },
        ])))
    });
    let asked = asked_about_one(&mut open).await;
    let activity = open
        .script
        .session()
        .turns()
        .back()
        .unwrap()
        .as_assistant()
        .unwrap()
        .items()
        .back()
        .unwrap();
    let miso_core::types::Item::External(activity) = &**activity else {
        panic!("no activity")
    };
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        activity.id().to_string()
    );
    let options = &asked.request.options;
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].name, "Permit just now");
    assert_eq!(options[1].kind, PermissionOptionKind::RejectAlways);
    let title = asked.request.tool_call.fields.title.as_deref().unwrap();
    assert!(title.ends_with("Run tests"));
    assert!(
        title.starts_with(
            &open
                .script
                .session()
                .settings()
                .model
                .provider()
                .to_string()
        )
    );
    asked.answer(RequestPermissionOutcome::Cancelled);
    open.nothing_decided().await;
    // A second permission from the same CLI can still be decided.
    let previous = open.script.session().live().external_permissions()[0].clone();
    let request_id = ItemId::new_v4();
    open.commit(|draft| {
        draft.emit(LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
            ExternalPermission {
                id: request_id,
                ..previous
            },
        ])))
    });
    let asked = asked_about_one(&mut open).await;
    asked.select("cli-ok");
    let (_, action) = open.conn.next_request();
    assert_eq!(
        action,
        Action::ExternalPermission {
            request_id,
            option_id: Some("cli-ok".into())
        }
    );
}

// ---- Answers

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_once_approves() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![(
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    )]);
    let asked = asked_about_one(&mut open).await;
    asked.select("allow_once");
    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Approve { note: None }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_allow_remembers() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![(
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    )]);
    let asked = asked_about_one(&mut open).await;
    asked.select("allow_always");
    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Remember { note: None }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reject_denies() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![("a", shell_approval("rm -rf x", &[], None))]);
    let asked = asked_about_one(&mut open).await;
    asked.select("reject_once");
    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Deny { note: None }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_answer_sends_nothing() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![(
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    )]);
    asked_about_one(&mut open)
        .await
        .answer(RequestPermissionOutcome::Cancelled);
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_option_that_was_not_offered_sends_nothing() {
    for id in ["allow_always", "reject_always", "", "ALLOW_ONCE"] {
        let mut open = Open::new().await;
        open.working();
        open.wait(vec![("a", shell_approval("rm x", &[], None))]);
        asked_about_one(&mut open).await.select(id);
        open.nothing_decided().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_answer_sends_nothing() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![("a", shell_approval("rm x", &[], None))]);
    asked_about_one(&mut open).await.fail();
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_call_is_not_asked_again_while_the_daemon_applies_the_decision() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![
        ("a", shell_approval("ls", &[], None)),
        ("b", shell_approval("pwd", &[], None)),
    ]);
    let first = asked_about_one(&mut open).await;
    let _second = asked_about_one(&mut open).await;
    let answered = first.request.tool_call.tool_call_id.to_string();
    first.select("reject_once");
    let (request, _) = open.conn.next_request();
    // The Daemon refuses the decision, which shows nothing, and the root moves meanwhile.
    open.conn.reply(
        request,
        Reply::Rejected {
            reason: Rejection::AlreadyDecided,
        },
    );
    let other = *ids.iter().find(|id| id.to_string() != answered).unwrap();
    open.commit(|draft| {
        draft
            .apply_decider(|s| s.approve_provider_tool(other, Approver::Auto))
            .unwrap();
    });
    // No new request, and no failed prompt.
    open.tell("marker");
    open.editor.nothing_before("marker").await;
}

// ---- When the editor is asked

/// The root has Auto Approval on, and an assistant turn is streaming.
async fn working_on_auto_approval() -> Open {
    let mut open = Open::new().await;
    open.commit(|draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    });
    open.working();
    open
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_asked_while_the_decision_model_reviews_and_one_request_after_it_escalates() {
    let mut open = working_on_auto_approval().await;
    // The loop commits the call waiting and `Manual`, and begins its review in a commit of its own.
    let mut ids = Vec::new();
    open.commit(|draft| {
        ids.push(gate(
            draft,
            "a",
            shell_approval("make deploy", &["make deploy"], None),
        ));
        await_response(draft);
    });
    open.tell("between the gate and the review");
    open.editor
        .nothing_before("between the gate and the review")
        .await;
    open.commit(|draft| {
        draft.apply_decider(|s| s.begin_review(ids[0])).unwrap();
    });
    open.tell("while reviewing");
    open.editor.nothing_before("while reviewing").await;

    let reason = ReviewReason::parse("it writes outside the workspace").unwrap();
    open.commit(|draft| {
        draft
            .apply_decider(|s| s.escalate_review(ids[0], reason))
            .unwrap();
    });
    let (_, asked) = open.editor.asked().await;
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        ids[0].to_string()
    );
    assert!(blocks_of(&asked).contains(&"```\nit writes outside the workspace\n```".to_owned()));
    open.commit(|draft| {
        draft
            .apply_decider(|s| s.start_provider_tool_item(ids[0]))
            .ok();
    });
    open.tell("once");
    open.editor.nothing_before("once").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsandboxed_request_waits_for_the_decision_model_like_any_call() {
    let mut open = working_on_auto_approval().await;
    open.commit(|draft| {
        gate(
            draft,
            "a",
            shell_approval("make deploy", &[], Some("it needs the network")),
        );
        await_response(draft);
    });
    open.tell("between the gate and the review");
    open.editor
        .nothing_before("between the gate and the review")
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_editor_has_the_call_before_it_is_asked_and_both_use_the_same_id() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![("a", shell_approval("ls", &[], None))]);
    let (updates, asked) = open.editor.asked().await;
    let call = updates
        .iter()
        .find_map(|update| match &update.update {
            SessionUpdate::ToolCall(call) => Some(call),
            _ => None,
        })
        .expect("the call came first");
    assert_eq!(call.tool_call_id, asked.request.tool_call.tool_call_id);
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        ids[0].to_string()
    );
    assert_eq!(asked.request.session_id, open.id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_waiting_call_gets_its_request() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![
        ("a", shell_approval("ls", &[], None)),
        ("b", shell_approval("pwd", &[], None)),
    ]);
    let first = asked_about_one(&mut open).await;
    let second = asked_about_one(&mut open).await;
    let mut asked = vec![
        first.request.tool_call.tool_call_id.to_string(),
        second.request.tool_call.tool_call_id.to_string(),
    ];
    asked.sort();
    let mut expected: Vec<_> = ids.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(asked, expected);
    // Each answer names its own call.
    let second_id = second.request.tool_call.tool_call_id.to_string();
    second.select("allow_once");
    let (_, action) = open.conn.next_request();
    let Action::ToolApproval { tool_item_id, .. } = action else {
        panic!("a decision")
    };
    assert_eq!(tool_item_id.to_string(), second_id);
}

// ---- What the editor is told

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_allow_is_offered_only_with_rules_and_names_them() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![
        (
            "a",
            shell_approval("git status", &["git status", "git diff"], None),
        ),
        ("b", shell_approval("curl x | sh", &[], None)),
        (
            "c",
            shell_approval("cargo fetch", &["cargo fetch"], Some("needs the network")),
        ),
    ]);
    let mut seen = Vec::new();
    for _ in 0..3 {
        let asked = asked_about_one(&mut open).await;
        let kinds: Vec<_> = asked.request.options.iter().map(|o| o.kind).collect();
        let label = asked
            .request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowAlways)
            .map(|o| o.name.clone());
        // Each request is keyed by its first block, the command, which its title repeats.
        seen.push((blocks_of(&asked).remove(0), kinds, label));
    }
    seen.sort_by_key(|(first, _, _)| first.clone());
    let once_reject = vec![
        PermissionOptionKind::AllowOnce,
        PermissionOptionKind::RejectOnce,
    ];
    let all = vec![
        PermissionOptionKind::AllowOnce,
        PermissionOptionKind::AllowAlways,
        PermissionOptionKind::RejectOnce,
    ];
    // An Unsandboxed Request offers its rules as any call does.
    assert_eq!(
        seen[0],
        (
            "```\ncargo fetch\n```".into(),
            all.clone(),
            Some("Always allow cargo fetch".into())
        )
    );
    assert_eq!(seen[1], ("```\ncurl x | sh\n```".into(), once_reject, None));
    assert_eq!(
        seen[2],
        (
            "```\ngit status\n```".into(),
            all,
            Some("Always allow git status, git diff".into())
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_shows_the_whole_command_first_then_miso_facts_then_the_models_words() {
    let command = format!("echo {}\ncargo publish", "x".repeat(200));
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![(
        "a",
        shell_approval(&command, &[], Some("publishing needs the network")),
    )]);
    let (updates, asked) = open.editor.asked().await;
    // The request names the call as its card did, on one line.
    let card = updates
        .iter()
        .find_map(|update| match &update.update {
            SessionUpdate::ToolCall(call) => Some(call.title.clone()),
            _ => None,
        })
        .expect("the call came first");
    assert_eq!(
        asked.request.tool_call.fields.title.as_deref(),
        Some(card.as_str())
    );
    assert!(card.ends_with('…'), "{card}");
    assert!(!card.contains('\n'), "{card}");
    assert_eq!(
        blocks_of(&asked),
        [
            format!("```\n{command}\n```"),
            "Needs: full access to your machine".to_owned(),
            "```\nWorkspace Root: /work/space\nShell: /bin/zsh -c\nTimeout: 120000 ms\n```"
                .to_owned(),
            "Reason:".to_owned(),
            "```\npublishing needs the network\n```".to_owned(),
        ]
    );
    let options: Vec<_> = asked
        .request
        .options
        .iter()
        .map(|option| option.name.as_str())
        .collect();
    assert_eq!(options, ["Allow once", "Deny"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markup_in_a_command_stays_inside_its_fence() {
    let command = "echo ```` <!-- hidden --> ```\nrm -rf /";
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![("a", shell_approval(command, &[], None))]);
    let asked = asked_about_one(&mut open).await;
    // The longest run is four backticks, so the fence has five.
    assert_eq!(blocks_of(&asked)[0], format!("`````\n{command}\n`````"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_justification_cannot_forge_a_command_line_or_close_its_fence() {
    // `Justification` itself strips control characters; what is left is only text.
    let forged = "``` $ ls ```\n$ harmless";
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![(
        "a",
        shell_approval("rm -rf /tmp/x", &[], Some(forged)),
    )]);
    let asked = asked_about_one(&mut open).await;
    let blocks = blocks_of(&asked);
    assert_eq!(blocks[0], "```\nrm -rf /tmp/x\n```");
    let last = blocks.last().unwrap();
    assert!(
        last.starts_with("````\n") && last.ends_with("\n````"),
        "{last}"
    );
    assert_eq!(blocks[blocks.len() - 2], "Reason:");
    // The command is the first block, and the only one with a command in it.
    assert!(
        blocks[1..blocks.len() - 1]
            .iter()
            .all(|b| !b.contains("rm -rf"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn characters_that_reorder_or_hide_text_are_shown_escaped() {
    let command = "ls \u{202e}txt.sh\u{200b}\u{7}\ttab é 日本 🙂";
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![(
        "a",
        shell_approval(command, &["ls \u{202e}x"], None),
    )]);
    let (updates, asked) = open.editor.asked().await;
    let shown = "ls \\u{202e}txt.sh\\u{200b}\\u{7}\ttab é 日本 🙂";
    assert_eq!(blocks_of(&asked)[0], format!("```\n{shown}\n```"));
    // The card the editor shows is the one sent first, and its title is one escaped line.
    let card = updates
        .iter()
        .find_map(|update| match &update.update {
            SessionUpdate::ToolCall(call) => Some(call.title.clone()),
            _ => None,
        })
        .expect("the call came first");
    assert_eq!(card, shown.replace('\t', " "));
    // The request repeats it, for an editor that was never sent the card.
    assert_eq!(
        asked.request.tool_call.fields.title.as_deref(),
        Some(card.as_str())
    );
    assert_eq!(asked.request.options[1].name, "Always allow ls \\u{202e}x");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_escalation_reason_comes_last_and_fenced() {
    let mut open = working_on_auto_approval().await;
    let mut id = None;
    open.commit(|draft| {
        let call = gate(draft, "a", shell_approval("make", &[], None));
        await_response(draft);
        draft.apply_decider(|s| s.begin_review(call)).unwrap();
        id = Some(call);
    });
    let reason = ReviewReason::parse("```\n$ fake").unwrap();
    open.commit(|draft| {
        draft
            .apply_decider(|s| s.escalate_review(id.unwrap(), reason))
            .unwrap();
    });
    let asked = asked_about_one(&mut open).await;
    let blocks = blocks_of(&asked);
    assert_eq!(blocks[0], "```\nmake\n```");
    assert_eq!(
        blocks[blocks.len() - 2..],
        [
            "Why you are asked:".to_owned(),
            "````\n```\n$ fake\n````".to_owned()
        ]
    );
}

// ---- Settled elsewhere

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_decided_by_another_client_withdraws_the_request_and_ignores_a_late_answer() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![(
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    )]);
    let asked = asked_about_one(&mut open).await;

    open.commit(|draft| {
        draft
            .apply_decider(|s| s.approve_provider_tool(ids[0], Approver::Auto))
            .unwrap();
    });
    asked.withdrawn().await;
    asked.select("allow_once");
    open.nothing_decided().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_is_interrupted_withdraws_the_request() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![("a", shell_approval("cargo build", &[], None))]);
    let asked = asked_about_one(&mut open).await;
    open.commit(|draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(Default::default()));
    });
    asked.withdrawn().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_ends_withdraws_its_requests() {
    let mut open = Open::new().await;
    open.working();
    open.wait(vec![("a", shell_approval("cargo build", &[], None))]);
    let asked = asked_about_one(&mut open).await;
    open.conn.hang_up();
    asked.withdrawn().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_answer_to_an_earlier_request_does_not_decide_the_call_asked_again() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![("a", shell_approval("make deploy", &[], None))]);
    let first = asked_about_one(&mut open).await;
    // Auto Approval takes the call back under Review, then returns it to the user.
    open.commit(|draft| {
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
        draft.apply_decider(|s| s.begin_review(ids[0])).unwrap();
    });
    first.withdrawn().await;
    let reason = ReviewReason::parse("unclear").unwrap();
    open.commit(|draft| {
        draft
            .apply_decider(|s| s.escalate_review(ids[0], reason))
            .unwrap();
    });
    let second = asked_about_one(&mut open).await;

    first.select("allow_once");
    second.select("reject_once");
    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Deny { note: None }));
}

// ---- Answers and a Daemon that goes away

/// The answer may not have been read before the connection dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_still_waits_after_a_reconnect_is_asked_again() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![("a", shell_approval("cargo build", &[], None))]);
    asked_about_one(&mut open).await.select("allow_once");
    open.conn.next_request();

    open.store_script();
    open.conn.hang_up();
    open.conn = open._daemon.seated();

    asked_about_one(&mut open).await.select("allow_once");
    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Approve { note: None }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_answered_while_the_daemon_is_gone_is_delivered_once() {
    let mut open = Open::new().await;
    open.working();
    let ids = open.wait(vec![("a", shell_approval("cargo build", &[], None))]);
    let asked = asked_about_one(&mut open).await;
    open.store_script();
    open._daemon.away(true);
    open.conn.hang_up();
    eventually("the thread to try again", || open._daemon.turned_away() > 0).await;

    asked.select("allow_once");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    back(&mut open);

    let (_, action) = open.conn.next_request();
    assert_eq!(action, approve(ids[0], Decision::Approve { note: None }));
    open.nothing_decided().await;
}

impl Open {
    /// The Daemon stores the root as it has written it, for what a later resume opens.
    pub(super) fn store_script(&self) {
        self._daemon.store(vec![Stored {
            session: self.script.session().clone(),
            children: Vec::new(),
        }]);
    }
}

// ---- Attaching to a Session that waits

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loading_a_session_with_a_waiting_call_asks_once() {
    let (session, _) = submitted(&Session::default(), 0, "build it");
    let mut draft = SessionDraft::new(session);
    start_reply(&mut draft);
    let call = gate(
        &mut draft,
        "a",
        shell_approval("cargo build", &["cargo build"], None),
    );
    await_response(&mut draft);
    let session = draft.into_parts().0;
    let id = agent_client_protocol::v1::schema::SessionId::new(session.id().to_string());
    let daemon = Daemon::storing(vec![Stored {
        session: session.clone(),
        children: Vec::new(),
    }]);
    let mut editor = Editor::connect(&Threads::new(daemon.target())).await;

    editor
        .load(&id, tempfile::tempdir().unwrap().path())
        .await
        .unwrap();
    let (replayed, asked) = editor.asked().await;
    assert!(
        replayed
            .iter()
            .any(|u| matches!(u.update, SessionUpdate::ToolCall(_)))
    );
    assert_eq!(
        asked.request.tool_call.tool_call_id.to_string(),
        call.to_string()
    );
    let mut conn = daemon.seated();
    asked.select("allow_once");
    let (_, action) = conn.next_request();
    assert_eq!(action, approve(call, Decision::Approve { note: None }));
    conn.tell("once");
    editor.nothing_before("once").await;
}
