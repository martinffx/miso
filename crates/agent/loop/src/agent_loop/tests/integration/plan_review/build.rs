//! A Session built from an approved plan: what it is handed, and what it does with it.
use super::*;
use crate::command::{BuildStart, Command};
use crate::fake_providers::FakeProviders;
use miso_core::config::{ConfigState, ModelNames, ProviderTable, ToolLimits};
use miso_core::credentials::CredentialStatus;
use miso_core::provider::types::{ProviderError, ProviderEvent, StopReason};
use miso_core::shell_permissions::{DefaultRules, ShellPermissions, ShellRules, Verdict};
use miso_core::types::{LiveChange, Session, Turn, TurnStatus, UserTurnStatus};
use miso_core::workspace_scope::WorkspaceScope;
use miso_session::StartupSessionMode;
use std::sync::Arc;

fn plan() -> ApprovedPlan {
    ApprovedPlan {
        path: "/plans/draft.md".into(),
        markdown: "# Plan".into(),
        note: Some(note("small steps")),
    }
}

/// An empty production root, as the Daemon starts one, with `saved_auto` as its Saved Default.
struct Destination {
    dir: tempfile::TempDir,
    commands: RootCommands,
    observations: ProviderObservations,
    rules: ShellPermissions,
    handle: tokio::task::JoinHandle<Result<(), miso_core::protocol::AgentError>>,
}

impl Destination {
    fn new(saved_auto: bool, decision_model: CredentialStatus, scripts: Vec<StreamScript>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (mut live, _) = start_runtime(store_at(dir.path()), StartupSessionMode::New);
        let config_path = dir.path().join("miso.toml");
        std::fs::write(&config_path, "").unwrap();
        let mut state = ConfigState::for_test(Default::default(), &config_path);
        let saved = Arc::make_mut(&mut state.saved);
        saved.decision_model = Some(saved.model.clone());
        saved.auto_approval = saved_auto;
        let owner = crate::config_owner::ConfigOwner::new(
            state.clone(),
            ProviderTable::built_in(),
            ModelNames::default(),
        );
        let available = matches!(decision_model, CredentialStatus::Available);
        live.change(|draft| {
            draft.emit(LiveChange::Config(Arc::new(state)));
            draft
                .apply_decider(|s| s.set_auto_approval(saved_auto && available))
                .unwrap();
        });
        let (commands, rx) = root_channel(live.session().id());
        let observations = ProviderObservations::default();
        let provider = ScriptedProvider::new(scripts, observations.clone());
        let mut config = workspace_config(
            rx,
            provider,
            live,
            dir.path().to_owned(),
            ToolLimits::default(),
        );
        config.wiring.config = Some(owner.follow());
        config.prompt_modes = mode_registry();
        let (rules, writer) = ShellPermissions::new(
            ShellRules::default(),
            ShellRules::default(),
            WorkspaceScope::new(dir.path().to_owned()),
        );
        let providers = FakeProviders::shared(
            |_| Box::pin(std::future::pending()),
            Vec::new,
            move |_| decision_model.clone(),
        );
        let handle = tokio::spawn(crate::agent_task_with_subagents(
            config,
            providers,
            Arc::default(),
            1,
            rules.clone(),
            writer,
        ));
        Self {
            dir,
            commands,
            observations,
            rules,
            handle,
        }
    }

    async fn start(&self, yolo: bool, auto_approval: bool) -> Reply {
        let (reply, result) = miso_core::protocol::ReplySender::channel();
        self.commands
            .send_command(Command::StartPlan {
                start: Box::new(BuildStart {
                    plan: plan(),
                    yolo,
                    auto_approval,
                }),
                reply,
            })
            .unwrap();
        result.await.unwrap()
    }

    /// The settings the shell tool would judge the first call under: Yolo refuses what an
    /// unreadable command would otherwise prompt for.
    fn shell_refuses(&self) -> bool {
        matches!(
            self.rules.evaluate("echo $(date)", DefaultRules::Apply),
            Verdict::Refused(_)
        )
    }

    async fn stop(self) {
        drop(self.commands);
        self.handle.await.unwrap().unwrap();
    }
}

fn done() -> StreamScript {
    StreamScript::Finite(vec![ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }])
}

#[tokio::test]
async fn a_build_applies_the_carried_settings_and_saves_nothing() {
    // The Saved Default is the opposite of what is carried, both ways.
    for on in [true, false] {
        let run = Destination::new(!on, CredentialStatus::Available, vec![done()]);
        assert!(matches!(run.start(on, on).await, Reply::Accepted { .. }));
        wait_for_prompt_count(&run.observations, 1).await;
        let after = attached_now();
        assert_eq!((after.yolo(), after.auto_approval()), (on, on));
        assert_eq!(run.shell_refuses(), on);
        assert_eq!(after.live().error(), None);
        let user = after.turns()[0].as_user().unwrap();
        assert_eq!(user.items()[0].plan(), Some(&plan()));
        assert_eq!(user.text(), plan().instruction());
        assert_eq!(
            std::fs::read_to_string(run.dir.path().join("miso.toml")).unwrap(),
            ""
        );
        run.stop().await;
    }
}

#[tokio::test]
async fn auto_approval_that_cannot_run_stays_off_says_why_and_the_build_starts() {
    let missing = CredentialStatus::Missing {
        hint: "set the decision model key".into(),
    };
    let run = Destination::new(false, missing, vec![done()]);
    let reply = run.start(false, true).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    wait_for_prompt_count(&run.observations, 1).await;
    let after = attached_now();
    assert!(!after.auto_approval());
    let error = after.live().error().expect("the reason").to_string();
    assert!(
        error.contains("auto_approval disabled: set the decision model key"),
        "{error}"
    );
    run.stop().await;
}

#[tokio::test]
async fn a_cancel_before_the_first_event_keeps_the_plan_for_the_follow_up() {
    let run = Destination::new(
        false,
        CredentialStatus::Available,
        vec![StreamScript::Hanging(Vec::new()), done()],
    );
    run.start(false, false).await;
    wait_for_prompt_count(&run.observations, 1).await;
    let turn_id = attached_now().turns()[0].id();
    run.commands
        .request(Action::Cancel { turn_id })
        .await
        .unwrap();
    let cancelled: Session = attached_now();
    assert_eq!(
        cancelled.turns()[0].as_user().map(|user| user.status()),
        Some(UserTurnStatus::Recorded)
    );
    assert!(cancelled.pending_restorations().is_empty());
    assert_eq!(run.observations.prompts.lock().unwrap().len(), 1);

    run.commands
        .request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "carry on".into(),
        })
        .await
        .unwrap();
    wait_for_prompt_count(&run.observations, 2).await;
    let prompts = run.observations.prompts.lock().unwrap().clone();
    let users: Vec<&str> = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::User { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, [plan().instruction().as_str(), "carry on"]);
    run.stop().await;
}

/// What the model was sent as the user's words in call `index`.
fn user_contents(observations: &ProviderObservations, index: usize) -> Vec<String> {
    observations.prompts.lock().unwrap()[index]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::User { content } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

/// How the build's first call ends without reaching the model.
#[derive(Debug, Clone, Copy)]
enum Unsent {
    Cancel,
    FailedCall,
}

impl Unsent {
    fn script(self) -> StreamScript {
        match self {
            Self::Cancel => StreamScript::Hanging(Vec::new()),
            Self::FailedCall => StreamScript::Finite(vec![ProviderEvent::Error(
                ProviderError::Internal("boom".into()),
            )]),
        }
    }

    /// Hands `run` the plan and returns once its first call has ended this way.
    async fn build(self, run: &Destination) {
        run.start(false, false).await;
        wait_for_prompt_count(&run.observations, 1).await;
        if let Self::Cancel = self {
            let turn_id = attached_now().turns()[0].id();
            run.commands
                .request(Action::Cancel { turn_id })
                .await
                .unwrap();
        }
        wait_for_published(2_000, |session| {
            session.turns()[0]
                .as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Recorded)
        })
        .await;
    }
}

async fn submit(run: &Destination, text: &str) {
    run.commands
        .request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_shell_call_never_sends_a_plan_that_did_not_reach_the_model() {
    for how in [Unsent::Cancel, Unsent::FailedCall] {
        a_shell_call_leaves_the_plan_waiting(how).await;
    }
}

async fn a_shell_call_leaves_the_plan_waiting(how: Unsent) {
    let read = StreamScript::Finite(vec![
        ProviderEvent::ToolCallStarted {
            item_id: "read-item".into(),
            call_id: "read-call".into(),
            name: "read".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "read-item".into(),
            arguments: r#"{"path":"miso.toml"}"#.into(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]);
    let run = Destination::new(
        false,
        CredentialStatus::Available,
        vec![how.script(), read, done(), done()],
    );
    how.build(&run).await;

    run.commands
        .request(Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "echo hello".into(),
        })
        .await
        .unwrap();
    // The shell call's answer and the continuation after its tool call.
    wait_for_prompt_count(&run.observations, 3).await;
    for index in [1, 2] {
        assert_eq!(user_contents(&run.observations, index), [""; 0]);
    }
    let answered = wait_for_published(2_000, |session| {
        session.turns().last().is_some_and(|turn| {
            matches!(&**turn, Turn::Assistant(turn) if turn.status() == TurnStatus::Finalized)
        })
    })
    .await;
    let assistants = answered
        .turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::Assistant(_)))
        .count();
    assert_eq!(
        assistants, 1,
        "{how:?}: the plan ended the shell answer's turn"
    );
    assert_eq!(
        answered.turns()[0].as_user().map(|user| user.status()),
        Some(UserTurnStatus::Recorded)
    );

    run.commands
        .request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "carry on".into(),
        })
        .await
        .unwrap();
    wait_for_prompt_count(&run.observations, 4).await;
    assert_eq!(
        user_contents(&run.observations, 3),
        [plan().instruction().as_str(), "carry on"]
    );
    run.stop().await;
}

#[tokio::test]
async fn a_cancelled_shell_call_after_a_failed_first_call_starts_no_build() {
    let run = Destination::new(
        false,
        CredentialStatus::Available,
        vec![Unsent::FailedCall.script(), done()],
    );
    Unsent::FailedCall.build(&run).await;

    run.commands
        .request(Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "sleep 30".into(),
        })
        .await
        .unwrap();
    let running = wait_for_published(2_000, |session| {
        session.turns().last().is_some_and(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Materializing)
        })
    })
    .await;
    let turn_id = running.turns().last().unwrap().id();
    run.commands
        .request(Action::Cancel { turn_id })
        .await
        .unwrap();

    submit(&run, "carry on").await;
    wait_for_prompt_count(&run.observations, 2).await;
    assert_eq!(
        user_contents(&run.observations, 1),
        [plan().instruction().as_str(), "carry on"]
    );
    run.stop().await;
}

#[tokio::test]
async fn a_message_with_a_file_reference_takes_the_waiting_plan_with_it() {
    let run = Destination::new(
        false,
        CredentialStatus::Available,
        vec![Unsent::FailedCall.script(), done()],
    );
    Unsent::FailedCall.build(&run).await;

    submit(&run, "read @miso.toml").await;
    wait_for_prompt_count(&run.observations, 2).await;
    wait_for_published(2_000, |session| {
        session.turns().last().is_some_and(|turn| {
            matches!(&**turn, Turn::Assistant(turn) if turn.status() == TurnStatus::Finalized)
        })
    })
    .await;

    assert_eq!(run.observations.prompts.lock().unwrap().len(), 2);
    assert_eq!(
        user_contents(&run.observations, 1),
        [plan().instruction().as_str(), "read @miso.toml"]
    );
    run.stop().await;
}

#[tokio::test]
async fn a_build_stopped_with_its_first_call_opening_waits_for_the_next_message_on_resume() {
    let run = Destination::new(
        false,
        CredentialStatus::Available,
        vec![StreamScript::Hanging(Vec::new())],
    );
    run.start(false, false).await;
    wait_for_prompt_count(&run.observations, 1).await;
    let id = attached_now().id();
    let Destination {
        dir,
        commands,
        handle,
        ..
    } = run;
    drop(commands);
    handle.await.unwrap().unwrap();

    let resumed = ShellTestAgent::start(
        &store_at(dir.path()),
        dir.path(),
        StartupSessionMode::Resume(id),
        vec![done()],
    );
    resumed
        .commands
        .request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "carry on".into(),
        })
        .await
        .unwrap();
    wait_for_prompt_count(&resumed.observations, 1).await;
    assert_eq!(
        user_contents(&resumed.observations, 0),
        [plan().instruction().as_str(), "carry on"]
    );
    resumed.shutdown().await;
}

#[tokio::test]
async fn a_message_queued_during_the_review_follows_the_approval_into_code_mode() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review_id = session.plan_review().unwrap().review_id;
    commands
        .request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "also add docs".into(),
        })
        .await
        .unwrap();

    let decision = decide(session.id(), review_id, approve(BuildContext::Keep));
    let reply = commands.request(decision).await.unwrap();
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    wait_for_prompt_count(&observations, 2).await;

    let prompt = observations.prompts.lock().unwrap()[1].clone();
    let position = |wanted: &dyn Fn(&PromptTurn) -> bool| prompt.iter().position(wanted);
    let plan = position(&|turn| {
        matches!(turn, PromptTurn::ToolOutput { output, .. }
            if output.starts_with("Implement the approved plan"))
    });
    let message = position(
        &|turn| matches!(turn, PromptTurn::User { content } if content == "also add docs"),
    );
    assert!(plan.is_some() && plan < message, "{prompt:?}");
    assert_eq!(
        observations.system_contexts.lock().unwrap()[1],
        "code system\n"
    );
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_clean_context_approval_hands_over_the_plan_and_both_settings() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations: _,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    let handed = async |text| {
        let (result, mut approved) = build_fresh(&commands, session.id(), review.review_id, text);
        let (start, confirm) = approved.recv().await.unwrap();
        // A refused start leaves the review waiting for the next approval.
        confirm.send(Reply::Failed {
            message: "not now".into(),
        });
        assert!(matches!(result.await.unwrap(), Reply::Failed { .. }));
        *start
    };

    let on = handed(Some("small steps")).await;
    assert_eq!(
        on.plan,
        ApprovedPlan {
            path: review.path.clone(),
            markdown: "second".into(),
            note: Some(note("small steps")),
        }
    );
    assert_eq!((on.yolo, on.auto_approval), (true, true));

    for action in [Action::SetYolo(false), Action::SetAutoApproval(false)] {
        let reply = commands.request(action).await.unwrap();
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    }
    let off = handed(None).await;
    assert_eq!((off.yolo, off.auto_approval), (false, false));

    let kept = attached_now();
    assert_eq!(kept.plan_review(), Some(review));
    assert_eq!(kept.active_plan(), session.active_plan());
    drop(commands);
    handle.await.unwrap().unwrap();
}

mod restart;
