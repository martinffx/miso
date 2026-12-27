use super::*;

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
        crate::tool::file_tools(root.path(), &miso_core::config::ToolLimits::default()).unwrap();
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
