use super::*;

#[tokio::test]
async fn shared_capacity_limits_and_cancellation_wake_other_schedulers() {
    for limit in [1, 128] {
        let admission = SharedAdmission::new(NonZeroUsize::new(limit).unwrap());
        let mut first = Scheduler::with_shared_admission(admission.clone());
        let mut second = Scheduler::with_shared_admission(admission);
        for n in 0..limit {
            first.admit(invocation(n, json!({"hold":true})));
        }
        let mut started = 0;
        while started < limit {
            if let SchedulerEvent::Started { item_id, .. } = event(&mut first).await {
                assert!(first.acknowledge_started(item_id));
                started += 1;
            }
        }
        second.admit(invocation(0, json!({})));
        assert!(matches!(
            event(&mut second).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), second.next_event())
                .await
                .is_err()
        );
        first.cancel();
        let drain = async { while first.next_event().await.is_some() {} };
        let resume = async {
            let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
                panic!("expected start")
            };
            assert!(second.acknowledge_started(item_id));
            assert!(
                matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
            );
        };
        tokio::join!(drain, resume);
        assert!(first.is_idle() && second.is_idle());
    }
}

#[tokio::test]
async fn shared_resources_exclude_matches_but_not_approval_waiters() {
    let admission = SharedAdmission::new(NonZeroUsize::new(2).unwrap());
    let mut first = Scheduler::with_shared_admission(admission.clone());
    let mut second = Scheduler::with_shared_admission(admission);
    first.admit(invocation(0, json!({"resource":"same","hold":true})));
    assert!(matches!(
        event(&mut first).await,
        SchedulerEvent::Prepared { .. }
    ));
    let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
        panic!("expected start")
    };
    first.acknowledge_started(item_id);
    second.admit(invocation(1, json!({"resource":"same","panic_after":true})));
    second.admit(invocation(2, json!({"resource":"other","approval":true})));
    second.admit(invocation(3, json!({"resource":"other"})));
    loop {
        match event(&mut second).await {
            SchedulerEvent::Started {
                sequence, item_id, ..
            } => {
                assert_eq!(sequence, 3);
                second.acknowledge_started(item_id);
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
    second.cancel();
    while let Some(event) = second.next_event().await {
        if let SchedulerEvent::Finished { result, .. } = event {
            assert_eq!(result.status(), ToolStatus::Cancelled);
        }
    }
    first.cancel();
    while first.next_event().await.is_some() {}
}

#[tokio::test]
async fn shared_user_reads_take_priority_over_other_schedulers() {
    let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let mut blocker = Scheduler::with_shared_admission(admission.clone());
    let mut provider = Scheduler::with_shared_admission(admission.clone());
    let mut user = Scheduler::with_shared_admission(admission.clone());
    blocker.admit(invocation(0, json!({})));
    assert!(matches!(
        event(&mut blocker).await,
        SchedulerEvent::Prepared { .. }
    ));
    let SchedulerEvent::Started { item_id, .. } = event(&mut blocker).await else {
        panic!("expected start")
    };
    provider.admit(invocation(1, json!({})));
    user.admit_user_materialization(invocation(2, json!({"hold":true})));
    assert!(matches!(
        event(&mut provider).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(matches!(
        event(&mut user).await,
        SchedulerEvent::Prepared { .. }
    ));
    blocker.acknowledge_started(item_id);
    assert!(matches!(
        event(&mut blocker).await,
        SchedulerEvent::Finished { .. }
    ));
    // Poll provider work first, while a read in another scheduler is ready.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), provider.next_event())
            .await
            .is_err()
    );
    let SchedulerEvent::Started { item_id, .. } = event(&mut user).await else {
        panic!("expected read start")
    };
    user.acknowledge_started(item_id);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), provider.next_event())
            .await
            .is_err()
    );
    user.cancel();
    while user.next_event().await.is_some() {}
    let SchedulerEvent::Started { item_id, .. } = event(&mut provider).await else {
        panic!("expected provider start")
    };
    provider.acknowledge_started(item_id);
    assert!(matches!(
        event(&mut provider).await,
        SchedulerEvent::Finished { .. }
    ));
    let state = admission.state.lock().unwrap();
    assert!(state.active.is_empty() && state.waiting.is_empty());
}

#[tokio::test]
async fn shared_completion_wakes_another_scheduler() {
    let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let mut first = Scheduler::with_shared_admission(admission.clone());
    let mut second = Scheduler::with_shared_admission(admission);
    first.admit(invocation(0, json!({})));
    assert!(matches!(
        event(&mut first).await,
        SchedulerEvent::Prepared { .. }
    ));
    let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
        panic!("expected start")
    };
    second.admit(invocation(1, json!({})));
    assert!(matches!(
        event(&mut second).await,
        SchedulerEvent::Prepared { .. }
    ));
    let finish = async {
        first.acknowledge_started(item_id);
        assert!(matches!(
            event(&mut first).await,
            SchedulerEvent::Finished { .. }
        ));
    };
    let resume = async {
        let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
            panic!("expected start")
        };
        second.acknowledge_started(item_id);
        assert!(matches!(
            event(&mut second).await,
            SchedulerEvent::Finished { .. }
        ));
    };
    tokio::join!(finish, resume);
}

#[tokio::test]
async fn dropping_scheduler_releases_admission_after_task_cleanup() {
    let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let mut first = Scheduler::with_shared_admission(admission.clone());
    let mut second = Scheduler::with_shared_admission(admission.clone());
    first.admit(invocation(0, json!({"hold":true,"resource":"same"})));
    assert!(matches!(
        event(&mut first).await,
        SchedulerEvent::Prepared { .. }
    ));
    let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
        panic!("expected start")
    };
    first.acknowledge_started(item_id);
    second.admit(invocation(1, json!({"resource":"same"})));
    assert!(matches!(
        event(&mut second).await,
        SchedulerEvent::Prepared { .. }
    ));
    drop(first);
    let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
        panic!("expected start")
    };
    second.acknowledge_started(item_id);
    assert!(
        matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
    );
    let state = admission.state.lock().unwrap();
    assert!(state.active.is_empty() && state.waiting.is_empty());
}

#[tokio::test]
async fn dropped_scheduler_keeps_blocking_commit_reserved_until_cleanup() {
    struct BlockingMutation {
        definition: ToolDefinition,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
    }
    #[async_trait::async_trait]
    impl Tool for BlockingMutation {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            args: Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let mut gate = GateRequest::new(args);
            gate.exclusive_resource = Some(PathBuf::from("same"));
            context.permission(gate).await?;
            let cancellation = context.cancellation().clone();
            let entered = self.entered.clone();
            let release = self.release.clone();
            tokio::task::spawn_blocking(move || {
                cancellation.begin_commit().unwrap();
                entered.notify_one();
                release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap();
            })
            .await
            .unwrap();
            Ok("committed".into())
        }
    }
    let admission = SharedAdmission::new(NonZeroUsize::new(2).unwrap());
    let mut first = Scheduler::with_shared_admission(admission.clone());
    let mut second = Scheduler::with_shared_admission(admission.clone());
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, receiver) = std::sync::mpsc::channel();
    first.admit(ToolInvocation::registered(
        0,
        Uuid::new_v4(),
        Arc::new(BlockingMutation {
            definition: ToolDefinition {
                name: "mutation".into(),
                description: "test".into(),
                parameters: json!({}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            entered: entered.clone(),
            release: Arc::new(Mutex::new(receiver)),
        }),
        json!({}),
    ));
    assert!(matches!(
        event(&mut first).await,
        SchedulerEvent::Prepared { .. }
    ));
    let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
        panic!("expected start")
    };
    first.acknowledge_started(item_id);
    entered.notified().await;
    second.admit(invocation(1, json!({"resource":"same"})));
    assert!(matches!(
        event(&mut second).await,
        SchedulerEvent::Prepared { .. }
    ));
    drop(first);
    let blocked =
        tokio::time::timeout(std::time::Duration::from_millis(20), second.next_event()).await;
    release.send(()).unwrap();
    assert!(
        blocked.is_err(),
        "same-target work started before blocking commit cleanup"
    );
    let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
        panic!("expected start after cleanup")
    };
    second.acknowledge_started(item_id);
    assert!(
        matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
    );
    let state = admission.state.lock().unwrap();
    assert!(state.active.is_empty() && state.waiting.is_empty());
}
