use super::*;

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
    let limits = miso_core::config::ToolLimits {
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
