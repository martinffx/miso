use super::*;
use crate::test_support::{
    Fixture, Gate, Script, answered, eventually, instant, snapshot, until_session,
};
use miso_core::config::{EnvLock, ModelId, OPENROUTER_PROVIDER, SavedDefaults, SettingKey};
use miso_core::protocol::{Action, AgentError, Decision, Reply, ReplySender};
use miso_core::types::{Effort, ResultDeliveryState, Session, Turn, TurnStatus, UserTurnStatus};
use miso_provider_http::{AuthRecord, AuthStore, SecretValue};
use miso_session::Start;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

impl Fixture {
    async fn try_open(&self, start: OpenStart) -> Result<Attached, OpenError> {
        let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
        self.registry.open(start, self.launch(), env).await
    }

    pub(super) async fn open_root(&self, start: OpenStart) -> Attached {
        self.try_open(start).await.unwrap()
    }

    // review-decision: hold_closing writes the private Closing slot by hand — a real close holds
    // Closing only while its loop releases the Session Log, too briefly to open into on demand, and
    // the test asserts only through open's public result. Reconsider if a close gains a point a
    // test can hold (e.g. T22's idle exit).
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

/// Sends `action` to the root and returns where its reply will arrive.
fn queue(attached: &Attached, action: Action) -> tokio::sync::oneshot::Receiver<Reply> {
    let (reply, answered) = ReplySender::channel();
    let sent = attached.send(Command::Request {
        request_id: Uuid::new_v4(),
        session_id: attached.session_id(),
        reply,
        action,
    });
    assert!(sent.is_ok(), "the root's loop takes the request");
    answered
}

fn submission(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    }
}

pub(super) async fn submit(attached: &Attached, text: &str) -> Reply {
    queue(attached, submission(text)).await.unwrap()
}

/// A turn is out with the provider, or about to be.
fn working(session: &Session) -> bool {
    session.is_in_flight()
        || session.turns().iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Submitting)
        })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_root_is_resumed_by_a_second_client() {
    let f = Fixture::new(instant("first answer")).await;
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    assert!(matches!(
        submit(&first, "hello").await,
        Reply::Accepted { .. }
    ));
    until_session(&first, |session| answered(session, "first answer")).await;

    let second = f.open_root(OpenStart::Resume { id }).await;

    assert_eq!(second.session_id(), id);
    assert_eq!(f.roots(), [id], "one root serves both Clients");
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
    let first = f.open_root(OpenStart::New).await;
    submit(&first, "hello").await;
    until_session(&first, |session| answered(session, "answer")).await;
    // Continue reads the Session Store: wait until what the root committed is on disk.
    first.feed().attach(Some(0)).await.unwrap();

    let second = f.open_root(OpenStart::Continue).await;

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
    let client = f.open_root(OpenStart::New).await;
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
    let reopened = f.open_root(OpenStart::Resume { id }).await;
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
    let client = f.open_root(OpenStart::New).await;
    let id = client.session_id();
    submit(&client, "run it").await;
    until_session(&client, |session| !session.awaiting_approvals().is_empty()).await;
    assert_eq!(f.roots(), [id], "a Client waiting on the approval holds it");

    drop(client);

    eventually("the parked root stops", || f.roots().is_empty()).await;
    // The close left the turn open, so the next open is asked again.
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    let session = until_session(&reopened, |session| {
        !session.awaiting_approvals().is_empty()
    })
    .await;
    assert!(!session.last_turn_interrupted());
    drop(reopened);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_leaves_the_other_client_on_the_old_session() {
    let f = Fixture::new(Script::Text {
        text: "old turn done",
        delay: Duration::from_millis(500),
    })
    .await;
    let mut caller = f.open_root(OpenStart::New).await;
    let old = caller.session_id();
    submit(&caller, "work").await;
    until_session(&caller, working).await;
    let other = f.open_root(OpenStart::Resume { id: old }).await;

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
async fn clear_by_the_only_client_stops_the_old_roots_turn_and_child() {
    let f = Fixture::new(Script::BackgroundChild {
        child: Duration::from_secs(4),
        continuation: Duration::from_secs(4),
    })
    .await;
    let mut caller = f.open_root(OpenStart::New).await;
    let old = caller.session_id();
    submit(&caller, "delegate").await;
    // The root's own turn is streaming on while its child runs.
    until_session(&caller, |session| {
        spawned_child(session).is_some() && child_running(session)
    })
    .await;

    caller.start_new().await.unwrap();

    assert_ne!(caller.session_id(), old, "the caller has a fresh Session");
    eventually("the old root stops", || f.roots() == [caller.session_id()]).await;
    let reopened = f.open_root(OpenStart::Resume { id: old }).await;
    let session = snapshot(&reopened).await;
    assert!(
        !answered(&session, "root answer"),
        "the old turn did not run on: {:?}",
        session.turns()
    );
    assert!(session.last_turn_interrupted(), "the turn stopped");
    assert_eq!(
        session.continuation(),
        miso_core::types::Continuation::Stopped
    );
    assert!(!child_running(&session), "the child is not left running");
    drop((reopened, caller));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_that_cannot_open_a_fresh_root_leaves_the_client_on_the_old_one() {
    let f = Fixture::new(instant("still here")).await;
    let mut caller = f.open_root(OpenStart::New).await;
    let old = caller.session_id();
    // The fresh root starts in the launch directory, so removing it makes the open fail.
    std::fs::remove_dir_all(f.tmp.path().join("work")).unwrap();

    assert!(caller.start_new().await.is_err());

    assert_eq!(caller.session_id(), old, "the caller stays on its old root");
    assert_eq!(f.roots(), [old], "the old root is untouched");
    assert!(
        matches!(submit(&caller, "hello").await, Reply::Accepted { .. }),
        "the old root still takes commands"
    );
    drop(caller);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_during_close_waits_and_reopens() {
    let f = Fixture::new(instant("saved")).await;
    let first = f.open_root(OpenStart::New).await;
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
    let first = f.open_root(OpenStart::New).await;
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
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnChild(gate.clone())).await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "delegate").await;
    let session = until_session(&root, |session| spawned_child(session).is_some()).await;
    let child = spawned_child(&session).unwrap();
    let children = root.feed().children();

    let feed = children
        .get(child)
        .expect("the child's feed is handed out while it runs");
    assert_eq!(feed.attach(None).await.unwrap().session_id, child);
    assert!(children.get(Uuid::new_v4()).is_none());

    gate.open();
    eventually("the child ends", || children.get(child).is_none()).await;
    drop(root);
    f.settle().await;
}

/// The id of the child the root's `subagent` start call started.
fn spawned_child(session: &Session) -> Option<Uuid> {
    session.turns().iter().find_map(|turn| {
        turn.as_assistant()?
            .items()
            .iter()
            .find_map(|item| match &**item {
                miso_core::types::Item::Tool(tool) if tool.name() == "subagent" => {
                    let output: serde_json::Value =
                        serde_json::from_str(&tool.model_output()?).ok()?;
                    output["agent_id"].as_str()?.parse().ok()
                }
                _ => None,
            })
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_starts_the_fresh_session_in_the_sessions_origin() {
    let f = Fixture::new(instant("hi")).await;
    let (_repo, a, b) = miso_core::project::test_git::repo_with_worktree();
    let (a, b) = (a.canonicalize().unwrap(), b.canonicalize().unwrap());
    let env = || ClientEnv::from_vars([("SHELL", "/bin/sh")]);
    let first = f
        .registry
        .open(OpenStart::New, a.clone(), env())
        .await
        .unwrap();
    let id = first.session_id();
    // Joins the live root, whose context stays the one it started with.
    let mut from_b = f
        .registry
        .open(OpenStart::Resume { id }, b, env())
        .await
        .unwrap();

    from_b.start_new().await.unwrap();

    assert_ne!(from_b.session_id(), id);
    let origin = &from_b.context().origin;
    assert_eq!(origin.workspace_root(), a);
    assert_eq!(origin.launch_directory(), a);
    drop((first, from_b));
    f.settle().await;
}

/// Drops the only Client and waits for the root to stop, then reopens it from its log.
async fn reopened_after_the_last_client_leaves(f: &Fixture, root: Attached) -> Session {
    let id = root.session_id();
    drop(root);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.roots(), [id], "the work in flight holds the root live");
    eventually("the root stops", || f.roots().is_empty()).await;
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    let session = snapshot(&reopened).await;
    drop(reopened);
    session
}

/// The child's result was delivered, and the root answered it afterwards.
fn result_delivered_and_answered(session: &Session) -> bool {
    let turns = session.turns();
    turns
        .iter()
        .position(|turn| {
            matches!(
                &**turn,
                Turn::DelegatedResult(result)
                    if result.attribution().delivery == ResultDeliveryState::Accepted
            )
        })
        .is_some_and(|accepted| {
            turns.iter().skip(accepted + 1).any(|turn| {
                turn.as_assistant().is_some_and(|assistant| {
                    assistant.status() == TurnStatus::Finalized
                        && assistant.response_text().contains("root answer")
                })
            })
        })
}

fn child_running(session: &Session) -> bool {
    session
        .live()
        .children()
        .iter()
        .any(|(_, child)| child.delegation().is_some_and(|run| !run.is_settled()))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_client_leaving_while_a_child_runs_lets_the_root_answer_its_result() {
    let f = Fixture::new(Script::BackgroundChild {
        child: Duration::from_millis(1500),
        continuation: Duration::from_millis(300),
    })
    .await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "delegate").await;
    // The root has answered and sits idle while its child still runs.
    until_session(&root, |session| {
        answered(session, "root answer") && child_running(session)
    })
    .await;

    let session = reopened_after_the_last_client_leaves(&f, root).await;

    assert!(
        result_delivered_and_answered(&session),
        "the root answered the child's result: {:?}",
        session.turns()
    );
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_root_whose_child_finishes_with_no_client_stops() {
    let f = Fixture::new(Script::ParkedWithChild {
        child: Duration::from_millis(800),
    })
    .await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    submit(&root, "delegate").await;
    until_session(&root, |session| {
        child_running(session) && !session.awaiting_approvals().is_empty()
    })
    .await;

    drop(root);

    eventually("the parked root stops", || f.roots().is_empty()).await;
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    let session = snapshot(&reopened).await;
    drop(reopened);
    assert!(
        session
            .turns()
            .iter()
            .any(|turn| matches!(&**turn, Turn::DelegatedResult(_))),
        "the child's result is in the log: {:?}",
        session.turns()
    );
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_arriving_while_the_root_streams_after_its_last_client_left_is_answered() {
    let f = Fixture::new(Script::BackgroundChild {
        child: Duration::from_millis(500),
        continuation: Duration::from_millis(1500),
    })
    .await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "delegate").await;
    // The child is spawned and the root's own turn is streaming on.
    until_session(&root, |session| spawned_child(session).is_some()).await;

    let session = reopened_after_the_last_client_leaves(&f, root).await;

    assert!(
        result_delivered_and_answered(&session),
        "the root answered the child's result: {:?}",
        session.turns()
    );
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_tool_keeps_a_root_with_no_client_live_until_it_finishes() {
    let f = Fixture::new(Script::HeldShell).await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    submit(&root, "run it").await;
    let parked = until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;
    let approved = queue(
        &root,
        Action::ToolApproval {
            tool_item_id: parked.awaiting_approvals()[0].id(),
            decision: Decision::Approve { note: None },
        },
    )
    .await
    .unwrap();
    assert!(matches!(approved, Reply::Accepted { .. }), "{approved:?}");
    until_session(&root, |session| !session.live().tool_progress().is_empty()).await;

    drop(root);

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.roots(), [id], "the running tool holds the root");
    std::fs::write(f.launch().join("release"), "").unwrap();
    eventually("the root stops", || f.roots().is_empty()).await;
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    assert!(
        answered(&snapshot(&reopened).await, "done"),
        "the turn ran on after the tool ended"
    );
    drop(reopened);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_queued_as_the_last_client_leaves_is_served() {
    let f = Fixture::new(instant("served")).await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    let reply = queue(&root, submission("hello"));

    drop(root);

    let reply = reply.await.expect("the request is answered, not dropped");
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    eventually("the root stops", || f.roots().is_empty()).await;
    let reopened = f.open_root(OpenStart::Resume { id }).await;
    assert!(
        answered(&snapshot(&reopened).await, "served"),
        "the turn the request began ran to its end"
    );
    drop(reopened);
    f.settle().await;
}

/// Saves `change` to the Saved Defaults through the config owner, as a root's save would.
fn save_defaults(f: &Fixture, key: SettingKey, change: impl FnOnce(&mut SavedDefaults)) {
    let owner = f.registry.0.host.config_owner().clone();
    let mut saved = (*owner.follow().current().saved).clone();
    change(&mut saved);
    owner.save(key, |_, _| Ok(saved));
}

fn o3_mini() -> ModelId {
    "openai/o3-mini".parse().unwrap()
}

#[tokio::test]
async fn a_save_through_the_config_owner_reaches_the_next_new_root() {
    let f = Fixture::new(instant("ok")).await;
    save_defaults(&f, SettingKey::Mode, |saved| saved.mode = "plan".into());
    save_defaults(&f, SettingKey::Model, |saved| saved.model = o3_mini());
    save_defaults(&f, SettingKey::ReasoningEffort, |saved| {
        saved.reasoning_effort = Some(Effort::High);
    });

    let attached = f.open_root(OpenStart::New).await;

    let session = until_session(&attached, |session| session.live().mode() == "plan").await;
    assert_eq!(session.settings().model, o3_mini());
    assert_eq!(session.settings().reasoning_effort, Some(Effort::High));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_concurrency_limit_caps_the_next_new_roots_children() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::SpawnTwo(gate.clone())).await;
    save_defaults(&f, SettingKey::MaxConcurrentAgents, |saved| {
        saved.max_concurrent_agents = std::num::NonZeroUsize::MIN;
    });
    let attached = f.open_root(OpenStart::New).await;

    submit(&attached, "go").await;

    let session = until_session(&attached, |session| {
        let outputs = spawn_outputs(session);
        outputs.len() == 2 && outputs.iter().all(Option::is_some)
    })
    .await;
    // The two calls run together, so which one wins the single slot is not fixed.
    let outputs: Vec<String> = spawn_outputs(&session).into_iter().flatten().collect();
    let started = outputs
        .iter()
        .filter(|out| out.contains("agent_id"))
        .count();
    let refused = outputs
        .iter()
        .filter(|out| out.contains("agents.max_concurrent"))
        .count();
    assert_eq!((started, refused), (1, 1), "{outputs:?}");
    gate.open();
    drop(attached);
    f.settle().await;
}

/// The model output of each `subagent` start call, in order.
fn spawn_outputs(session: &Session) -> Vec<Option<String>> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .filter_map(|item| match &**item {
            miso_core::types::Item::Tool(tool) if tool.name() == "subagent" => {
                Some(tool.model_output())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn clear_starts_the_fresh_root_from_the_current_saved_defaults() {
    let f = Fixture::new(instant("ok")).await;
    let mut attached = f.open_root(OpenStart::New).await;
    save_defaults(&f, SettingKey::Mode, |saved| saved.mode = "plan".into());
    save_defaults(&f, SettingKey::Model, |saved| saved.model = o3_mini());

    attached.start_new().await.unwrap();

    let session = until_session(&attached, |session| session.live().mode() == "plan").await;
    assert_eq!(session.settings().model, o3_mini());
}

#[tokio::test]
async fn an_env_lock_still_wins_over_a_saved_value_for_a_new_root() {
    let locks = BTreeMap::from([
        (
            SettingKey::Model,
            EnvLock {
                var: "MISO_MODEL",
                value: "openai/gpt-5".into(),
            },
        ),
        (
            SettingKey::ReasoningEffort,
            EnvLock {
                var: "MISO_REASONING_EFFORT",
                value: "low".into(),
            },
        ),
    ]);
    let f = Fixture::with_env_locks(instant("ok"), locks).await;
    save_defaults(&f, SettingKey::Model, |saved| saved.model = o3_mini());
    save_defaults(&f, SettingKey::ReasoningEffort, |saved| {
        saved.reasoning_effort = Some(Effort::High);
    });
    save_defaults(&f, SettingKey::Mode, |saved| saved.mode = "plan".into());

    let attached = f.open_root(OpenStart::New).await;

    let session = until_session(&attached, |session| session.live().mode() == "plan").await;
    assert_eq!(session.settings().model, "openai/gpt-5".parse().unwrap());
    assert_eq!(session.settings().reasoning_effort, Some(Effort::Low));
}

fn openrouter_model() -> ModelId {
    "openrouter/z-ai/glm-5.3-flash".parse().unwrap()
}

fn openai_model() -> ModelId {
    "openai/gpt-5".parse().unwrap()
}

fn set_model(attached: &Attached, model: ModelId) -> tokio::sync::oneshot::Receiver<Reply> {
    queue(attached, Action::SetModel(model))
}

/// Waits until the root publishes an error other than `shown`: the failure of the call that
/// followed, after which the loop is idle again.
async fn until_next_error(attached: &Attached, shown: &Arc<AgentError>) -> Session {
    until_session(attached, |session| {
        session
            .live()
            .error()
            .is_some_and(|error| !Arc::ptr_eq(error, shown))
    })
    .await
}

/// Waits until the root has logged past line `seq` and is idle again: the call a Resumed Session starts at once for
/// its Ready message has failed and written its lines. Waiting on a changed error instead races
/// the call, which may fail before the Client first looks.
async fn until_logged_past(attached: &Attached, seq: u64) -> Session {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Start::Snapshot { seq: now, session } =
                attached.feed().attach(None).await.unwrap().start
                && now > seq
                && !working(&session)
            {
                return *session;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the root logs the failed call")
}

/// A stored Session on OpenRouter, whose first message could not be sent (no credential), left
/// with its text kept, and the last line its log holds. The saved default is back on OpenAI
/// afterwards, so only the stored model can name OpenRouter.
async fn stored_on_openrouter_without_a_credential(f: &Fixture) -> (Uuid, u64) {
    save_defaults(f, SettingKey::Model, |saved| {
        saved.model = openrouter_model()
    });
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    let shown = snapshot(&first).await.live().error().unwrap().clone();
    assert!(matches!(
        submit(&first, "hello").await,
        Reply::Accepted { .. }
    ));
    until_next_error(&first, &shown).await;
    let logged = match first.feed().attach(None).await.unwrap().start {
        Start::Snapshot { seq, .. } => seq,
        Start::Events(_) => unreachable!("a feed attached with no seq starts from a snapshot"),
    };
    drop(first);
    eventually("the root stops", || f.roots().is_empty()).await;
    save_defaults(f, SettingKey::Model, |saved| saved.model = openai_model());
    (id, logged)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_provider_has_no_credential_opens_and_can_switch_provider() {
    let f = Fixture::new(instant("answer")).await;
    let (id, logged) = stored_on_openrouter_without_a_credential(&f).await;

    let resumed = f.open_root(OpenStart::Resume { id }).await;

    // The message was Ready, so the call started at once and failed the same way.
    let session = until_logged_past(&resumed, logged).await;
    let shown = session.live().error().unwrap().to_string();
    assert!(shown.contains("miso auth openrouter"), "{shown}");
    assert!(
        !shown.contains(&f.tmp.path().display().to_string()),
        "the fix names a command, never the auth store path: {shown}"
    );
    assert_eq!(session.settings().model, openrouter_model());
    let message = session.turns()[0].as_user().expect("the message is kept");
    assert_eq!(message.status(), UserTurnStatus::Ready);
    assert!(
        f.model.received_requests().await.unwrap().is_empty(),
        "no call reached a model"
    );

    // A pick on the same provider still needs the credential, so it changes nothing.
    let refused = set_model(&resumed, "openrouter/z-ai/glm-5.2".parse().unwrap())
        .await
        .unwrap();
    assert!(matches!(refused, Reply::Rejected { .. }), "{refused:?}");
    assert_eq!(
        snapshot(&resumed).await.settings().model,
        openrouter_model()
    );

    // Another provider replaces it, and the Session answers from there.
    let switched = set_model(&resumed, openai_model()).await.unwrap();
    assert!(matches!(switched, Reply::Accepted { .. }), "{switched:?}");
    assert!(matches!(
        submit(&resumed, "again").await,
        Reply::Accepted { .. }
    ));
    let session = until_session(&resumed, |session| answered(session, "answer")).await;
    assert_eq!(session.settings().model, openai_model());
    drop(resumed);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_made_after_the_open_is_picked_up_by_the_next_pick() {
    let f = Fixture::new(instant("answer")).await;
    let (id, logged) = stored_on_openrouter_without_a_credential(&f).await;
    let resumed = f.open_root(OpenStart::Resume { id }).await;
    until_logged_past(&resumed, logged).await;
    let mut store = AuthStore::default();
    store.insert(
        OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: SecretValue::from("sk-or-test"),
        },
    );
    store.write_to(f.tmp.path().join("auth.json")).unwrap();

    let picked = set_model(&resumed, "openrouter/z-ai/glm-5.2".parse().unwrap())
        .await
        .unwrap();

    assert!(matches!(picked, Reply::Accepted { .. }), "{picked:?}");
    drop(resumed);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_empty_opens_of_one_id_join_one_root() {
    let f = Fixture::new(instant("answer")).await;
    let id = Uuid::new_v4();

    let (first, second) = {
        let open = || f.try_open(OpenStart::Empty { id });
        let (first, second) = tokio::join!(open(), open());
        (first.unwrap(), second.unwrap())
    };

    assert_eq!((first.session_id(), second.session_id()), (id, id));
    assert_eq!(f.roots(), [id]);
    drop((first, second));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_open_of_a_stored_session_resumes_it() {
    let f = Fixture::new(instant("answer")).await;
    let root = f.open_root(OpenStart::New).await;
    let id = root.session_id();
    assert!(matches!(submit(&root, "hi").await, Reply::Accepted { .. }));
    until_session(&root, |session| session.turns().len() == 2).await;
    drop(root);
    eventually("the root to close", || f.roots().is_empty()).await;

    let reopened = f.open_root(OpenStart::Empty { id }).await;

    assert_eq!(snapshot(&reopened).await.turns().len(), 2);
    drop(reopened);
    f.settle().await;
}
