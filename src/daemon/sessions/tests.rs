use super::*;
use crate::agent::live_session::attach::Start;
use crate::agent::protocol::{Action, Reply, ReplySender};
use crate::auth::SecretValue;
use crate::config::{Config, ConfigState};
use crate::daemon::host::HostInputs;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ActiveProvider;
use crate::provider::openai::OpenAiProvider;
use serde_json::json;
use std::time::Duration;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

/// What the model answers, whenever it is asked.
enum Script {
    /// A reply after `delay`, so a turn is still running while the test acts.
    Text { text: &'static str, delay: Duration },
    /// A shell call that needs the user's approval.
    ShellCall,
    /// The first request spawns a child; every later one, the child's included, answers after a
    /// pause, so the child is still running when the test looks.
    SpawnChild,
}

fn stream(events: Vec<serde_json::Value>) -> String {
    events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

async fn model(script: Script) -> MockServer {
    let server = MockServer::start().await;
    let requests = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            let (events, delay) = match &script {
                Script::SpawnChild
                    if requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 =>
                {
                    (
                        vec![
                            json!({"type": "response.output_item.added", "item": {
                            "type": "function_call", "id": "spawn", "call_id": "spawn",
                            "name": "spawn_agent"}}),
                            json!({"type": "response.output_item.done", "item": {
                            "type": "function_call", "id": "spawn",
                            "arguments": json!({"description": "look", "prompt": "look around"})
                                .to_string()}}),
                            json!({"type": "response.completed"}),
                        ],
                        Duration::ZERO,
                    )
                }
                Script::SpawnChild => (
                    vec![
                        json!({"type": "response.output_text.delta", "delta": "done"}),
                        json!({"type": "response.completed"}),
                    ],
                    Duration::from_millis(1500),
                ),
                Script::Text { text, delay } => (
                    vec![
                        json!({"type": "response.output_text.delta", "delta": text}),
                        json!({"type": "response.completed"}),
                    ],
                    *delay,
                ),
                Script::ShellCall => (
                    vec![
                        json!({"type": "response.output_item.added", "item": {
                            "type": "function_call", "id": "call", "call_id": "call",
                            "name": "shell"}}),
                        json!({"type": "response.output_item.done", "item": {
                            "type": "function_call", "id": "call",
                            "arguments": json!({"command": "touch parked.txt", "timeout_ms": 5000})
                                .to_string()}}),
                        json!({"type": "response.completed"}),
                    ],
                    Duration::ZERO,
                ),
            };
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream(events))
                .set_delay(delay)
        })
        .mount(&server)
        .await;
    server
}

/// A registry over a temp user directory, whose model is `script`.
struct Fixture {
    tmp: tempfile::TempDir,
    _model: MockServer,
    registry: SessionRegistry,
}

impl Fixture {
    async fn new(script: Script) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let server = model(script).await;
        let config_path = tmp.path().join("miso.toml");
        let provider = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key_at(SecretValue::from("sk-test"), server.uri()).unwrap(),
        ));
        let host = Host::new(HostInputs {
            config: &Config::default(),
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: tmp.path().join("auth.json"),
            config_state: ConfigState::for_test(Default::default(), &config_path),
            provider,
        });
        let registry = SessionRegistry::new(
            host,
            tmp.path().join("state"),
            UserPaths {
                config_path,
                home: None,
            },
        );
        Self {
            tmp,
            _model: server,
            registry,
        }
    }

    fn launch(&self) -> PathBuf {
        let dir = self.tmp.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    async fn try_open(&self, start: OpenStart) -> Result<Attached, OpenError> {
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
        self.registry.open(start, self.launch(), env).await
    }

    async fn open(&self, start: OpenStart) -> Attached {
        self.try_open(start).await.unwrap()
    }

    fn roots(&self) -> Vec<Uuid> {
        self.registry.live_roots()
    }

    /// Ends a test: waits until every root has let go of its Session Log, so the directory is not
    /// removed under a loop that is still closing.
    async fn settle(self) {
        eventually("every root stops", || self.roots().is_empty()).await;
    }

    /// Puts `id` into Closing by hand and holds it there, as a close does while its loop still
    /// holds the Session Log. Dropping the hold ends the close: the slot goes and waiters wake.
    fn hold_closing(&self, id: Uuid) -> ClosingHold {
        let (wake, done) = watch::channel(());
        self.registry.0.roots.lock().insert(id, Slot::Closing(done));
        ClosingHold {
            registry: self.registry.clone(),
            id,
            _wake: wake,
        }
    }
}

struct ClosingHold {
    registry: SessionRegistry,
    id: Uuid,
    _wake: watch::Sender<()>,
}

impl Drop for ClosingHold {
    fn drop(&mut self) {
        self.registry.0.roots.lock().remove(&self.id);
    }
}

/// The Session as the Client following the root sees it.
async fn snapshot(attached: &Attached) -> Session {
    match attached.feed().attach(None).await.unwrap().start {
        Start::Snapshot { session, .. } => *session,
        Start::Events(_) => unreachable!("a feed attached with no seq starts from a snapshot"),
    }
}

/// Waits until the root's Session satisfies `pred`.
async fn until_session(attached: &Attached, pred: impl Fn(&Session) -> bool) -> Session {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let session = snapshot(attached).await;
            if pred(&session) {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the root's Session reaches the state")
}

/// Waits until `pred` holds, polling.
async fn eventually(what: &str, pred: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !pred() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

async fn submit(attached: &Attached, text: &str) -> Reply {
    let (reply, answered) = ReplySender::channel();
    let sent = attached.send(Command::Request {
        request_id: Uuid::new_v4(),
        session_id: attached.session_id(),
        reply,
        action: Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        },
    });
    assert!(sent.is_ok(), "the root's loop takes the request");
    answered.await.unwrap()
}

fn answered(session: &Session, text: &str) -> bool {
    session.turns().iter().any(|turn| {
        turn.as_assistant().is_some_and(|assistant| {
            assistant.status() == TurnStatus::Finalized && assistant.response_text().contains(text)
        })
    })
}

/// A turn is out with the provider, or about to be.
fn working(session: &Session) -> bool {
    session.is_in_flight()
        || session.turns().iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Submitting)
        })
}

fn instant(text: &'static str) -> Script {
    Script::Text {
        text,
        delay: Duration::ZERO,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_root_is_resumed_from_a_second_connection() {
    let f = Fixture::new(instant("first answer")).await;
    let first = f.open(OpenStart::New).await;
    let id = first.session_id();
    assert!(matches!(
        submit(&first, "hello").await,
        Reply::Accepted { .. }
    ));
    until_session(&first, |session| answered(session, "first answer")).await;

    let second = f.open(OpenStart::Resume { id }).await;

    assert_eq!(second.session_id(), id);
    assert_eq!(f.roots(), [id], "one root serves both connections");
    assert_eq!(
        second.context().origin.workspace_root(),
        f.launch(),
        "the root keeps the Project Context it started with"
    );
    assert!(answered(&snapshot(&second).await, "first answer"));
    // The second connection drives the same Session, and the first sees it.
    assert!(matches!(
        submit(&second, "again").await,
        Reply::Accepted { .. }
    ));
    let seen = until_session(&first, |session| session.turns().len() == 4).await;
    assert_eq!(seen.id(), id);
    drop((first, second));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continue_joins_the_live_root_of_the_workspace() {
    let f = Fixture::new(instant("answer")).await;
    let first = f.open(OpenStart::New).await;
    submit(&first, "hello").await;
    until_session(&first, |session| answered(session, "answer")).await;
    // Continue reads the Session Store: wait until what the root committed is on disk.
    first.feed().attach(Some(0)).await.unwrap();

    let second = f.open(OpenStart::Continue).await;

    assert_eq!(second.session_id(), first.session_id());
    assert_eq!(f.roots().len(), 1);
    drop((first, second));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_client_leaving_mid_turn_lets_the_turn_finish_then_stops_the_root() {
    let f = Fixture::new(Script::Text {
        text: "finished after the client left",
        delay: Duration::from_millis(600),
    })
    .await;
    let client = f.open(OpenStart::New).await;
    let id = client.session_id();
    submit(&client, "work").await;
    until_session(&client, working).await;

    drop(client);

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        f.roots(),
        [id],
        "the turn is still running, so the root stays"
    );
    eventually("the root stops", || f.roots().is_empty()).await;
    let reopened = f.open(OpenStart::Resume { id }).await;
    let session = snapshot(&reopened).await;
    assert!(
        answered(&session, "finished after the client left"),
        "the turn finished and was saved before the root stopped: {:?}",
        session.turns()
    );
    drop(reopened);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_parked_on_an_approval_with_no_client_stops() {
    let f = Fixture::new(Script::ShellCall).await;
    let client = f.open(OpenStart::New).await;
    let id = client.session_id();
    submit(&client, "run it").await;
    until_session(&client, |session| !session.awaiting_approvals().is_empty()).await;
    assert_eq!(f.roots(), [id], "a Client waiting on the approval holds it");

    drop(client);

    eventually("the parked root stops", || f.roots().is_empty()).await;
    // It recovers by the existing rules on the next open: the call is not run.
    let reopened = f.open(OpenStart::Resume { id }).await;
    let session = snapshot(&reopened).await;
    assert!(session.awaiting_approvals().is_empty());
    assert!(session.last_turn_interrupted());
    drop(reopened);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_leaves_the_other_client_on_the_old_session() {
    let f = Fixture::new(Script::Text {
        text: "old turn done",
        delay: Duration::from_millis(500),
    })
    .await;
    let mut caller = f.open(OpenStart::New).await;
    let old = caller.session_id();
    submit(&caller, "work").await;
    until_session(&caller, working).await;
    let other = f.open(OpenStart::Resume { id: old }).await;

    caller.start_new().await.unwrap();

    assert_ne!(caller.session_id(), old, "the caller has a fresh Session");
    assert_eq!(other.session_id(), old, "the other Client stays");
    assert!(snapshot(&caller).await.turns().is_empty());
    assert_eq!(f.roots().len(), 2);
    // The old Session's turn keeps running for the Client still on it.
    until_session(&other, |session| answered(session, "old turn done")).await;
    drop(caller);
    eventually("the abandoned fresh root stops", || f.roots() == [old]).await;
    drop(other);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_during_close_waits_and_reopens() {
    let f = Fixture::new(instant("saved")).await;
    let first = f.open(OpenStart::New).await;
    let id = first.session_id();
    submit(&first, "hello").await;
    until_session(&first, |session| answered(session, "saved")).await;

    drop(first);
    eventually("the root stops", || f.roots().is_empty()).await;
    let closing = f.hold_closing(id);

    let mut opening = tokio::spawn({
        let registry = f.registry.clone();
        let cwd = f.launch();
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
        async move { registry.open(OpenStart::Resume { id }, cwd, env).await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut opening)
            .await
            .is_err(),
        "the open waits while the root is Closing"
    );

    // The close ends: the slot goes and its waiters wake.
    drop(closing);
    let reopened = tokio::time::timeout(Duration::from_secs(10), opening)
        .await
        .expect("the open completes once the close ends")
        .unwrap()
        .expect("the open waits for the close instead of failing on the lock");
    assert_eq!(reopened.session_id(), id);
    assert_eq!(f.roots(), [id]);
    assert!(
        answered(&snapshot(&reopened).await, "saved"),
        "a new root was started from the saved Session"
    );
    assert!(
        matches!(submit(&reopened, "again").await, Reply::Accepted { .. }),
        "the new root takes commands"
    );
    drop(reopened);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_opens_of_a_stored_session_share_one_root() {
    let f = Fixture::new(instant("saved")).await;
    let first = f.open(OpenStart::New).await;
    let id = first.session_id();
    submit(&first, "hello").await;
    until_session(&first, |session| answered(session, "saved")).await;
    drop(first);
    eventually("the root stops", || f.roots().is_empty()).await;

    let (a, b) = tokio::join!(
        f.try_open(OpenStart::Resume { id }),
        f.try_open(OpenStart::Resume { id }),
    );

    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(f.roots(), [id], "both joined one root");
    assert_eq!(a.session_id(), id);
    assert_eq!(b.session_id(), id);
    // A command through one Client reaches the other's feed.
    assert!(matches!(submit(&a, "again").await, Reply::Accepted { .. }));
    until_session(&b, |session| session.turns().len() == 4).await;
    drop((a, b));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_open_leaves_nothing_behind() {
    let f = Fixture::new(instant("answer")).await;

    let unknown = f
        .try_open(OpenStart::Resume { id: Uuid::new_v4() })
        .await
        .err();
    let nothing_to_continue = f.try_open(OpenStart::Continue).await.err();

    assert!(
        matches!(unknown, Some(OpenError::NotFound(_))),
        "{unknown:?}"
    );
    assert!(matches!(nothing_to_continue, Some(OpenError::NotFound(_))));
    assert!(f.roots().is_empty());
    let fresh = f.try_open(OpenStart::New).await.unwrap();
    drop(fresh);
    f.settle().await;
}

/// Through the production loop: the root's feed hands out a running child's feed, and drops it
/// when the child ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_childs_feed_is_reachable_through_the_roots_feed_until_it_ends() {
    let f = Fixture::new(Script::SpawnChild).await;
    let root = f.open(OpenStart::New).await;
    submit(&root, "delegate").await;
    let session = until_session(&root, |session| spawned_child(session).is_some()).await;
    let child = spawned_child(&session).unwrap();
    let children = root.feed().children();

    let feed = children
        .get(child)
        .expect("the child's feed is handed out while it runs");
    assert_eq!(feed.attach(None).await.unwrap().session_id, child);
    assert!(children.get(Uuid::new_v4()).is_none());

    eventually("the child ends", || children.get(child).is_none()).await;
    drop(root);
    f.settle().await;
}

/// The id of the child the root's `spawn_agent` call started.
fn spawned_child(session: &Session) -> Option<Uuid> {
    session.turns().iter().find_map(|turn| {
        turn.as_assistant()?
            .items()
            .iter()
            .find_map(|item| match &**item {
                crate::agent::types::Item::Tool(tool) if tool.name() == "spawn_agent" => {
                    let output: serde_json::Value =
                        serde_json::from_str(&tool.model_output()?).ok()?;
                    output["agent_id"].as_str()?.parse().ok()
                }
                _ => None,
            })
    })
}
