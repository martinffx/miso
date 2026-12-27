use super::auto_approval::config_owner_with;
use super::harness::follower::Follower;
use super::harness::{ChannelProvider, HoldTool, RootCommands, root_channel};
use super::*;
use crate::agent::agent_loop::child_run::child_task_with_handoff;
use crate::agent::live_session::attach::ChildFeeds;
use crate::agent::protocol::Decision;
use crate::agent::subagents::{LaunchContext, SpawnRequest};
use crate::agent::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, GateReview, ItemId,
    ReviewReason, RunOutcome,
};
use crate::model_catalog::ModelCatalog;
use crate::provider::types::{ProviderEvent, StopReason};
use crate::session_store::SessionStore;
use crate::tool::{ApprovalRequest, SharedAdmission, ShellApproval, Tool};
use std::num::NonZeroUsize;
use std::sync::Mutex;

type CallRx = mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>;

async fn within<F: std::future::Future>(fut: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(3), fut)
        .await
        .expect("timed out")
}

fn start_test_child() -> (Arc<tempfile::TempDir>, SessionStore, LiveSession, Follower) {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&dir);
    let parent = uuid::Uuid::new_v4();
    let session = Session::delegated_from(
        Session::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "run".into(),
            },
            "inspection".into(),
        ),
    );
    let runtime = LiveSession::start_child(store.clone(), session).unwrap();
    let follower = Follower::attach(runtime.feed_handle());
    (dir, store, runtime, follower)
}

fn hold_registry() -> (Arc<HoldTool>, ToolRegistry) {
    let details =
        serde_json::json!({"command": "echo ok", "shell": "/bin/sh", "workspace_root": "/tmp"});
    let shell = crate::tool::ApprovalSubject::Shell(ShellApproval {
        command: "echo ok".into(),
        offer: Vec::new(),
        justification: None,
    });
    let hold = Arc::new(HoldTool::new("shell").approval(ApprovalRequest {
        title: "Run shell command".into(),
        details,
        subject: shell,
    }));
    let mut reg = ToolRegistry::default();
    reg.register_all(vec![hold.clone() as Arc<dyn Tool>])
        .unwrap();
    (hold, reg)
}

fn send_text_done(call: &mpsc::UnboundedSender<ProviderEvent>, text: &str) {
    call.send(ProviderEvent::TextDelta(text.into())).unwrap();
    call.send(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    })
    .unwrap();
}

async fn send_shell_to(calls: &mut CallRx, id: &str) {
    let call = within(calls.recv()).await.unwrap();
    for ev in [
        ProviderEvent::ToolCallStarted {
            item_id: id.into(),
            call_id: id.into(),
            name: "shell".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: id.into(),
            arguments: r#"{"command":"echo ok"}"#.into(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ] {
        call.send(ev).unwrap();
    }
}

async fn approve_rev(rev_calls: &mut CallRx) {
    send_text_done(
        &within(rev_calls.recv()).await.unwrap(),
        r#"{"ruling":"approve"}"#,
    );
}

fn decide_approval(commands: &RootCommands, id: ItemId, decision: Decision) {
    commands
        .send(Action::ToolApproval {
            tool_item_id: id,
            decision,
        })
        .unwrap();
}

fn has_approver(session: &Session, label: &str) -> bool {
    serde_json::to_string(session).unwrap().contains(label)
}

async fn wait_escalated(follower: &mut Follower) {
    let exp = GateReview::Escalated(ReviewReason::parse("auto approval turned off").unwrap());
    follower
        .session_until(|s| {
            s.awaiting_approvals()
                .iter()
                .any(|t| t.review() == Some(&exp))
        })
        .await;
}

struct AutoChild {
    hold: Arc<HoldTool>,
    calls: CallRx,
    rev_calls: CallRx,
    toggle: tokio::sync::watch::Sender<bool>,
    view: Follower,
    commands: RootCommands,
    run: tokio::task::JoinHandle<Result<Session, AgentError>>,
    _dir: Arc<tempfile::TempDir>,
}

impl AutoChild {
    fn spawn() -> Self {
        let (_dir, _store, runtime, view) = start_test_child();
        let ((calls_tx, calls), (rev_tx, rev_calls)) =
            (mpsc::unbounded_channel(), mpsc::unbounded_channel());
        let (auto, toggle) = AutoApproval::new(
            &config_owner_with(Some("openai/gpt-5.5".parse().unwrap())),
            move |_| {
                let p = Arc::new(ChannelProvider(rev_tx.clone()));
                Box::pin(async move { Ok(p) })
            },
            |_| true,
        );
        let (hold, reg) = hold_registry();
        let (commands, rx) = root_channel(runtime.session().id());
        let settings = crate::agent::child_settings::ChildSettings {
            call_settings: CallSettings::on_openai(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools: reg,
        };
        let run = tokio::spawn(child_task_with_handoff(
            rx,
            ChannelProvider(calls_tx),
            runtime,
            settings,
            ToolLimits::default(),
            SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            ModelCatalog::empty(),
            None,
            None,
            Some(auto),
            crate::project::ClientEnv::default(),
            None,
        ));
        Self {
            hold,
            calls,
            rev_calls,
            toggle,
            view,
            commands,
            run,
            _dir,
        }
    }

    async fn start_reviewing() -> (Self, mpsc::UnboundedSender<ProviderEvent>) {
        let mut c = Self::spawn();
        c.toggle.send_replace(true);
        send_shell_to(&mut c.calls, "i1").await;
        let rev = within(c.rev_calls.recv()).await.unwrap();
        c.view
            .session_until(|s| s.gated_calls().iter().any(|t| t.is_reviewing()))
            .await;
        (c, rev)
    }

    async fn release_hold(&self) {
        within(self.hold.entered.notified()).await;
        self.hold.release.notify_one();
    }

    async fn finish(mut self, text: &str) -> Session {
        send_text_done(&within(self.calls.recv()).await.unwrap(), text);
        within(self.run).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn child_coordinator_approves_gated_call_via_distinct_decision_provider_without_prompt() {
    let (_dir, store, ..) = start_test_child();
    let (root_auto, toggle_tx) = AutoApproval::new(
        &config_owner_with(Some(
            "openrouter/anthropic/claude-sonnet-4".parse().unwrap(),
        )),
        |_| Box::pin(async { Err::<Arc<ChannelProvider>, _>(AgentError::Other("unused".into())) }),
        |_| true,
    );
    toggle_tx.send_replace(true);
    let ((calls_tx, mut calls), (rev_tx, mut rev_calls)) =
        (mpsc::unbounded_channel(), mpsc::unbounded_channel());
    let requested = Arc::new(Mutex::new(Vec::new()));
    let requested_log = requested.clone();
    let cfg = CoordinatorConfig {
        env: crate::project::ClientEnv::default(),
        delegating_session_id: uuid::Uuid::new_v4(),
        store,
        catalog: Arc::new(AgentCatalog::default()),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        max_concurrent: 2,
        shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        models: ModelCatalog::empty(),
        auto_approval: Some(root_auto.for_children()),
    };
    let (owner, mut events) = SubagentCoordinator::start_with(
        cfg,
        move |kind| {
            requested_log.lock().unwrap().push(kind.to_string());
            let tx = if kind.as_str() == "openrouter" {
                rev_tx.clone()
            } else {
                calls_tx.clone()
            };
            async move { Ok(Arc::new(ChannelProvider(tx))) }
        },
        ChildFeeds::default(),
    );
    let (hold, tools) = hold_registry();
    let context = LaunchContext {
        settings: CallSettings {
            model: "openai/gpt-5.5".parse().unwrap(),
            ..CallSettings::default()
        },
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(tools),
    };
    let req = SpawnRequest {
        definition: "general".into(),
        assignment: "run".into(),
        label: "check".into(),
        spawn_tool_call_id: "spawn-1".into(),
    };
    let receipt = within(owner.handle().spawn(req, context)).await.unwrap();
    send_shell_to(&mut calls, "i1").await;
    approve_rev(&mut rev_calls).await;
    within(hold.entered.notified()).await;
    assert_eq!(hold.executions(), 1);
    hold.release.notify_one();
    send_text_done(&within(calls.recv()).await.unwrap(), "done");
    let finished = loop {
        if let ChildEvent::Finished {
            child_session_id,
            result,
            ..
        } = within(events.recv()).await.unwrap()
        {
            assert_eq!(child_session_id, receipt.child_session_id);
            break result.unwrap();
        }
    };
    assert_eq!(
        finished.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "done".into()
        })
    );
    assert!(has_approver(&finished, "\"Model\""));
    assert_eq!(*requested.lock().unwrap(), ["openai", "openrouter"]);
    within(owner.shutdown()).await.unwrap();
}

#[tokio::test]
async fn child_toggled_off_prompts_normally_for_next_gated_call() {
    let mut c = AutoChild::spawn();
    c.toggle.send_replace(true);
    send_shell_to(&mut c.calls, "i1").await;
    approve_rev(&mut c.rev_calls).await;
    within(c.hold.entered.notified()).await;
    c.toggle.send_replace(false);
    c.hold.release.notify_one();
    send_shell_to(&mut c.calls, "i2").await;
    let snap = c
        .view
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    assert_eq!(
        snap.awaiting_approvals()[0].review(),
        Some(&GateReview::Manual)
    );
    assert!(c.rev_calls.try_recv().is_err());
    decide_approval(
        &c.commands,
        snap.awaiting_approvals()[0].id(),
        Decision::Approve { note: None },
    );
    c.release_hold().await;
    assert!(matches!(
        c.finish("ok").await.delegation().unwrap().outcome(),
        Some(RunOutcome::Completed { .. })
    ));
}

#[tokio::test]
async fn child_toggled_off_while_reviewing_escalates_aborts_and_drops_late_ruling() {
    let (mut c, rev1) = AutoChild::start_reviewing().await;
    c.toggle.send_replace(false);
    within(rev1.closed()).await;
    wait_escalated(&mut c.view).await;
    assert_eq!(c.view.session().awaiting_approvals().len(), 1);
    c.commands
        .send(Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        })
        .unwrap();
    within(c.run).await.unwrap().unwrap();

    let (mut c, rev_stream) = AutoChild::start_reviewing().await;
    let _ = rev_stream.send(ProviderEvent::TextDelta(r#"{"ruling":"#.into()));
    c.toggle.send_replace(false);
    let _ = rev_stream.send(ProviderEvent::TextDelta(r#""approve"}"#.into()));
    let _ = rev_stream.send(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    wait_escalated(&mut c.view).await;
    tokio::task::yield_now().await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(20),
            c.hold.entered.notified(),
        )
        .await
        .is_err()
    );
    let id = c.view.session().awaiting_approvals()[0].id();
    decide_approval(&c.commands, id, Decision::Approve { note: None });
    c.release_hold().await;
    assert!(has_approver(&c.finish("done").await, "\"Manual\""));
}

#[tokio::test]
async fn child_toggled_on_reviews_waiting_manual_call_and_next_call() {
    let mut c = AutoChild::spawn();
    send_shell_to(&mut c.calls, "i1").await;
    c.view
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    assert!(c.rev_calls.try_recv().is_err());
    c.toggle.send_replace(true);
    approve_rev(&mut c.rev_calls).await;
    c.release_hold().await;
    send_shell_to(&mut c.calls, "i2").await;
    approve_rev(&mut c.rev_calls).await;
    c.release_hold().await;
    assert_eq!(
        c.finish("done").await.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "done".into()
        })
    );
}

#[tokio::test]
async fn child_stopped_while_a_call_is_under_review_settles_and_drops_the_late_ruling() {
    let (c, rev_stream) = AutoChild::start_reviewing().await;

    c.commands
        .send(Action::Cancel {
            turn_id: uuid::Uuid::nil(),
        })
        .unwrap();
    let _ = rev_stream.send(ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()));
    let _ = rev_stream.send(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let ended = within(c.run).await.unwrap().unwrap();

    assert!(matches!(
        ended.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(20),
            c.hold.entered.notified(),
        )
        .await
        .is_err(),
        "the late approval ran nothing"
    );
}

#[tokio::test]
async fn auto_approval_turned_on_or_off_while_a_subagent_is_idle_applies_to_its_next_assignment() {
    use crate::agent::protocol::Message;
    use crate::agent::subagents::Confirmation;
    use crate::agent::subagents::delivery::{Delivery, answered};
    let (_dir, store, ..) = start_test_child();
    let (root_auto, toggle) = AutoApproval::new(
        &config_owner_with(Some(
            "openrouter/anthropic/claude-sonnet-4".parse().unwrap(),
        )),
        |_| Box::pin(async { Err::<Arc<ChannelProvider>, _>(AgentError::Other("unused".into())) }),
        |_| true,
    );
    let ((calls_tx, mut calls), (rev_tx, mut rev_calls)) =
        (mpsc::unbounded_channel(), mpsc::unbounded_channel());
    let cfg = CoordinatorConfig {
        env: crate::project::ClientEnv::default(),
        delegating_session_id: uuid::Uuid::new_v4(),
        store,
        catalog: Arc::new(AgentCatalog::default()),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        max_concurrent: 2,
        shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        models: ModelCatalog::empty(),
        auto_approval: Some(root_auto.for_children()),
    };
    let (owner, mut events) = SubagentCoordinator::start_with(
        cfg,
        move |kind| {
            let tx = if kind.as_str() == "openrouter" {
                rev_tx.clone()
            } else {
                calls_tx.clone()
            };
            async move { Ok(Arc::new(ChannelProvider(tx))) }
        },
        ChildFeeds::default(),
    );
    let (hold, tools) = hold_registry();
    let context = LaunchContext {
        settings: CallSettings {
            model: "openai/gpt-5.5".parse().unwrap(),
            ..CallSettings::default()
        },
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(tools),
    };
    let req = SpawnRequest {
        definition: "general".into(),
        assignment: "run".into(),
        label: "check".into(),
        spawn_tool_call_id: "spawn-1".into(),
    };
    let handle = owner.handle();
    let id = within(handle.spawn(req, context))
        .await
        .unwrap()
        .child_session_id;
    send_text_done(&within(calls.recv()).await.unwrap(), "first");
    async fn finished(events: &mut mpsc::UnboundedReceiver<ChildEvent>) {
        loop {
            if let ChildEvent::Finished { .. } = within(events.recv()).await.unwrap() {
                return;
            }
        }
    }
    finished(&mut events).await;
    handle.confirm(id, Confirmation::Imported);
    let message = |text: &str| Message {
        id: uuid::Uuid::new_v4(),
        text: text.into(),
        from: crate::agent::protocol::Sender::Main,
    };

    // On while it is idle: the next Assignment's waiting call goes to the reviewer.
    toggle.send_replace(true);
    assert_eq!(
        within(answered(handle.begin_delivery(id, message("again")))).await,
        Delivery::Started
    );
    send_shell_to(&mut calls, "i1").await;
    approve_rev(&mut rev_calls).await;
    within(hold.entered.notified()).await;
    hold.release.notify_one();
    send_text_done(&within(calls.recv()).await.unwrap(), "second");
    finished(&mut events).await;
    handle.confirm(id, Confirmation::Imported);
    assert_eq!(hold.executions(), 1);

    // Off while it is idle: the next one waits for a user and the reviewer is not asked.
    toggle.send_replace(false);
    assert_eq!(
        within(answered(handle.begin_delivery(id, message("once more")))).await,
        Delivery::Started
    );
    send_shell_to(&mut calls, "i2").await;
    loop {
        if let ChildEvent::Session { session, .. } = within(events.recv()).await.unwrap()
            && session
                .awaiting_approvals()
                .iter()
                .any(|t| t.review() == Some(&GateReview::Manual))
        {
            break;
        }
    }
    assert!(rev_calls.try_recv().is_err());
    handle.stop(id).await.unwrap();
    within(owner.shutdown()).await.unwrap();
}
