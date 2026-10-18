use super::*;
use crate::tool::{ApprovalRequest, ToolDefinition, ToolEligibility, ToolOutput, ToolScope};
use serde_json::json;
use uuid::Uuid;

struct Fixture(ToolDefinition);
#[async_trait::async_trait]
impl Tool for Fixture {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }
    async fn execute(
        &self,
        args: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if args["unready"] == true {
            context.cancelled().await;
            context.check_cancelled()?;
        }
        if args["panic_before"] == true {
            panic!("before gate");
        }
        if args["skip"] == true {
            return Ok("invalid success".into());
        }
        let mut gate = GateRequest::new(args.clone());
        gate.exclusive_resource = args["resource"].as_str().map(PathBuf::from);
        if args["approval"] == true {
            gate.approval = Some(ApprovalRequest {
                shell: None,
                title: "Review".into(),
                details: args.clone(),
            });
        }
        context.permission(gate).await?;
        if args["panic_after"] == true {
            panic!("after gate");
        }
        if args["hold"] == true {
            context.report_progress("running".into());
            context.cancelled().await;
            return Err(ToolError::interrupted("partial".into()));
        }
        Ok("executed".into())
    }
}
fn invocation(sequence: usize, args: Value) -> ToolInvocation {
    ToolInvocation::registered(
        sequence,
        Uuid::new_v4(),
        Arc::new(Fixture(ToolDefinition {
            name: "runtime".into(),
            description: "test".into(),
            parameters: json!({"type":"object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        })),
        args,
    )
}
async fn event(s: &mut Scheduler) -> SchedulerEvent {
    tokio::time::timeout(std::time::Duration::from_secs(2), s.next_event())
        .await
        .unwrap()
        .unwrap()
}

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
            let cancellation = context.cancellation.clone();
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

#[tokio::test]
async fn shared_schedulers_apply_configured_progress_and_signal_limits() {
    let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let limits = ToolLimits {
        scheduler_signal_capacity: NonZeroUsize::new(1).unwrap(),
        progress_queue_capacity: NonZeroUsize::new(1).unwrap(),
        progress_text_bytes: NonZeroUsize::new(3).unwrap(),
        ..Default::default()
    };
    let mut root = Scheduler::with_shared_admission_and_limits(admission.clone(), &limits);
    let mut child = Scheduler::with_shared_admission_and_limits(admission, &limits);
    root.admit(invocation(0, json!({"hold": true})));
    child.admit(invocation(1, json!({"hold": true})));
    // The child is queued only after the root has acquired the shared slot.
    loop {
        match event(&mut root).await {
            SchedulerEvent::Started { item_id, .. } => {
                assert!(root.acknowledge_started(item_id));
            }
            SchedulerEvent::Progress { progress, .. } => {
                assert_eq!(progress.text, "run");
                break;
            }
            _ => {}
        }
    }
    assert!(matches!(
        event(&mut child).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), child.next_event())
            .await
            .is_err()
    );
    root.cancel();
    while root.next_event().await.is_some() {}
    loop {
        match event(&mut child).await {
            SchedulerEvent::Started { item_id, .. } => {
                assert!(child.acknowledge_started(item_id));
            }
            SchedulerEvent::Progress { progress, .. } => {
                assert_eq!(progress.text, "run");
                break;
            }
            _ => {}
        }
    }
    child.cancel();
    while child.next_event().await.is_some() {}
}

#[tokio::test]
async fn configured_single_slot_signals_settle_every_invocation() {
    let limits = crate::config::ToolLimits {
        scheduler_signal_capacity: NonZeroUsize::new(1).unwrap(),
        progress_queue_capacity: NonZeroUsize::new(1).unwrap(),
        ..Default::default()
    };
    let mut scheduler = Scheduler::with_limits(NonZeroUsize::new(2).unwrap(), &limits);
    for n in 0..8 {
        scheduler.admit(invocation(n, json!({})));
    }
    let mut finished = std::collections::HashSet::new();
    while finished.len() < 8 {
        match event(&mut scheduler).await {
            SchedulerEvent::Started { item_id, .. } => {
                assert!(scheduler.acknowledge_started(item_id));
            }
            SchedulerEvent::Finished {
                item_id, result, ..
            } => {
                assert_eq!(result.status(), ToolStatus::Completed);
                assert!(finished.insert(item_id));
            }
            _ => {}
        }
    }
    assert!(scheduler.is_idle());
}

#[tokio::test]
async fn approval_waiters_reserve_neither_capacity_nor_same_target() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let mut ids = Vec::new();
    for n in 0..6 {
        let call = invocation(n, json!({"approval":true,"resource":"same"}));
        ids.push(call.item_id());
        s.admit(call);
    }
    for _ in 0..6 {
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { .. }
        ));
    }
    assert!(
        s.invocations
            .values()
            .all(|state| matches!(state.stage, Stage::AwaitingApproval { .. }))
    );
    let ready = invocation(6, json!({"resource":"same"}));
    let id = ready.item_id();
    s.admit(ready);
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Prepared { item_id, .. } if item_id == id)
    );
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
            .await
            .is_err()
    );
    assert!(s.acknowledge_started(id));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
    );
    let approved = ids.remove(0);
    assert!(s.release_approval(approved, true));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == approved)
    );
    assert!(s.acknowledge_started(approved));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == approved && result.status() == ToolStatus::Completed)
    );
    for id in ids {
        assert!(s.release_approval(id, false));
    }
    for _ in 0..5 {
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Denied)
        );
    }
    assert!(s.is_idle());
}

#[tokio::test]
async fn a_started_call_the_session_no_longer_wants_is_refused_and_never_executes() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let call = invocation(0, json!({}));
    let id = call.item_id();
    s.admit(call);
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
    );
    // The Session settled the call (cancelled) before it could acknowledge the start.
    s.reject_started(id);
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == id && result.status() == ToolStatus::Cancelled),
        "the tool must see a cancelled gate, not run"
    );
    assert!(s.is_idle());
}

#[tokio::test]
async fn rejecting_a_call_that_is_not_waiting_to_start_changes_nothing() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let call = invocation(0, json!({"approval":true}));
    let id = call.item_id();
    s.admit(call);
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { .. }
    ));
    s.reject_started(id);
    s.reject_started(Uuid::new_v4());
    // Still waiting for its decision, and still startable once approved.
    assert!(s.release_approval(id, true));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
    );
    assert!(s.acknowledge_started(id));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { result, .. } if result.status() == ToolStatus::Completed)
    );
}

#[tokio::test]
async fn active_resource_excludes_only_matching_calls_and_cancellation_drains() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
    s.admit(invocation(0, json!({"resource":"same","hold":true})));
    loop {
        if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
            s.acknowledge_started(item_id);
            break;
        }
    }
    s.admit(invocation(1, json!({"resource":"same"})));
    s.admit(invocation(2, json!({"resource":"other"})));
    loop {
        match event(&mut s).await {
            SchedulerEvent::Started {
                sequence, item_id, ..
            } => {
                assert_eq!(sequence, 2);
                s.acknowledge_started(item_id);
            }
            SchedulerEvent::Finished { sequence: 2, .. } => break,
            _ => {}
        }
    }
    s.cancel();
    let mut statuses = Vec::new();
    while let Some(event) = s.next_event().await {
        if let SchedulerEvent::Finished {
            sequence, result, ..
        } = event
        {
            statuses.push((sequence, result.status()));
            if sequence == 0 {
                assert_eq!(result.output().unwrap().text, "partial");
            }
        }
    }
    statuses.sort_by_key(|v| v.0);
    assert_eq!(
        statuses,
        vec![(0, ToolStatus::Interrupted), (1, ToolStatus::Cancelled)]
    );
    assert!(s.is_idle());
}

#[tokio::test]
async fn panics_and_protocol_failures_release_capacity_and_settle_once() {
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    for (n, args) in [
        json!({"panic_before":true}),
        json!({"panic_after":true}),
        json!({"skip":true}),
        json!({}),
    ]
    .into_iter()
    .enumerate()
    {
        s.admit(invocation(n, args));
    }
    let mut settled = Vec::new();
    while let Some(e) = s.next_event().await {
        match e {
            SchedulerEvent::Started { item_id, .. } => {
                assert!(s.acknowledge_started(item_id));
            }
            SchedulerEvent::Finished {
                sequence, result, ..
            } => settled.push((sequence, result)),
            _ => {}
        }
    }
    settled.sort_by_key(|v| v.0);
    assert_eq!(settled.len(), 4);
    assert_eq!(settled[0].1.status(), ToolStatus::Failed);
    assert_eq!(settled[1].1.status(), ToolStatus::Failed);
    assert_eq!(settled[2].1.code(), Some("protocol_error"));
    assert_eq!(settled[3].1.status(), ToolStatus::Completed);
    assert!(s.is_idle());
}

#[cfg(unix)]
#[tokio::test]
async fn registered_write_and_edit_aliases_share_exclusion() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("target"), "old").unwrap();
    std::os::unix::fs::symlink("target", root.path().join("alias")).unwrap();
    let tools =
        crate::tool::file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap();
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    s.admit(ToolInvocation::registered(
        0,
        first,
        tools[1].clone(),
        json!({"path":"alias","content":"written"}),
    ));
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == first)
    );
    s.admit(ToolInvocation::registered(
        1,
        second,
        tools[2].clone(),
        json!({"path":"target","old_string":"written","new_string":"edited"}),
    ));
    assert!(matches!(
        event(&mut s).await,
        SchedulerEvent::Prepared { .. }
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
            .await
            .is_err()
    );
    assert!(s.acknowledge_started(first));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == first && result.status() == ToolStatus::Completed)
    );
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == second)
    );
    assert!(s.acknowledge_started(second));
    assert!(
        matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == second && result.status() == ToolStatus::Completed)
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("target")).unwrap(),
        "edited"
    );
}
#[tokio::test]
async fn user_reads_share_shell_capacity_and_take_priority_without_preemption() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), "fresh").unwrap();
    let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
    let shell_id = Uuid::new_v4();
    s.admit(ToolInvocation::registered(
        0,
        shell_id,
        crate::agent::tools::shell_tools(root.path().to_path_buf(), "/bin/sh".into()).remove(0),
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
                context.cancellation.begin_commit()?;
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
