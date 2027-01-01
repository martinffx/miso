use super::*;

#[tokio::test]
async fn user_reads_share_shell_capacity_and_take_priority_without_preemption() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), "fresh").unwrap();
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let shell_id = Uuid::new_v4();
    s.admit(ToolInvocation::registered(
        0,
        shell_id,
        crate::tools::shell_tools(root.path().to_path_buf(), "/bin/sh".into()).remove(0),
        json!({"command":"printf output"}),
    ));
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(s.release_approval(shell_id, true));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == shell_id)
    );
    s.admit(invocation(1, json!({"resource":"other"})));
    let read_id = Uuid::new_v4();
    s.admit_user_materialization(ToolInvocation::registered(
        2,
        read_id,
        Arc::new(crate::tool::ReadTool::new(root.path()).unwrap()),
        json!({"path":"file"}),
    ));
    for _ in 0..2 {
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { .. }
        ));
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
            .await
            .is_err()
    );
    assert!(s.acknowledge_started(shell_id));
    let mut started = Vec::new();
    let mut finished = Vec::new();
    while let Some(event) = s.next_event().await {
        match event {
            SchedulerEvent::Started {
                sequence, item_id, ..
            } => {
                started.push(sequence);
                assert!(s.acknowledge_started(item_id));
            }
            SchedulerEvent::Finished {
                sequence, result, ..
            } => {
                assert_eq!(result.status(), ToolStatus::Completed);
                if sequence == 2 {
                    let output = result.output().unwrap();
                    assert!(output.text.contains("fresh"));
                    assert!(output.source_sha256.is_some());
                }
                finished.push(sequence);
            }
            _ => {}
        }
    }
    assert_eq!(started, [2, 1]);
    assert_eq!(finished, [0, 2, 1]);
}

#[tokio::test]
async fn provider_cancellation_preserves_running_user_work_and_scheduler_reuse() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
    let user = invocation(0, json!({"hold":true}));
    s.admit_user_materialization(user);
    s.admit(invocation(1, json!({"hold":true})));
    let mut started = 0;
    while started < 2 {
        if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
            assert!(s.acknowledge_started(item_id));
            started += 1;
        }
    }
    s.admit(invocation(2, json!({})));
    s.cancel_provider_tools();
    let mut settled = Vec::new();
    while settled.len() < 2 {
        if let SchedulerEvent::Finished {
            sequence, result, ..
        } = event(&mut s).await
        {
            settled.push((sequence, result.status()));
        }
    }
    settled.sort_by_key(|entry| entry.0);
    assert_eq!(
        settled,
        [(1, ToolStatus::Interrupted), (2, ToolStatus::Cancelled)]
    );
    assert!(!s.has_provider_work());
    assert!(!s.is_idle());
    s.admit(invocation(3, json!({})));
    loop {
        match event(&mut s).await {
            SchedulerEvent::Started {
                sequence: 3,
                item_id,
                ..
            } => {
                assert!(s.acknowledge_started(item_id));
            }
            SchedulerEvent::Finished {
                sequence: 3,
                result,
                ..
            } => {
                assert_eq!(result.status(), ToolStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    s.cancel();
    loop {
        if let SchedulerEvent::Finished {
            sequence, result, ..
        } = event(&mut s).await
        {
            assert_eq!(sequence, 0);
            assert_eq!(result.status(), ToolStatus::Interrupted);
            break;
        }
    }
    assert!(s.is_idle());
    assert_eq!(s.next_event().await, None);
}

#[tokio::test]
async fn aborted_task_settles_its_identity_and_releases_capacity() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let call = invocation(3, json!({"hold":true}));
    let id = call.item_id();
    s.admit(call);
    loop {
        if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
            assert!(s.acknowledge_started(item_id));
            break;
        }
    }
    s.tasks.abort_all();
    loop {
        if let SchedulerEvent::Finished {
            item_id,
            sequence,
            result,
            ..
        } = event(&mut s).await
        {
            assert_eq!((item_id, sequence), (id, 3));
            assert_eq!(result.status(), ToolStatus::Failed);
            break;
        }
    }
    assert!(s.is_idle());
    assert_eq!(s.next_event().await, None);
}

#[tokio::test]
async fn cancellation_before_checkpoint_prevents_action_and_settles_once() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    s.admit(invocation(0, json!({"panic_after":true})));
    s.admit(invocation(1, json!({"panic_after":true})));
    loop {
        if matches!(event(&mut s).await, SchedulerEvent::Started { .. }) {
            break;
        }
    }
    s.cancel();
    s.cancel();
    let mut settled = Vec::new();
    while let Some(event) = s.next_event().await {
        match event {
            SchedulerEvent::Finished {
                sequence, result, ..
            } => {
                assert_eq!(result.status(), ToolStatus::Cancelled);
                settled.push(sequence);
            }
            SchedulerEvent::Started { .. } => panic!("cancelled work must not start"),
            _ => {}
        }
    }
    settled.sort();
    assert_eq!(settled, [0, 1]);
}
#[tokio::test]
async fn ready_calls_bypass_earlier_calls_that_have_not_reached_the_gate() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    s.admit(invocation(0, json!({"unready":true})));
    let ready = invocation(1, json!({}));
    let id = ready.item_id();
    s.admit(ready);
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { sequence: 1, .. }
    ));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
    );
    assert!(s.acknowledge_started(id));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { sequence:1, result, .. } if result.status() == ToolStatus::Completed)
    );
    s.cancel();
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { sequence:0, result, .. } if result.status() == ToolStatus::Cancelled)
    );
    assert!(s.is_idle());
}

#[tokio::test]
async fn cancellation_drains_committing_registered_tools_and_keeps_success() {
    struct Mutation {
        definition: ToolDefinition,
        committing: bool,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl Tool for Mutation {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            args: Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            context.permission(GateRequest::new(args)).await?;
            if self.committing {
                context.cancellation().begin_commit()?;
            }
            self.entered.notify_one();
            self.release.notified().await;
            context.check_cancelled()?;
            Ok("committed result".into())
        }
    }
    for committing in [false, true] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let tool = Arc::new(Mutation {
            definition: ToolDefinition {
                name: "mutation".into(),
                description: "test".into(),
                parameters: json!({}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            committing,
            entered: entered.clone(),
            release: release.clone(),
        });
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let mut s = Scheduler::with_shared_admission(admission.clone());
        let mut waiting = Scheduler::with_shared_admission(admission);
        s.admit(ToolInvocation::registered(
            0,
            Uuid::new_v4(),
            tool,
            json!({}),
        ));
        loop {
            if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
                assert!(s.acknowledge_started(item_id));
                break;
            }
        }
        entered.notified().await;
        waiting.admit(invocation(1, json!({})));
        assert!(matches!(
            event(&mut waiting).await,
            SchedulerEvent::Prepared { .. }
        ));
        s.cancel_provider_tools();
        assert!(!s.is_idle());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), waiting.next_event())
                .await
                .is_err()
        );
        release.notify_one();
        let SchedulerEvent::Finished { result, .. } = event(&mut s).await else {
            panic!("expected completion")
        };
        assert_eq!(
            result.status(),
            if committing {
                ToolStatus::Completed
            } else {
                ToolStatus::Interrupted
            }
        );
        if committing {
            assert_eq!(result.output().unwrap().text, "committed result");
        }
        assert!(s.is_idle());
        assert_eq!(s.next_event().await, None);
        let SchedulerEvent::Started { item_id, .. } = event(&mut waiting).await else {
            panic!("expected start after cleanup")
        };
        waiting.acknowledge_started(item_id);
        assert!(
            matches!(event(&mut waiting).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
        );
    }
}

#[tokio::test]
async fn queued_progress_of_user_work_is_not_provider_work() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
    s.admit_user_materialization(invocation(0, json!({"hold":true})));
    s.admit_user_materialization(invocation(1, json!({"hold":true})));
    let mut started = Vec::new();
    while started.len() < 2 {
        if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
            started.push(item_id);
        }
    }
    for item_id in started {
        assert!(s.acknowledge_started(item_id));
    }
    // Both have reported before the scheduler looks, so taking one report leaves the other queued.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while s.signals.len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both tools report");
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Progress { .. }
    ));

    assert!(!s.has_provider_work());

    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Progress { .. }
    ));
    s.cancel();
    while s.next_event().await.is_some() {}
}

#[tokio::test]
async fn withdrawing_one_invocation_releases_its_slot_and_preserves_its_sibling() {
    let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let first = invocation(0, json!({"panic_after": true}));
    let revoked = first.item_id();
    scheduler.admit(first);
    while !matches!(event(&mut scheduler).await,
        SchedulerEvent::Started { item_id, .. } if item_id == revoked)
    {}
    let second = invocation(1, json!({}));
    let kept = second.item_id();
    scheduler.admit(second);
    scheduler.cancel_item(revoked);
    // A racing start acknowledgement is consumed without releasing the gate.
    assert!(scheduler.acknowledge_started(revoked));
    let mut settled = Vec::new();
    while !scheduler.is_idle() {
        match event(&mut scheduler).await {
            SchedulerEvent::Started { item_id, .. } => {
                assert_eq!(item_id, kept);
                assert!(scheduler.acknowledge_started(item_id));
            }
            SchedulerEvent::Finished {
                item_id, result, ..
            } => settled.push((item_id, result.status())),
            _ => {}
        }
    }
    assert_eq!(settled.len(), 2);
    assert!(settled.contains(&(revoked, ToolStatus::Cancelled)));
    assert!(settled.contains(&(kept, ToolStatus::Completed)));
}
