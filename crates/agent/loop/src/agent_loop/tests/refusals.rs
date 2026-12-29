//! Every refusal replies `Rejected` with its reason, never `Accepted` with an empty range, and a
//! request naming a Session the loop does not own changes nothing.
use super::request_replies::{log_of, reply_of, seeded_store, send_request, submit, user_turns};
use super::*;
use miso_core::config::{EnvLock, ModelId, Setting, SettingKey};
use miso_core::protocol::{QuestionId, QuestionResponse, Reply, ReplySender};
use miso_core::question::QuestionReply;
use miso_core::types::UserMessage;
use miso_core::types::event::{Rejection, SessionEvent};
use std::collections::BTreeMap;

use super::super::provider_switch_tests::{
    Behaviour, Resolution, Switching, calls, inert_child, model, resolution_started, switching,
};
use super::super::root_subagent_tests::{CompletingChild, RootProvider};

fn rejected(reason: Rejection) -> Reply {
    Reply::Rejected { reason }
}

/// Sends `action` to the loop's Session as a fresh request and returns its reply.
async fn replied(harness: &LoopHarness, action: Action) -> Reply {
    reply_of(send_request(harness, uuid::Uuid::new_v4(), action)).await
}

/// Waits until the loop's provider has been called, so a turn is streaming.
async fn provider_called(s: &Switching) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while calls(&s.log).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the provider was called");
}

fn plain_root() -> LoopHarness {
    LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new())
}

fn other_provider() -> ModelId {
    model("openrouter/moonshotai/kimi-k3")
}

fn declined_question(session_id: uuid::Uuid) -> Action {
    Action::QuestionResponse(QuestionResponse {
        id: QuestionId {
            session_id,
            tool_item_id: uuid::Uuid::new_v4(),
        },
        reply: QuestionReply::Declined {},
    })
}

#[tokio::test]
async fn an_unknown_mode_is_rejected() {
    let harness = plain_root();
    assert_eq!(
        replied(&harness, Action::SetMode("missing".into())).await,
        rejected(Rejection::UnknownMode("missing".into()))
    );
}

#[tokio::test]
async fn a_setting_with_no_config_loaded_is_rejected() {
    // Every harness root holds a config, so this loop is run directly on a Session without one.
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let id = runtime.session().id();
    let (commands, input) = mpsc::unbounded_channel();
    let run = tokio::spawn(run_agent_loop(LoopConfig::new(
        input,
        inert_provider(),
        runtime,
        Arc::new(ToolRegistry::default()),
    )));
    let (reply, receiver) = ReplySender::channel();
    commands
        .send(Command::Request {
            request_id: uuid::Uuid::new_v4(),
            session_id: id,
            reply,
            action: Action::SetSetting(Setting::Theme("dracula".into())),
        })
        .unwrap();

    assert_eq!(reply_of(receiver).await, rejected(Rejection::ConfigMissing));
    commands.send(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_locked_setting_is_rejected_with_its_key_and_variable() {
    let lock = EnvLock {
        var: "MISO_THEME",
        value: "gruvbox".into(),
    };
    let harness = LoopHarness::root_with_config(
        inert_provider(),
        Arc::new(inert_provider()),
        BTreeMap::from([(SettingKey::Theme, lock)]),
    );
    assert_eq!(
        replied(
            &harness,
            Action::SetSetting(Setting::Theme("dracula".into()))
        )
        .await,
        rejected(Rejection::ConfigLocked {
            key: "theme".into(),
            var: "MISO_THEME".into()
        })
    );
}

#[tokio::test]
async fn a_cross_provider_switch_during_a_turn_is_rejected_as_not_idle() {
    let s = switching(
        Behaviour::Hang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    s.harness.send(submit("hello"));
    provider_called(&s).await;
    assert_eq!(
        replied(&s.harness, Action::SetModel(other_provider())).await,
        rejected(Rejection::NotIdle)
    );
}

#[tokio::test]
async fn the_provider_picker_during_a_turn_is_rejected_as_not_idle() {
    let s = switching(
        Behaviour::Hang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    s.harness.send(submit("hello"));
    provider_called(&s).await;
    assert_eq!(
        replied(&s.harness, submit("/provider")).await,
        rejected(Rejection::NotIdle)
    );
}

#[tokio::test]
async fn a_tool_response_during_a_turn_is_rejected_as_not_idle() {
    let s = switching(
        Behaviour::Hang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    s.harness.send(submit("hello"));
    provider_called(&s).await;
    let action = Action::ToolResponse {
        tool_item_id: uuid::Uuid::new_v4(),
        response: Box::new(UserMessage::new("answer")),
    };
    assert_eq!(
        replied(&s.harness, action).await,
        rejected(Rejection::NotIdle)
    );
}

#[tokio::test]
async fn a_tool_response_for_no_waiting_call_is_rejected() {
    let harness = plain_root();
    let action = Action::ToolResponse {
        tool_item_id: uuid::Uuid::new_v4(),
        response: Box::new(UserMessage::new("answer")),
    };
    assert_eq!(
        replied(&harness, action).await,
        rejected(Rejection::NotWaiting)
    );
}

#[tokio::test]
async fn too_large_an_input_is_rejected() {
    let harness = plain_root();
    let text = "x".repeat(miso_core::input_limits::MAX_USER_INPUT_CHARS + 1);
    assert_eq!(
        replied(&harness, submit(&text)).await,
        rejected(Rejection::TooLarge)
    );
}

#[tokio::test]
async fn a_provider_switch_with_no_provider_switching_is_rejected_as_unavailable() {
    let harness = plain_root();
    assert_eq!(
        replied(&harness, Action::SetModel(other_provider())).await,
        rejected(Rejection::ProviderUnavailable)
    );
    assert_eq!(
        replied(&harness, submit("/provider")).await,
        rejected(Rejection::ProviderUnavailable)
    );
}

#[tokio::test]
async fn a_failed_provider_switch_is_rejected_with_the_reason() {
    let s = switching(Behaviour::Answer, Resolution::Fails, inert_child());
    assert_eq!(
        replied(&s.harness, Action::SetModel(other_provider())).await,
        rejected(Rejection::SwitchFailed(
            "could not switch to openrouter: credentials unavailable".into()
        ))
    );
}

#[tokio::test]
async fn a_submission_while_a_provider_switch_resolves_is_rejected() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness.send(Action::SetModel(other_provider()));
    resolution_started(&s).await;
    assert_eq!(
        replied(&s.harness, submit("hello")).await,
        rejected(Rejection::SwitchInProgress)
    );
    assert_eq!(
        replied(&s.harness, Action::SetMode("plan".into())).await,
        rejected(Rejection::SwitchInProgress)
    );
}

#[tokio::test]
async fn piped_text_while_a_provider_switch_resolves_is_rejected_without_an_error() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness.send(Action::SetModel(other_provider()));
    resolution_started(&s).await;
    let action = Action::SubmitPiped {
        submission_id: uuid::Uuid::new_v4(),
        text: "review this".into(),
        piped: miso_core::types::PipedText::parse("a diff").unwrap(),
    };
    assert_eq!(
        replied(&s.harness, action).await,
        rejected(Rejection::SwitchInProgress)
    );
    assert!(s.harness.session().live().error().is_none());
}

#[tokio::test]
async fn a_question_reply_while_a_provider_switch_resolves_is_rejected_as_failed() {
    let s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    s.harness.send(Action::SetModel(other_provider()));
    resolution_started(&s).await;
    assert_eq!(
        replied(&s.harness, declined_question(s.harness.id)).await,
        rejected(Rejection::QuestionFailed(
            "a provider switch is in progress".into()
        ))
    );
}

#[tokio::test]
async fn a_reply_to_a_question_that_is_not_waiting_is_rejected_as_failed() {
    let harness = plain_root();
    assert_eq!(
        replied(&harness, declined_question(harness.id)).await,
        rejected(Rejection::QuestionFailed(
            "that question is not waiting".into()
        ))
    );
}

#[tokio::test]
async fn a_rule_change_the_loop_cannot_apply_is_rejected() {
    let harness = plain_root();
    assert_eq!(
        replied(&harness, Action::AddSessionShellRules(Vec::new())).await,
        rejected(Rejection::RulesRefused)
    );
}

#[tokio::test]
async fn a_rule_change_past_the_rule_limit_is_rejected() {
    use miso_core::shell_permissions::{
        MAX_SESSION_PERMISSION_RULES, PermissionRule, ShellPermissions, ShellRules,
    };
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        miso_core::workspace_scope::WorkspaceScope::for_tests(),
    );
    let harness = LoopHarness::root_with_rules(
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    let too_many: Vec<_> = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| PermissionRule::try_from(format!("cmd{n}")).unwrap())
        .collect();
    assert_eq!(
        replied(&harness, Action::AddSessionShellRules(too_many)).await,
        rejected(Rejection::RulesRefused)
    );
}

#[tokio::test]
async fn a_command_for_a_finished_child_is_rejected_as_not_waiting() {
    // A child the coordinator really ran to its end: it is known, but cannot act.
    let mut harness = LoopHarness::root(
        RootProvider(std::sync::atomic::AtomicUsize::new(0), false),
        Arc::new(CompletingChild),
        Vec::new(),
    );
    harness.send(submit("delegate"));
    // The root imports a child's result once the coordinator has recorded it as finished.
    harness
        .session_until(|session| {
            session
                .turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    let child_id = harness.child_started(1).await;

    let command = |action| {
        let (reply, receiver) = miso_core::protocol::ReplySender::channel();
        harness.send_command(Command::Request {
            request_id: uuid::Uuid::new_v4(),
            session_id: child_id,
            reply,
            action,
        });
        receiver
    };
    assert_eq!(
        reply_of(command(Action::SetMode("plan".into()))).await,
        rejected(Rejection::ChildNotWaiting)
    );
    let approval = Action::ToolApproval {
        tool_item_id: uuid::Uuid::new_v4(),
        decision: miso_core::protocol::Decision::Approve { note: None },
    };
    assert_eq!(
        reply_of(command(approval)).await,
        rejected(Rejection::NotWaiting)
    );
}

#[tokio::test]
async fn a_request_for_an_unknown_session_is_rejected_and_changes_nothing() {
    let (_state, store, session_id) = seeded_store();
    let mut harness = LoopHarness::root_resumed(
        tempfile::tempdir().unwrap(),
        store,
        session_id,
        inert_provider(),
        Arc::new(inert_provider()),
        Vec::new(),
    );
    // A turn gives the root a log that keeps its `Rejected` line.
    reply_of(send_request(
        &harness,
        uuid::Uuid::new_v4(),
        submit("hello"),
    ))
    .await;
    let before = harness.session_until(|s| user_turns(s) == 1).await;
    let lines_before = log_of(&harness).await.len();
    let stranger = uuid::Uuid::new_v4();
    let actions = [
        submit("changed?"),
        Action::SetMode("plan".into()),
        Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        },
        Action::ToolApproval {
            tool_item_id: uuid::Uuid::new_v4(),
            decision: miso_core::protocol::Decision::Approve { note: None },
        },
    ];
    let mut ids = Vec::new();
    for action in actions {
        let id = uuid::Uuid::new_v4();
        let (reply, receiver) = miso_core::protocol::ReplySender::channel();
        harness.send_command(Command::Request {
            request_id: id,
            session_id: stranger,
            reply,
            action,
        });
        assert_eq!(
            reply_of(receiver).await,
            rejected(Rejection::UnknownSession)
        );
        ids.push(id);
    }

    let after = harness.session();
    assert_eq!(after.turns().len(), before.turns().len());
    assert_eq!(
        crate::agent_loop::harness::shown_model(&after),
        crate::agent_loop::harness::shown_model(&before)
    );
    let lines = log_of(&harness).await;
    let added: Vec<&SessionEvent> = lines[lines_before..].iter().map(|l| &l.event).collect();
    assert_eq!(added.len(), ids.len(), "{added:?}");
    assert!(
        added
            .iter()
            .all(|event| matches!(event, SessionEvent::Rejected { .. })),
        "{added:?}"
    );
}

#[tokio::test]
async fn refusals_are_answered_the_same_after_reopening_the_log() {
    let (_state, store, session_id) = seeded_store();
    let resume = |store: SessionStore| {
        LoopHarness::root_resumed(
            tempfile::tempdir().unwrap(),
            store,
            session_id,
            inert_provider(),
            Arc::new(inert_provider()),
            Vec::new(),
        )
    };
    let mut first_run = resume(store.clone());
    // A turn gives the root a log that keeps its `Rejected` lines.
    reply_of(send_request(
        &first_run,
        uuid::Uuid::new_v4(),
        submit("hello"),
    ))
    .await;
    first_run.session_until(|s| user_turns(s) == 1).await;
    let requests = [
        (
            Action::SetMode("missing".into()),
            Rejection::UnknownMode("missing".into()),
        ),
        (
            declined_question(session_id),
            Rejection::QuestionFailed("that question is not waiting".into()),
        ),
        (
            Action::SetModel(other_provider()),
            Rejection::ProviderUnavailable,
        ),
    ];
    let mut answered = Vec::new();
    for (action, reason) in requests {
        let id = uuid::Uuid::new_v4();
        let reply = reply_of(send_request(&first_run, id, action.clone())).await;
        assert_eq!(reply, rejected(reason));
        answered.push((id, action, reply));
    }
    let closed_at = log_of(&first_run).await.len();
    first_run.send_command(Command::Shutdown);
    first_run.run_ended().await.unwrap();
    drop(first_run);

    let mut reopened = resume(store);
    // Reopening resubmits the ready turn: it appends a Submitting and a Ready line of its own,
    // after the loop has published its Session. Wait for both before counting.
    let lines = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let lines = log_of(&reopened).await.len();
            if lines >= closed_at + 2 {
                return lines;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reopening appended its lines");
    for (id, action, reply) in answered {
        assert_eq!(reply_of(send_request(&reopened, id, action)).await, reply);
    }
    assert_eq!(
        log_of(&reopened).await.len(),
        lines,
        "the retries were answered from the log"
    );
    let session = reopened.session_until(|s| user_turns(s) >= 1).await;
    assert_eq!(user_turns(&session), 1, "the retries added no turn");
}
