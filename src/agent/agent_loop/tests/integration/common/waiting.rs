use super::*;

/// A call waiting for the user's decision, as a snapshot shows it.
pub(crate) struct WaitingCall {
    pub(crate) tool_item_id: crate::agent::types::ItemId,
    pub(crate) request: crate::tool::ApprovalRequest,
}

/// The calls a snapshot offers for approval.
pub(crate) struct WaitingApprovals {
    pub(crate) calls: Vec<WaitingCall>,
}

impl WaitingApprovals {
    pub(crate) fn from_session(session: &Session) -> Option<Self> {
        let calls: Vec<WaitingCall> = session
            .awaiting_approvals()
            .into_iter()
            .filter_map(|tool| {
                Some(WaitingCall {
                    tool_item_id: tool.id(),
                    request: tool.approval()?.clone(),
                })
            })
            .collect();
        (!calls.is_empty()).then_some(Self { calls })
    }
}

/// Waits for a snapshot whose response is complete with calls waiting for approval.
pub(crate) async fn wait_for_awaiting_approvals() -> WaitingApprovals {
    let baseline = error_baseline();
    let session = wait_for_published(2_000, |session| {
        assert_no_new_error(&baseline, session);
        WaitingApprovals::from_session(session).is_some()
    })
    .await;
    WaitingApprovals::from_session(&session).expect("approvals were waiting")
}

/// The next published Session after the last one a test has seen: the Agent has moved on since
/// this thread's Live Session started or `next_snapshot` last returned.
pub(crate) async fn next_snapshot() -> Session {
    let baseline = error_baseline();
    let seen = SEEN_SESSION.with(|seen| seen.borrow().clone());
    let session = wait_for_published(2_000, |session| {
        assert_no_new_error(&baseline, session);
        seen.as_ref().is_none_or(|seen| !session.same(seen))
    })
    .await;
    SEEN_SESSION.with(|cell| *cell.borrow_mut() = Some(session.clone()));
    session
}

pub(crate) async fn wait_for_error(timeout_ms: u64, predicate: impl Fn(&str) -> bool) {
    wait_for_published(timeout_ms, |session| {
        session
            .live()
            .error()
            .is_some_and(|error| predicate(&error.to_string()))
    })
    .await;
}

/// Waits for the reply to a request and returns why it was rejected. A plain error does not stand
/// in for it: a refused decision or answer must be a `Rejected` reply.
pub(crate) async fn wait_for_rejection(
    reply: tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply>,
) -> crate::agent::protocol::Rejection {
    let reply = tokio::time::timeout(tokio::time::Duration::from_secs(5), reply)
        .await
        .expect("timed out waiting for the reply")
        .expect("the Live Session ended before the request was answered");
    match reply {
        crate::agent::protocol::Reply::Rejected { reason } => reason,
        other => panic!("the request was not rejected: {other:?}"),
    }
}

/// Waits for the reply to an answer the Agent could not apply and returns its text.
pub(crate) async fn wait_for_question_failure(
    reply: tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply>,
) -> String {
    match wait_for_rejection(reply).await {
        crate::agent::protocol::Rejection::QuestionFailed(message) => message,
        other => panic!("refused as {other:?}, not as a failed question"),
    }
}

/// The next mode the Agent publishes, which differs from the mode published when this is called.
pub(crate) async fn wait_for_mode_changed(timeout_ms: u64) -> String {
    let before = last_view().observe().live().mode().to_owned();
    wait_for_published(timeout_ms, |session| {
        let mode = session.live().mode();
        !mode.is_empty() && mode != before
    })
    .await
    .live()
    .mode()
    .to_owned()
}

/// Waits for the reply to a submission and panics when it is not an acceptance.
pub(crate) async fn wait_for_submission_accepted(
    sent: tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply>,
) {
    let reply = tokio::time::timeout(tokio::time::Duration::from_secs(5), sent)
        .await
        .expect("timed out waiting for the submission reply")
        .expect("the Live Session ended before the submission was answered");
    assert!(
        matches!(reply, crate::agent::protocol::Reply::Accepted { .. }),
        "submission was not accepted: {reply:?}"
    );
}

/// The first published Session that satisfies `predicate` while an error is also published.
pub(crate) async fn wait_for_error_and_snapshot(
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    wait_for_published(timeout_ms, |session| {
        session.live().error().is_some() && predicate(session)
    })
    .await
}

pub(crate) async fn wait_for_prompt_count(observations: &ProviderObservations, expected: usize) {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(2);
    loop {
        if observations.prompts.lock().unwrap().len() >= expected {
            return;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for expected provider prompt count");
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
    }
}
