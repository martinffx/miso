use super::*;

/// A call waiting for the user's decision, as a snapshot shows it.
pub(crate) struct WaitingCall {
    pub(crate) tool_item_id: miso::agent::types::ItemId,
    pub(crate) request: miso::tool::ApprovalRequest,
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

thread_local! {
    /// The prompt failures already handed out on this thread, kept alive so their pointers stay
    /// unique. The UI acts on a failure when its pointer changes; the helpers below do the same.
    static SEEN_FAILURES: std::cell::RefCell<Vec<Arc<PromptFailure>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Waits for a published prompt failure no earlier call has returned and `pick` accepts.
async fn next_prompt_failure<T>(pick: impl Fn(&PromptKey, &PromptFailure) -> Option<T>) -> T {
    let mut found = None;
    wait_for_published(5_000, |session| {
        SEEN_FAILURES.with(|seen| {
            let mut seen = seen.borrow_mut();
            for (key, failure) in session.live().prompt_failures() {
                if seen.iter().any(|old| Arc::ptr_eq(old, failure)) {
                    continue;
                }
                if let Some(value) = pick(key, failure) {
                    seen.push(failure.clone());
                    found = Some(value);
                    return true;
                }
            }
            false
        })
    })
    .await;
    found.expect("a prompt failure matched")
}

/// The next rejected decision, read from the published Session. A plain error does not stand in
/// for it: a refused decision must never end in one.
pub(crate) async fn wait_for_rejection() -> (Uuid, DecisionRejection) {
    next_prompt_failure(|key, failure| match failure {
        PromptFailure::Decision(reason) => Some((key.tool_item_id, *reason)),
        PromptFailure::Question(_) => None,
    })
    .await
}

/// The next question reply the Agent could not apply, read from the published Session.
pub(crate) async fn next_question_failure() -> miso::agent::protocol::QuestionId {
    next_prompt_failure(|key, failure| match failure {
        PromptFailure::Question(_) => Some(miso::agent::protocol::QuestionId {
            session_id: key.session_id,
            tool_item_id: key.tool_item_id,
        }),
        PromptFailure::Decision(_) => None,
    })
    .await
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

/// Waits until the Agent records the outcome for `expected` in the published Session, and
/// panics when that outcome is a failure.
pub(crate) async fn wait_for_submission_accepted(expected: Uuid) {
    let mut view = last_view();
    let outcome = tokio::time::timeout(
        tokio::time::Duration::from_secs(5),
        view.wait_for(|session| {
            session
                .live()
                .submission()
                .is_some_and(|outcome| outcome.id == expected)
        }),
    )
    .await
    .expect("timed out waiting for the submission outcome");
    assert!(
        outcome,
        "the Live Session ended before the submission was answered"
    );
    let result = view
        .observe()
        .live()
        .submission()
        .expect("outcome was awaited")
        .result
        .clone();
    assert!(result.is_ok(), "submission was not accepted: {result:?}");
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
