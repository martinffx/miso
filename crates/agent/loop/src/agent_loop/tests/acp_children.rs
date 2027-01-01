//! Drive the same Coordinator native Main uses, with a scripted CLI at the ACP boundary.
use super::super::harness::{follower::Follower, turns::ChildProvider};
use super::*;
use crate::subagents::{LaunchContext, SpawnRequest};
use miso_core::acp::{AcpClient, Conversation, PromptEnd, Update};
use miso_core::config::{ModelId, ProviderId, ProviderTable};
use miso_core::credentials::CredentialStatus;
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::ClientEnv;
use miso_core::protocol::{Reply, ReplySender};
use miso_core::providers::{ProviderFuture, Providers};
use miso_core::types::{
    ExternalChoice, ExternalOption, ExternalPermission, RunOutcome, SessionRuntime,
};
use miso_session::ChildFeeds;
use miso_tools::SharedAdmission;
use std::future::Future;
use std::num::NonZeroUsize;
use std::time::Duration;
use tokio::sync::Notify;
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
            updates.send(Update::Text("complete".into())).await.unwrap();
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
        Box::pin(async {})
    }
    fn close(self: Box<Self>) -> Response<'static, ()> {
        Box::pin(async {})
    }
}

struct Profiles {
    prompts: mpsc::UnboundedSender<String>,
    starting: Arc<Notify>,
    hang: bool,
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
    ) -> Option<ProviderFuture<'_, Box<dyn AcpClient>>> {
        assert_eq!(model.to_string(), "review/default");
        Some(Box::pin(async move {
            self.starting.notify_one();
            if self.hang {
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
    _dir: Arc<tempfile::TempDir>,
    store: SessionStore,
    owner: SubagentCoordinator,
    feeds: ChildFeeds,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    prompts: mpsc::UnboundedReceiver<String>,
    starting: Arc<Notify>,
}

fn rig(hang: bool) -> Rig {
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
        }),
        feeds.clone(),
    );
    Rig {
        _dir: dir,
        store,
        owner,
        feeds,
        events,
        prompts,
        starting,
    }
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
