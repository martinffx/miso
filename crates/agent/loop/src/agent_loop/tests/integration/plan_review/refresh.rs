use super::*;
use miso_core::types::ToolItemStatus;

#[tokio::test]
async fn refresh_shows_the_file_as_it_is_now_as_a_new_review() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let mut shown = session.plan_review().unwrap().clone();

    // The same text first, then an outside edit.
    for markdown in ["second", "edited outside"] {
        std::fs::write(&shown.path, markdown).unwrap();
        let refresh = decide(session.id(), shown.review_id, PlanDecision::Refresh);
        let reply = commands.request(refresh.clone()).await.unwrap();
        assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
        let after = wait_for_snapshot(5000, |s| {
            s.plan_review()
                .is_some_and(|r| r.review_id != shown.review_id)
        })
        .await;
        let review = after.plan_review().unwrap();
        assert_eq!(review.markdown, markdown);
        assert_eq!(review.path, shown.path);
        assert_eq!(review.tool_item_id, shown.tool_item_id);
        assert!(after.has_active_assistant_turn());
        assert_eq!(after.live().mode(), "plan");
        assert_eq!(after.active_plan(), session.active_plan());
        let item = after.provider_tool_item(shown.tool_item_id).unwrap();
        assert_ne!(item.status(), ToolItemStatus::Completed);
        assert!(item.result().is_none());

        // The replaced review is stale, even for another Refresh.
        let stale = decide(session.id(), shown.review_id, PlanDecision::Refresh);
        let reply = commands.request(stale).await.unwrap();
        assert!(matches!(reply, Reply::Rejected { .. }), "{reply:?}");
        assert_eq!(attached_now().plan_review(), Some(review));
        shown = review.clone();
    }

    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    drop(commands);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_refresh_that_cannot_read_the_file_keeps_the_review() {
    let Run {
        _dir,
        _terminal,
        commands,
        observations,
        handle,
    } = plan_review_run(true, false);
    let session = wait_for_snapshot(5000, |s| s.plan_review().is_some()).await;
    let review = session.plan_review().unwrap();
    let refresh = || decide(session.id(), review.review_id, PlanDecision::Refresh);
    let path = std::path::Path::new(&review.path);
    let too_large = vec![b'x'; miso_session::PlanFile::MAX_BYTES + 1];

    for (content, reason) in [
        (None, "No such file"),
        (Some(too_large), "Plan exceeds 1 MiB. Shorten it."),
        (Some(vec![0xff]), "invalid utf-8"),
    ] {
        match content {
            Some(content) => std::fs::write(path, content).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }

        let Reply::Failed { message } = commands.request(refresh()).await.unwrap() else {
            panic!("an unreadable draft refreshed: {reason}");
        };
        assert!(
            message.starts_with(&format!("Could not read the plan: {reason}")),
            "{message}"
        );
        // The reason is for the person, so it names no tool action.
        assert!(!message.contains("write"), "{message}");
        assert_eq!(attached_now().plan_review(), Some(review));
        assert_eq!(attached_now().live().mode(), "plan");
        assert_eq!(attached_now().active_plan(), session.active_plan());
    }

    std::fs::write(&review.path, "restored").unwrap();
    let reply = commands.request(refresh()).await.unwrap();
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    let after = wait_for_snapshot(5000, |s| {
        s.plan_review().is_some_and(|r| r.markdown == "restored")
    })
    .await;
    assert_ne!(after.plan_review().unwrap().review_id, review.review_id);
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    drop(commands);
    handle.await.unwrap().unwrap();
}
