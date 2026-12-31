//! A build that a restart of Miso cut off continues by itself. One the user stopped, or whose
//! first call failed, still waits for their next message.
use super::*;

/// A new Daemon with Plan as its Saved Default: the loop of `run` ends without a word, as at a
/// crash, and a second one loads its log.
async fn restart(run: Destination, scripts: Vec<StreamScript>) -> Destination {
    let Destination {
        dir,
        commands,
        rules,
        handle,
        ..
    } = run;
    let id = attached_now().id();
    let store = store_at(dir.path());
    flush_store(&store).await;
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    drop(commands);

    let (live, _) = start_runtime(store, StartupSessionMode::Resume(id));
    let (commands, rx) = root_channel(id);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(scripts, observations.clone());
    let mut config = workspace_config(
        rx,
        provider,
        live,
        dir.path().to_owned(),
        ToolLimits::default(),
    );
    config.prompt_modes = mode_registry();
    config.mode_id = "plan".into();
    let handle = tokio::spawn(async move { run_agent_loop(config).await.map(drop) });
    Destination {
        dir,
        commands,
        observations,
        rules,
        handle,
    }
}

async fn answered(run: &Destination) -> Session {
    wait_for_published(5_000, |session| {
        session.turns().last().is_some_and(|turn| {
            matches!(&**turn, Turn::Assistant(turn) if turn.status() == TurnStatus::Finalized)
        })
    })
    .await;
    assert_eq!(run.observations.prompts.lock().unwrap().len(), 1);
    attached_now()
}

#[tokio::test]
async fn a_restart_continues_a_cut_off_build_once_in_code_mode() {
    // Cut off while its first call opens, and after the model's first event.
    for begun in [vec![], vec![ProviderEvent::TextDelta("Building".into())]] {
        let run = Destination::new(
            false,
            CredentialStatus::Available,
            vec![StreamScript::Hanging(begun.clone())],
        );
        run.start(true, true).await;
        wait_for_prompt_count(&run.observations, 1).await;
        if !begun.is_empty() {
            wait_for_published(2_000, |session| session.has_active_assistant_turn()).await;
        }

        let run = restart(run, vec![done()]).await;

        let session = answered(&run).await;
        assert_eq!(session.live().mode(), "code", "{begun:?}");
        // The settings the build was handed come from its log, though neither is saved.
        assert_eq!((session.yolo(), session.auto_approval()), (true, true));
        assert_eq!(
            run.observations.system_contexts.lock().unwrap().as_slice(),
            ["code system\n"]
        );
        assert_eq!(user_contents(&run.observations, 0), [plan().instruction()]);
        run.stop().await;
    }
}

#[tokio::test]
async fn a_build_the_user_stopped_or_whose_call_failed_waits_through_a_restart() {
    for how in [Unsent::Cancel, Unsent::FailedCall] {
        let run = Destination::new(false, CredentialStatus::Available, vec![how.script()]);
        how.build(&run).await;

        let run = restart(run, vec![done()]).await;

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            run.observations.prompts.lock().unwrap().is_empty(),
            "{how:?}"
        );
        submit(&run, "carry on").await;
        wait_for_prompt_count(&run.observations, 1).await;
        assert_eq!(
            user_contents(&run.observations, 0),
            [plan().instruction().as_str(), "carry on"],
            "{how:?}"
        );
        answered(&run).await;
        run.stop().await;
    }
}
