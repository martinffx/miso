use super::common::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::projection::PromptTurn;
use crate::agent::protocol::Action;
use crate::agent::types::{ToolItemStatus, Turn, TurnStatus};
use crate::config::ToolLimits;
use crate::provider::types::{ProviderEvent, StopReason};
use sha2::Digest;
use std::path::Path;
use std::sync::Arc;
use std::{fs, path::PathBuf};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn file_reference_snapshots_deduplicate_and_replay_after_source_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    fs::write(workspace.path().join("context.txt"), "original").unwrap();
    fs::write(workspace.path().join("space name.txt"), "quoted").unwrap();
    std::os::unix::fs::symlink("context.txt", workspace.path().join("alias.txt")).unwrap();
    let agent = ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);
    let texts = [
        "typed @context.txt pasted @./context.txt picker @\"space name.txt\" alias @alias.txt",
        "unchanged @context.txt",
        "changed @context.txt",
        "reverted @context.txt",
    ];
    let mut session_id = Uuid::nil();
    for (index, text) in texts.into_iter().enumerate() {
        match index {
            2 => fs::write(workspace.path().join("context.txt"), "changed").unwrap(),
            // Reverting to an earlier content must re-emit a snapshot: the
            // dedupe is against the latest snapshot per path, not "ever seen".
            3 => fs::write(workspace.path().join("context.txt"), "original").unwrap(),
            _ => {}
        }
        let sent = agent.commands.request(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        });
        wait_for_submission_accepted(sent).await;
        let snapshot = wait_for_snapshot(2000, |session| {
            session
                .turns()
                .get(index * 2 + 1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        session_id = snapshot.id();
        let Turn::User(user) = &*snapshot.turns()[index * 2] else {
            panic!("expected user")
        };
        assert_eq!(user.text(), text);
        assert_eq!(user.tool_items().len(), if index == 0 { 3 } else { 1 });
        // The first materialized reference is always `context.txt`; its captured
        // hash must round-trip the exact bytes read at that point (folded in from
        // the former loop_task.rs private-helper test `file_hashes_round_trip_*`).
        let expected_content = if index == 2 { "changed" } else { "original" };
        assert_eq!(
            user.tool_items()[0]
                .result()
                .unwrap()
                .output()
                .unwrap()
                .source_sha256,
            Some(format!(
                "{:x}",
                sha2::Sha256::digest(expected_content.as_bytes())
            ))
        );
        let prompts = agent.observations.prompts.lock().unwrap();
        let prompt = &prompts[index];
        let pairs = prompt
            .windows(2)
            .filter_map(|pair| match pair {
                [
                    PromptTurn::ToolCall {
                        call_id, arguments, ..
                    },
                    PromptTurn::ToolOutput {
                        call_id: output_id,
                        output,
                    },
                ] => {
                    assert_eq!(call_id, output_id);
                    Some((
                        serde_json::from_str::<serde_json::Value>(arguments).unwrap()["path"]
                            .as_str()
                            .unwrap()
                            .to_owned(),
                        output.clone(),
                    ))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut expected = vec![
            ("context.txt".into(), "1: original".into()),
            ("space name.txt".into(), "1: quoted".into()),
            ("alias.txt".into(), "1: original".into()),
        ];
        if index >= 2 {
            expected.push(("context.txt".into(), "1: changed".into()));
        }
        if index == 3 {
            expected.push(("context.txt".into(), "1: original".into()));
        }
        assert_eq!(pairs, expected);
    }
    let previous = agent
        .observations
        .prompts
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    agent.shutdown().await;
    fs::remove_file(workspace.path().join("context.txt")).unwrap();
    fs::remove_file(workspace.path().join("space name.txt")).unwrap();
    flush_store(&store).await;
    let resumed = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::Resume(session_id),
        vec![],
    );
    resumed
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "repeat the stored context".into(),
        })
        .unwrap();
    wait_for_prompt_count(&resumed.observations, 1).await;
    let replay = resumed.observations.prompts.lock().unwrap()[0].clone();
    assert_eq!(&replay[..previous.len()], previous.as_slice());
    assert!(
        matches!(replay.last(), Some(PromptTurn::User { content }) if content == "repeat the stored context")
    );
    resumed.shutdown().await;
}

#[tokio::test]
async fn file_reference_rejection_restores_whole_input_without_partial_provider_context() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    fs::write(workspace.path().join("valid.txt"), "must not leak").unwrap();
    let agent = ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);
    let text = "keep my text @valid.txt and @missing.txt";
    let sent = agent.commands.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    });
    wait_for_submission_accepted(sent).await;
    let restored =
        wait_for_published(2000, |session| !session.pending_restorations().is_empty()).await;
    assert_eq!(restored.pending_restorations().len(), 1);
    assert_eq!(restored.pending_restorations()[0].items, vec![text]);
    assert_eq!(restored.live().preparation_failures().len(), 1);
    let published = agent.view.observe();
    assert!(published.turns().is_empty());
    assert_eq!(published.pending_restorations().len(), 1);
    acknowledge_restorations_and_assert_no_empty_root(&agent.commands, &restored, &store).await;
    assert!(agent.observations.prompts.lock().unwrap().is_empty());
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "ordinary follow-up".into(),
        })
        .unwrap();
    wait_for_prompt_count(&agent.observations, 1).await;
    assert_eq!(
        agent.observations.prompts.lock().unwrap()[0],
        vec![PromptTurn::User {
            content: "ordinary follow-up".into()
        }]
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn a_rejected_preparation_is_tagged_with_its_submission_and_a_repeat_gets_a_new_tag() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);

    let mut tags = Vec::new();
    for _ in 0..2 {
        let submission_id = Uuid::new_v4();
        let sent = agent.commands.request(Action::SubmitComposer {
            submission_id,
            text: "see @missing.txt".into(),
        });
        wait_for_submission_accepted(sent).await;
        let restored = wait_for_published(2000, |session| {
            session.live().preparation_submission() == Some(submission_id)
        })
        .await;
        assert_eq!(restored.live().preparation_failures().len(), 1);
        tags.push(submission_id);
        acknowledge_restorations_and_assert_no_empty_root(&agent.commands, &restored, &store).await;
    }

    assert_ne!(tags[0], tags[1]);
    agent.shutdown().await;
}

fn write_review_skill(workspace: &Path, flags: &str, body: &str) -> PathBuf {
    let package = workspace.join(".agents/skills/review");
    fs::create_dir_all(&package).unwrap();
    let path = package.join("SKILL.md");
    fs::write(
        &path,
        format!("---\nname: review\ndescription: Review code\n{flags}---\n{body}"),
    )
    .unwrap();
    path
}

fn review_text(arguments: &str) -> String {
    format!("/review {arguments}")
}

fn model_skill_call(arguments: &str) -> StreamScript {
    StreamScript::Finite(vec![
        ProviderEvent::ToolCallStarted {
            item_id: "skill_item".into(),
            call_id: "skill_call".into(),
            name: "skill".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "skill_item".into(),
            arguments: serde_json::json!({"name":"review", "arguments":arguments}).to_string(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ])
}

#[tokio::test]
async fn skill_loads_deduplicate_across_origins_and_replay_after_package_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let source = write_review_skill(workspace.path(), "", "UNIQUE BODY A");
    fs::write(workspace.path().join("context.txt"), "file context").unwrap();
    let limits = ToolLimits::default();
    let catalog = Arc::new(crate::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![model_skill_call("model arguments")],
        limits,
        catalog,
    );
    let mut session_id = Uuid::nil();
    for (index, body) in [
        "UNIQUE BODY A",
        "UNIQUE BODY A",
        "UNIQUE BODY B",
        "UNIQUE BODY A",
    ]
    .into_iter()
    .enumerate()
    {
        write_review_skill(workspace.path(), "", body);
        let arguments = format!("request {index} @context.txt");
        agent
            .commands
            .send(Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: review_text(&arguments),
            })
            .unwrap();
        let snapshot = wait_for_snapshot(5000, |s| {
            s.turns()
                .get(index * 2 + 1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        session_id = snapshot.id();
        flush_store(&store).await;
        let stored = store.read(session_id).unwrap().session;
        let Turn::User(user) = &*stored.turns()[index * 2] else {
            panic!("expected user turn")
        };
        assert_eq!(user.text(), format!("/review {arguments}"));
        assert_eq!(
            user.tool_items()
                .iter()
                .map(|t| t.name())
                .collect::<Vec<_>>(),
            ["skill", "read"]
        );
        let result = user.tool_items()[0].result().unwrap().output().unwrap();
        assert_eq!(result.text, body);
        assert_eq!(result.data.as_ref().unwrap()["arguments"], arguments);
        assert_eq!(
            result.data.as_ref().unwrap()["base_directory"],
            source
                .parent()
                .unwrap()
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
        );
    }
    flush_store(&store).await;
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        provider_tool_items(&stored.turns()[1])[0]
            .result()
            .unwrap()
            .output()
            .unwrap()
            .text,
        "UNIQUE BODY A"
    );
    let previous = agent
        .observations
        .prompts
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    let outputs: Vec<_> = previous
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("UNIQUE BODY A"))
            .count(),
        2
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("UNIQUE BODY B"))
            .count(),
        1
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("previously loaded instructions"))
            .count(),
        2
    );
    assert!(outputs.iter().any(|o| o.contains("model arguments")));
    let initial = agent.observations.prompts.lock().unwrap()[0].clone();
    assert!(initial.iter().any(
        |t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("UNIQUE BODY A"))
    ));
    assert!(initial.iter().any(
        |t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("file context"))
    ));
    agent.shutdown().await;
    fs::remove_file(source).unwrap();
    fs::remove_file(workspace.path().join("context.txt")).unwrap();
    flush_store(&store).await;
    let resumed = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::Resume(session_id),
        vec![],
    );
    let turns_before = resumed.view.observe().turns().len();
    resumed
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Use stored instructions".into(),
        })
        .unwrap();
    wait_for_snapshot(5000, |s| {
        s.turns().len() > turns_before
            && s.turns()
                .back()
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
    })
    .await;
    let replay = resumed.observations.prompts.lock().unwrap()[0].clone();
    assert_eq!(&replay[..previous.len()], previous.as_slice());
    assert!(
        matches!(replay.last(), Some(PromptTurn::User { content }) if content == "Use stored instructions")
    );
    resumed.shutdown().await;
}

#[tokio::test]
async fn skill_model_disabled_returns_a_durable_tool_error_and_continues() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    write_review_skill(
        workspace.path(),
        "disable-model-invocation: true\n",
        "PRIVATE BODY",
    );
    let limits = ToolLimits::default();
    let catalog = Arc::new(crate::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![model_skill_call("attempt")],
        limits,
        catalog,
    );
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "Review".into(),
        })
        .unwrap();
    let finished = wait_for_snapshot(5000, |s| {
        s.turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    flush_store(&store).await;
    let stored = store.read(finished.id()).unwrap().session;
    let tool = provider_tool_items(&stored.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Failed);
    assert_eq!(
        tool.result().unwrap().code(),
        Some("skill_invocation_disabled")
    );
    {
        let prompts = agent.observations.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].iter().any(|t| matches!(t, PromptTurn::ToolOutput { call_id, output } if call_id == "skill_call" && output.contains("skill_invocation_disabled"))));
        assert!(!format!("{prompts:?}").contains("PRIVATE BODY"));
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn skill_mixed_preparation_rejects_atomically_and_restores_input() {
    use crate::agent::protocol::PreparationFailureReason;
    for scenario in [
        "missing_file",
        "missing_skill",
        "call_limit",
        "output_limit",
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = session_store(state.path());
        let source = write_review_skill(workspace.path(), "", "12345678");
        fs::write(workspace.path().join("context.txt"), "abcdefgh").unwrap();
        let mut limits = ToolLimits::default();
        if scenario == "call_limit" {
            limits.calls_per_turn = std::num::NonZeroUsize::new(1).unwrap();
        }
        // Each output fits alone, but their combined text exceeds this budget.
        if scenario == "output_limit" {
            limits.materialization_output_bytes = std::num::NonZeroUsize::new(12).unwrap();
        }
        let catalog = Arc::new(crate::skills::SkillCatalog::discover(
            None,
            workspace.path(),
            None,
            &limits,
        ));
        if scenario == "missing_skill" {
            fs::remove_file(source).unwrap();
        }
        let arguments = if scenario == "missing_file" {
            "@context.txt @missing.txt"
        } else {
            "@context.txt"
        };
        let text = review_text(arguments);
        let agent = ShellTestAgent::start_with_skills(
            &store,
            workspace.path(),
            StartupSessionMode::New,
            vec![],
            limits,
            catalog,
        );
        agent
            .commands
            .send(Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.clone(),
            })
            .unwrap();
        let restored =
            wait_for_published(5000, |session| !session.pending_restorations().is_empty()).await;
        let failures = restored.live().preparation_failures();
        assert_eq!(restored.pending_restorations().len(), 1, "{scenario}");
        assert_eq!(
            restored.pending_restorations()[0].items.as_slice(),
            std::slice::from_ref(&text),
            "{scenario}"
        );
        assert!(!failures.is_empty(), "{scenario}");
        if scenario == "call_limit" {
            assert!(
                failures
                    .iter()
                    .any(|f| f.reason == PreparationFailureReason::CallLimitExceeded)
            );
        }
        if scenario == "output_limit" {
            assert!(
                failures
                    .iter()
                    .any(|f| f.reason == PreparationFailureReason::AggregateLimitExceeded)
            );
        }
        let published = agent.view.observe();
        assert!(published.turns().is_empty(), "{scenario}");
        assert_eq!(published.pending_restorations()[0].items, [text]);
        acknowledge_restorations_and_assert_no_empty_root(&agent.commands, &restored, &store).await;
        assert!(
            agent.observations.prompts.lock().unwrap().is_empty(),
            "{scenario}"
        );
        agent
            .commands
            .send(Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "follow-up".into(),
            })
            .unwrap();
        wait_for_snapshot(5000, |s| {
            s.turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(
            agent.observations.prompts.lock().unwrap()[0],
            [PromptTurn::User {
                content: "follow-up".into()
            }]
        );
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn skill_queued_during_streaming_is_prepared_before_next_inference() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    write_review_skill(workspace.path(), "", "STEERING INSTRUCTIONS");
    let limits = ToolLimits::default();
    let catalog = Arc::new(crate::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let release = Arc::new(Notify::new());
    let agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![StreamScript::Gated(
            vec![ProviderEvent::TextDelta("Working".into())],
            release.clone(),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        )],
        limits,
        catalog,
    );
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(5000, |s| {
        s.turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Streaming)
    })
    .await;
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: review_text("steering arguments"),
        })
        .unwrap();
    let ready = wait_for_snapshot(5000, |s| s.has_ready_user_turn()).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let stored = store.read(ready.id()).unwrap().session;
    // Streaming text is transient, so its Assistant Turn is absent from storage.
    let Some(Turn::User(user)) = stored.turns().back().map(|turn| &**turn) else {
        panic!("expected steering user turn")
    };
    assert_eq!(
        user.tool_items()[0]
            .result()
            .unwrap()
            .output()
            .unwrap()
            .text,
        "STEERING INSTRUCTIONS"
    );
    release.notify_one();
    wait_for_snapshot(5000, |s| {
        s.turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert!(agent.observations.prompts.lock().unwrap()[1].iter().any(|t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("STEERING INSTRUCTIONS"))));
    agent.shutdown().await;
}

#[tokio::test]
async fn a_rejected_first_submission_leaves_nothing_for_continue_to_resume() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);
    let session_id = agent.view.observe().id();
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "look at @missing.txt".into(),
        })
        .unwrap();
    // Let the log writer write the Pending or Materializing turn before it is rejected.
    flush_store(&store).await;
    let turn_ids = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let published = agent.view.observe();
            if !published.pending_restorations().is_empty() {
                break published
                    .pending_restorations()
                    .iter()
                    .map(|turn| turn.turn_id)
                    .collect::<Vec<_>>();
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    agent
        .commands
        .send(Action::AcknowledgeRestoration {
            session_id,
            turn_ids,
        })
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !agent.view.observe().pending_restorations().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    flush_store(&store).await;
    assert!(store.read(session_id).is_err());
    assert!(store.latest().unwrap().is_none());
    agent.shutdown().await;
}
