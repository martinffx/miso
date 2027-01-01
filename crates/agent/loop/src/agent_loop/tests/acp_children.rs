//! Drive the same Coordinator native Main uses, with a scripted CLI at the ACP boundary.
use super::super::harness::{follower::Follower, turns::ChildProvider};
use super::*;
use crate::subagents::{Confirmation, LaunchContext, Received, SpawnRequest, StopStatus};
use miso_core::acp::{AcpClient, Conversation, PromptEnd, Update};
use miso_core::config::{ModelId, ProviderId, ProviderTable};
use miso_core::credentials::CredentialStatus;
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::ClientEnv;
use miso_core::protocol::{Message, Reply, ReplySender, Sender};
use miso_core::providers::{ProviderFuture, Providers};
use miso_core::types::{
    ExternalChoice, ExternalOption, ExternalPermission, RunOutcome, SessionRuntime,
};
use miso_session::ChildFeeds;
use miso_tools::SharedAdmission;
use std::future::Future;
use std::num::NonZeroUsize;
use std::time::Duration;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

type Response<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

struct Script {
    conversation: Conversation,
    prompts: mpsc::UnboundedSender<String>,
    approved: Notify,
}

impl AcpClient for Script {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn select_model<'a>(&'a mut self, _: &'a str) -> Response<'a, Result<(), String>> {
        unreachable!()
    }

    fn prompt(
        &self,
        text: String,
        updates: mpsc::Sender<Update>,
    ) -> Response<'_, Result<PromptEnd, String>> {
        Box::pin(async move {
            self.prompts.send(text).unwrap();
            updates
                .send(Update::Text("Inspecting ".into()))
                .await
                .unwrap();
            updates
                .send(Update::Permission(ExternalPermission {
                    call_id: "same".into(),
                    id: Uuid::new_v4(),
                    title: "Inspect?".into(),
                    options: vec![ExternalOption {
                        id: "once".into(),
                        name: "Allow once".into(),
                        kind: ExternalChoice::AllowOnce,
                    }],
                }))
                .await
                .unwrap();
            self.approved.notified().await;
            if updates.send(Update::Text("complete".into())).await.is_err() {
                return Ok(PromptEnd::Cancelled);
            }
            Ok(PromptEnd::Finished)
        })
    }

    fn answer(&self, _: Uuid, option: Option<String>) -> Response<'_, bool> {
        Box::pin(async move {
            assert_eq!(option.as_deref(), Some("once"));
            self.approved.notify_one();
            true
        })
    }

    fn cancel(&self) -> Response<'_, ()> {
        Box::pin(async {
            self.approved.notify_one();
        })
    }
    fn close(self: Box<Self>) -> Response<'static, ()> {
        Box::pin(async {})
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Launch {
    New,
    Resume,
    Expired,
    Stall,
}

struct Profiles {
    prompts: mpsc::UnboundedSender<String>,
    starting: Arc<Notify>,
    hang: bool,
    expected: watch::Receiver<Launch>,
}

impl Providers for Profiles {
    type Provider = Arc<ChildProvider>;

    fn get(&self, _: ProviderId) -> ProviderFuture<'_, Self::Provider> {
        panic!("native provider lookup for a pinned ACP child")
    }

    fn start_acp_child(
        &self,
        model: &ModelId,
        _: &std::path::Path,
        _: &ClientEnv,
        resume: Option<&miso_core::types::AcpSessionId>,
    ) -> Option<ProviderFuture<'_, Box<dyn AcpClient>>> {
        assert_eq!(model.to_string(), "review/default");
        let op = *self.expected.borrow();
        assert_eq!(
            resume.map(|id| id.as_str()),
            (op != Launch::New).then_some("script-id")
        );
        Some(Box::pin(async move {
            self.starting.notify_one();
            if op == Launch::Expired {
                return Err(miso_core::provider::types::ProviderError::Internal(
                    "expired".into(),
                ));
            }
            if self.hang || op == Launch::Stall {
                std::future::pending::<()>().await;
            }
            Ok(Box::new(Script {
                conversation: Conversation {
                    session_id: String::from("script-id").try_into().unwrap(),
                    capabilities: Default::default(),
                },
                prompts: self.prompts.clone(),
                approved: Notify::new(),
            }) as Box<dyn AcpClient>)
        }))
    }

    fn credential_status(&self, _: &ProviderId) -> CredentialStatus {
        CredentialStatus::CliManaged
    }
    fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)> {
        vec![]
    }
}

fn launch() -> (SpawnRequest, LaunchContext) {
    (
        SpawnRequest {
            definition: "reviewer".into(),
            assignment: "Inspect changes".into(),
            label: "Review".into(),
            spawn_tool_call_id: "call".into(),
        },
        LaunchContext {
            settings: CallSettings::on_openai(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools: Arc::default(),
        },
    )
}

struct Rig {
    dir: Arc<tempfile::TempDir>,
    store: SessionStore,
    owner: SubagentCoordinator,
    feeds: ChildFeeds,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    prompts: mpsc::UnboundedReceiver<String>,
    starting: Arc<Notify>,
    expected: watch::Sender<Launch>,
}

fn rig(hang: bool) -> Rig {
    let (expected, startup) = watch::channel(Launch::New);
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&dir);
    std::fs::create_dir(dir.path().join("agents")).unwrap();
    std::fs::write(
        dir.path().join("agents/reviewer.md"),
        "---\ndescription: Review\nmodel: review/default\n---\nCheck the diff.",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("agents/limited.md"),
        "---\ndescription: Review\nmodel: review/default\ntools: [read_file]\n---\nCheck the diff.",
    )
    .unwrap();
    let profiles = "review = { type = 'acp', command = 'fake' }"
        .parse()
        .unwrap();
    let catalog = AgentCatalog::load(
        &dir.path().join("miso.toml"),
        dir.path(),
        &ProviderTable::parse(Some(&profiles)).unwrap(),
    );
    assert!(
        catalog.diagnostics().is_empty(),
        "{:?}",
        catalog.diagnostics()
    );
    let feeds = ChildFeeds::default();
    let (tx, prompts) = mpsc::unbounded_channel();
    let starting = Arc::new(Notify::new());
    let (owner, events) = SubagentCoordinator::new(
        CoordinatorConfig {
            env: ClientEnv::default(),
            models: ModelCatalog::empty(),
            delegating_session_id: Uuid::new_v4(),
            store: store.clone(),
            catalog: Arc::new(catalog),
            limits: ToolLimits::default(),
            admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
            max_concurrent: 1,
            shell_rules: miso_core::shell_permissions::ShellPermissions::prompt_always(),
            auto_approval: None,
        },
        Arc::new(Profiles {
            prompts: tx,
            starting: starting.clone(),
            hang,
            expected: startup,
        }),
        feeds.clone(),
    );
    Rig {
        dir,
        store,
        owner,
        feeds,
        events,
        prompts,
        starting,
        expected,
    }
}

#[tokio::test]
async fn plain_external_assignment_only_receives_its_task() {
    let mut r = rig(false);
    let (mut req, mut context) = launch();
    req.definition = "general".into();
    context.settings.model = "review/default".parse().unwrap();
    let task = req.assignment.clone();
    let id = r
        .owner
        .handle()
        .spawn(req, context)
        .await
        .unwrap()
        .child_session_id;
    assert_eq!(r.next_prompt().await, task);
    r.approve(id).await;
    r.finished().await;
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn restrictions_refuse_a_pinned_agent_before_the_cli_starts() {
    let r = rig(false);
    let (mut req, context) = launch();
    req.definition = "limited".into();
    let error = r.owner.handle().spawn(req, context).await.unwrap_err();
    assert!(error.to_string().contains("cannot enforce"), "{error}");
    let (req, mut context) = launch();
    context.mode = PromptModeRegistry::built_in().get("plan").unwrap().clone();
    let error = r.owner.handle().spawn(req, context).await.unwrap_err();
    assert!(error.to_string().contains("cannot enforce"), "{error}");
    let (mut req, mut context) = launch();
    req.definition = "general".into();
    context.settings.model = "review/default".parse().unwrap();
    context.mode = PromptModeRegistry::built_in().get("plan").unwrap().clone();
    let error = r.owner.handle().spawn(req, context).await.unwrap_err();
    assert!(error.to_string().contains("cannot enforce"), "{error}");
    r.owner.shutdown().await.unwrap();
    assert!(futures::FutureExt::now_or_never(r.starting.notified()).is_none());
}

#[tokio::test]
async fn the_receipt_names_a_saved_child_with_its_own_stream_and_permission() {
    let mut r = rig(false);
    let (req, context) = launch();
    let id = r
        .owner
        .handle()
        .spawn(req, context)
        .await
        .unwrap()
        .child_session_id;
    let mut view = Follower::attach(r.feeds.get(id).expect("registered at receipt"));
    let saved = r
        .store
        .read_child(r.owner.delegating_session_id, id)
        .unwrap();
    assert!(
        matches!(saved.session.runtime(), SessionRuntime::Acp { session_id, .. } if session_id.as_str()=="script-id")
    );
    let text = r.prompts.recv().await.unwrap();
    assert_eq!(text.matches("Check the diff.").count(), 1);
    assert_eq!(text.matches("Inspect changes").count(), 1);
    let child = view
        .session_until(|s| !s.live().external_permissions().is_empty())
        .await;
    assert_eq!(child.partial_response(), "Inspecting ");
    assert!(!child.is_executing());
    assert!(child.is_parked());
    let permission = &child.live().external_permissions()[0];
    let (tx, rx) = ReplySender::channel();
    r.owner
        .command(
            id,
            Uuid::new_v4(),
            tx,
            Action::ExternalPermission {
                request_id: permission.id,
                option_id: Some("once".into()),
            },
        )
        .await
        .unwrap();
    assert!(matches!(rx.await.unwrap(), Reply::Accepted { .. }));
    let finished = loop {
        if let ChildEvent::Finished { result, .. } = r.events.recv().await.unwrap() {
            break result.unwrap();
        }
    };
    assert_eq!(
        finished.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "Inspecting complete".into()
        })
    );
    assert!(r.prompts.try_recv().is_err());
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn stopping_during_negotiation_returns_no_receipt_and_sends_no_task() {
    let mut r = rig(true);
    let (req, context) = launch();
    let handle = r.owner.handle();
    let launch = tokio::spawn(async move { handle.spawn(req, context).await });
    tokio::time::timeout(Duration::from_secs(3), r.starting.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), r.owner.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(launch.await.unwrap().is_err());
    assert!(r.prompts.try_recv().is_err());
}

impl Rig {
    async fn start(&mut self) -> Uuid {
        let (req, context) = launch();
        let handle = self.owner.handle();
        handle.set_context(context.clone());
        let id = handle.spawn(req, context).await.unwrap().child_session_id;
        self.starting.notified().await;
        assert!(self.next_prompt().await.contains("Inspect changes"));
        id
    }

    async fn next_prompt(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(3), self.prompts.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn approve(&self, id: Uuid) {
        let child = Follower::attach(self.feeds.get(id).unwrap())
            .session_until(|s| !s.live().external_permissions().is_empty())
            .await;
        let (tx, rx) = ReplySender::channel();
        self.owner
            .command(
                id,
                Uuid::new_v4(),
                tx,
                Action::ExternalPermission {
                    request_id: child.live().external_permissions()[0].id,
                    option_id: Some("once".into()),
                },
            )
            .await
            .unwrap();
        assert!(matches!(rx.await.unwrap(), Reply::Accepted { .. }));
    }

    async fn finished(&mut self) -> Session {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let ChildEvent::Finished { result, .. } = self.events.recv().await.unwrap() {
                    return result.unwrap();
                }
            }
        })
        .await
        .unwrap()
    }
}

fn follow_up(text: &str) -> Message {
    Message {
        id: Uuid::new_v4(),
        text: text.into(),
        from: Sender::Main,
    }
}

#[tokio::test]
async fn an_active_message_waits_for_the_prompt_and_shares_its_assignment() {
    let mut r = rig(false);
    let id = r.start().await;
    let handle = r.owner.handle();
    let message = follow_up("Also inspect tests");
    assert_eq!(
        handle.deliver_waiting(id, message.clone()).await,
        Ok(Received::Steered)
    );
    let mut view = Follower::attach(r.feeds.get(id).unwrap());
    view.session_until(|s| s.has_ready_user_turn()).await;
    // A redelivery with the same id must leave just one pending copy.
    assert_eq!(
        handle.deliver_waiting(id, message.clone()).await,
        Ok(Received::Steered)
    );
    assert!(r.prompts.try_recv().is_err());
    r.approve(id).await;
    assert_eq!(r.next_prompt().await, message.text);
    r.approve(id).await;
    let ended = r.finished().await;
    let run = ended.delegation().unwrap();
    assert_eq!(run.assignment_number(), 0);
    assert_eq!(
        run.outcome(),
        Some(&RunOutcome::Completed {
            response: "Inspecting complete".into()
        })
    );
    assert!(!ended.has_unanswered_user_turn());
    assert!(r.prompts.try_recv().is_err());
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_follow_up_as_the_child_ends_waits_for_import_and_reopens_only_the_saved_id() {
    let mut r = rig(false);
    let id = r.start().await;
    r.approve(id).await;
    let first = r.finished().await;
    let handle = r.owner.handle();
    r.expected.send_replace(Launch::Resume);
    let answer = handle.begin_delivery(id, follow_up("Next assignment"));
    assert_eq!(
        answer.await.unwrap(),
        crate::subagents::delivery::Delivery::Held
    );
    assert!(r.prompts.try_recv().is_err());
    handle.confirm(id, Confirmation::Imported);
    assert_eq!(r.next_prompt().await, "Next assignment");
    r.approve(id).await;
    let second = r.finished().await;
    assert_eq!(second.id(), id);
    assert_eq!(second.runtime(), first.runtime());
    assert_eq!(second.delegation().unwrap().assignment_number(), 1);
    assert_eq!(
        second.delegation().unwrap().outcome(),
        first.delegation().unwrap().outcome()
    );
    assert!(r.prompts.try_recv().is_err());
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_stop_during_permission_discards_the_choice_and_preserves_partial_text() {
    let mut r = rig(false);
    let id = r.start().await;
    Follower::attach(r.feeds.get(id).unwrap())
        .session_until(|s| !s.live().external_permissions().is_empty())
        .await;
    assert_eq!(
        r.owner.handle().stop(id).await.unwrap(),
        StopStatus::Cancelling
    );
    let child = r.finished().await;
    assert!(child.live().external_permissions().is_empty());
    assert_eq!(
        child.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: "Inspecting ".into()
        })
    );
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_expired_id_or_a_stop_during_resume_preserves_the_previous_outcome() {
    for mode in [Launch::Expired, Launch::Stall] {
        let mut r = rig(false);
        let id = r.start().await;
        r.approve(id).await;
        let first = r.finished().await;
        let handle = r.owner.handle();
        handle.confirm(id, Confirmation::Imported);
        r.expected.send_replace(mode);
        let send =
            tokio::spawn(async move { handle.deliver_waiting(id, follow_up("Try again")).await });
        if mode == Launch::Stall {
            tokio::time::timeout(Duration::from_secs(3), r.starting.notified())
                .await
                .unwrap();
            assert_eq!(
                r.owner.handle().stop(id).await.unwrap(),
                StopStatus::Cancelling
            );
        }
        let reason = tokio::time::timeout(Duration::from_secs(3), send)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        let expected = if mode == Launch::Expired {
            "expired"
        } else {
            "stopped"
        };
        assert!(reason.to_string().contains(expected), "{reason}");
        r.owner.shutdown().await.unwrap();
        assert!(r.prompts.try_recv().is_err());
        let saved = r
            .store
            .read_child(first.delegation().unwrap().delegating_session_id, id)
            .unwrap()
            .session;
        assert_eq!(saved.runtime(), first.runtime());
        assert_eq!(saved.delegation(), first.delegation());
        assert_eq!(saved.turns(), first.turns());
        assert!(
            !std::iter::from_fn(|| r.events.try_recv().ok())
                .any(|ev| matches!(ev, ChildEvent::Finished { .. }))
        );
    }
}

#[tokio::test]
async fn an_external_child_refuses_local_commands_and_explicit_skills_while_running_or_idle() {
    use crate::agent_loop::delegated_messages::{Sending, UserInput};
    let mut r = rig(false);
    let id = r.start().await;
    let mut root = Session::default();
    root.set_id_for_test(r.owner.delegating_session_id);
    let mut live = miso_session::LiveSession::start_with_session(r.store.clone(), root);
    let skills = r.dir.path().join(".agents/skills/report");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---\nname: report\ndescription: Report\n---\nDo work",
    )
    .unwrap();
    let catalog =
        miso_core::skills::SkillCatalog::discover(None, r.dir.path(), None, &ToolLimits::default());
    Follower::attach(r.feeds.get(id).unwrap())
        .session_until(|s| !s.live().external_permissions().is_empty())
        .await;
    let handle = r.owner.handle();
    for active in [true, false] {
        if active {
            let feed = r.feeds.get(id).unwrap();
            live.feed_handle().children().insert(id, feed);
        } else {
            r.approve(id).await;
            let ended = r.finished().await;
            handle.confirm(id, Confirmation::Imported);
            assert!(matches!(
                handle.stop(id).await.unwrap(),
                StopStatus::Idle(_)
            ));
            // Main holds its result and no feed of it, so only its log says what runs it.
            live.change(|d| {
                d.apply_certain_decider(|s| s.import_child_result(&ended));
            });
            live.feed_handle().children().retire(&ended);
        }
        let mut sending = Sending::default();
        for input in [
            UserInput::Command("echo blocked"),
            UserInput::Text("/report"),
        ] {
            let req = Uuid::new_v4();
            let (tx, rx) = ReplySender::channel();
            assert!(live.begin_request(req, tx));
            sending.deliver_user_input(handle.clone(), &catalog, &mut live, req, id, input);
            live.finish_request();
            assert!(live.session().delegated_message(req).is_none());
            assert!(
                matches!(rx.await.unwrap(), Reply::Rejected {reason: Rejection::DeliveryFailed(reason)} if reason.contains("ACP"))
            );
        }
    }
    assert!(r.prompts.try_recv().is_err());
    r.owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_stop_holds_unsent_text_until_an_explicit_assignment_and_sends_only_that_batch() {
    let mut r = rig(false);
    let id = r.start().await;
    let handle = r.owner.handle();
    handle
        .deliver_waiting(id, follow_up("Also check @src/lib.rs"))
        .await
        .unwrap();
    let mut view = Follower::attach(r.feeds.get(id).unwrap());
    view.session_until(|s| s.has_ready_user_turn() && !s.live().external_permissions().is_empty())
        .await;
    handle.stop(id).await.unwrap();
    let cancelled = r.finished().await;
    assert!(matches!(
        cancelled.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(cancelled.has_ready_user_turn());
    handle.confirm(id, Confirmation::Imported);
    assert!(matches!(
        handle.stop(id).await.unwrap(),
        StopStatus::Idle(RunOutcome::Cancelled { .. })
    ));
    assert!(r.prompts.try_recv().is_err());
    r.expected.send_replace(Launch::Resume);
    let message = Message {
        from: Sender::User { skill: None },
        ..follow_up("Now check @new.rs")
    };
    assert_eq!(
        handle.deliver_waiting(id, message).await,
        Ok(Received::Started)
    );
    assert_eq!(
        r.next_prompt().await,
        "Also check @src/lib.rs\n\nNow check @new.rs"
    );
    r.approve(id).await;
    let ended = r.finished().await;
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    assert!(!ended.has_unanswered_user_turn());
    assert!(r.prompts.try_recv().is_err());
    r.owner.shutdown().await.unwrap();
}
