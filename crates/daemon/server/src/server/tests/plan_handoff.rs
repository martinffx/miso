use super::*;
use miso_core::types::{ApprovalNote, ApprovedPlan, BuildContext, PlanDecision};

async fn terminal(f: &Fixture, start: OpenStart) -> (Client, Uuid) {
    let mut c = f.connect();
    c.hello().await;
    let id = match c
        .call(ClientCall::Open(OpenParams {
            start,
            cwd: f.launch(),
            env: BTreeMap::from([("HOME".into(), f.tmp.path().display().to_string())]),
        }))
        .await
        .unwrap()
    {
        ServerResult::Opened(opened) => opened.session_id,
        other => panic!("{other:?}"),
    };
    c.call(ClientCall::Attach(AttachParams {
        plan_reviews: true,
        session_id: id,
    }))
    .await
    .unwrap();
    (c, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_handoff_moves_only_the_winner_and_replays_its_reply() {
    let f = Fixture::new(Script::Plan { fail_build: false }).await;
    let (mut a, id) = terminal(&f, OpenStart::New).await;
    let (mut b, _) = terminal(&f, OpenStart::Resume { id }).await;
    let original = f.probe(id).await;
    a.submit(id, "plan this: private history").await;
    let shown = until_session(&original, |s| s.plan_review().is_some()).await;
    let review = shown.plan_review().unwrap();
    let yolo = a.request(id, Action::SetYolo(true)).await;
    assert!(matches!(yolo, Reply::Accepted { .. }), "{yolo:?}");
    let config = f.tmp.path().join("miso.toml");
    let saved = std::fs::read_to_string(&config).ok();
    let action = |review_id| Action::PlanDecision {
        session_id: id,
        review_id,
        decision: PlanDecision::Approve {
            context: BuildContext::Clear,
            note: Some(ApprovalNote::parse("small steps").unwrap()),
        },
    };
    let markdown = format!("/clear\n@missing.rs\n{}", "x".repeat(33_000));
    std::fs::write(&review.path, &markdown).unwrap();
    assert_eq!(
        a.request(id, action(review.review_id)).await,
        Reply::Failed {
            message: "The plan changed on disk. Read it again before deciding.".into()
        }
    );
    let refreshed = until_session(&original, |s| {
        s.plan_review()
            .is_some_and(|r| r.review_id != review.review_id)
    })
    .await;
    let decision = action(refreshed.plan_review().unwrap().review_id);
    let req = Uuid::new_v4();
    let req_b = Uuid::new_v4();
    let (left, right) = tokio::join!(
        a.request_with(req, id, decision.clone()),
        b.request_with(req_b, id, decision.clone())
    );
    assert!(matches!(
        (&left, &right),
        (Reply::Accepted { .. }, Reply::Rejected { .. })
            | (Reply::Rejected { .. }, Reply::Accepted { .. })
    ));
    let (winner, other, accepted, winner_req) = if matches!(left, Reply::Accepted { .. }) {
        (&mut a, &mut b, left, req)
    } else {
        (&mut b, &mut a, right, req_b)
    };
    assert_eq!(
        winner.request_with(winner_req, id, decision.clone()).await,
        accepted
    );
    let Some(Outcome::NewSession {
        session_id: Some(new),
    }) = outcome(&accepted)
    else {
        panic!("{accepted:?}")
    };

    assert!(matches!(
        other.request(id, decision).await,
        Reply::Rejected { .. }
    ));
    let new_root = f.probe(*new).await;
    let fresh = until_session(&new_root, |s| answered(s, "built")).await;
    assert_eq!(fresh.turns().len(), 2);
    assert_eq!(fresh.live().mode(), "code");
    assert!(fresh.yolo(), "the planning Session's Yolo Mode");
    assert!(!fresh.auto_approval());
    assert_eq!(
        fresh.turns()[0].as_user().unwrap().items()[0].plan(),
        Some(&ApprovedPlan {
            path: review.path.clone(),
            markdown: markdown.clone(),
            note: Some(ApprovalNote::parse("small steps").unwrap()),
        })
    );
    assert_eq!(std::fs::read_to_string(&config).ok(), saved);
    assert!(fresh.active_plan().is_none());
    assert_eq!(std::fs::read_to_string(&review.path).unwrap(), markdown);
    let requests = f.model.received_requests().await.unwrap();
    let input = requests
        .last()
        .unwrap()
        .body_json::<serde_json::Value>()
        .unwrap();
    let entry = requests[0].body_json::<serde_json::Value>().unwrap();
    assert!(
        entry["instructions"]
            .as_str()
            .unwrap()
            .contains("## Coding Mode")
    );
    let planning = requests[1].body_json::<serde_json::Value>().unwrap();
    let instructions = planning["instructions"].as_str().unwrap();
    assert!(instructions.contains("## Planning-Only Mode"));
    assert!(instructions.contains("request approval through the plan tool"));
    let code = input["instructions"].as_str().unwrap();
    assert!(code.contains("## Coding Mode"));
    assert!(!code.contains("## Planning-Only Mode"));
    assert!(!input["input"].to_string().contains("private history"));
    assert!(
        input["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.ends_with(&format!(
                    "{markdown}\n\n## Note from the user\n\nsmall steps"
                )) && s.contains(&review.path))),
        "{}",
        input["input"]
            .to_string()
            .chars()
            .take(400)
            .collect::<String>()
    );
    until_session(&original, |s| {
        s.active_plan().is_none()
            && !s.has_active_assistant_turn()
            && s.pending_plan_review().is_none()
    })
    .await;
    assert_eq!(f.roots().len(), 2);
    assert_eq!(
        requests.len(),
        4,
        "one entry, two planning calls and one destination call"
    );
    assert!(matches!(
        winner.submit(id, "old").await,
        Reply::Rejected { .. }
    ));
    assert!(matches!(
        other.submit(*new, "new").await,
        Reply::Rejected { .. }
    ));
    drop((new_root, original));
    a.leave().await;
    b.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_handoff_failed_start_keeps_the_only_terminal_and_allows_retry() {
    let f = Fixture::new(Script::Plan { fail_build: true }).await;
    let (mut client, id) = terminal(&f, OpenStart::New).await;
    client.submit(id, "plan this").await;
    let original = f.probe(id).await;
    let shown = until_session(&original, |s| s.plan_review().is_some()).await;
    drop(original);
    let review = shown.plan_review().unwrap();
    let action = Action::PlanDecision {
        session_id: id,
        review_id: review.review_id,
        decision: PlanDecision::Approve {
            context: BuildContext::Clear,
            note: None,
        },
    };
    let launch = f.launch();
    let moved = launch.with_file_name("offline");
    std::fs::rename(&launch, &moved).unwrap();
    let failure = client.request(id, action.clone()).await;
    std::os::unix::fs::symlink(&moved, &launch).unwrap();
    let redirected = client.request(id, action.clone()).await;
    std::fs::remove_file(&launch).unwrap();
    std::fs::rename(moved, launch).unwrap();
    assert!(matches!(redirected, Reply::Failed { .. }), "{redirected:?}");
    assert!(matches!(failure, Reply::Failed { .. }), "{failure:?}");
    let old = f.probe(id).await;
    let retained = crate::test_support::snapshot(&old).await;
    assert_eq!(retained.plan_review(), Some(review));
    assert_eq!(retained.active_plan(), shown.active_plan());
    drop(old);
    let reply = client.request(id, action).await;
    let Some(Outcome::NewSession {
        session_id: Some(new),
    }) = outcome(&reply)
    else {
        panic!("{reply:?}")
    };
    let destination = f.probe(*new).await;
    let failed = until_session(&destination, |s| s.live().error().is_some()).await;
    assert_eq!(failed.live().mode(), "code");
    assert_eq!(failed.turns().len(), 1);
    assert!(
        failed.turns()[0]
            .as_user()
            .unwrap()
            .text()
            .ends_with(&review.markdown)
    );
    assert!(matches!(
        client.submit(id, "old").await,
        Reply::Rejected { .. }
    ));
    drop(destination);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_handoff_refuses_an_external_default_before_launch() {
    let f = Fixture::new(Script::Plan { fail_build: false }).await;
    let (mut client, id) = terminal(&f, OpenStart::New).await;
    client.submit(id, "plan this").await;
    let original = f.probe(id).await;
    let shown = until_session(&original, |s| s.plan_review().is_some()).await;
    let review = shown.plan_review().unwrap();
    let action = Action::PlanDecision {
        session_id: id,
        review_id: review.review_id,
        decision: PlanDecision::Approve {
            context: BuildContext::Clear,
            note: None,
        },
    };
    until_session(&original, |s| {
        !s.has_active_assistant_turn() || s.is_parked()
    })
    .await;
    let config: miso_core::config::Config = toml::from_str(
        r#"
        model = "script/default"
        [providers.script]
        type = "acp"
        command = "/bin/sh"
        args = ["build.sh"]
        "#,
    )
    .unwrap();
    std::fs::write(f.launch().join("build.sh"), "/usr/bin/touch launched").unwrap();
    f.providers.reload(&config);
    let owner = f.registry.config_owner_for_test();
    let mut defaults = (*owner.follow().current().saved).clone();
    defaults.model = config.model;
    owner.save(miso_core::config::SettingKey::Model, |_, _| Ok(defaults));
    let failure = client.request(id, action.clone()).await;
    assert!(
        matches!(&failure, Reply::Failed {message} if message.contains("native")),
        "{failure:?}"
    );
    assert!(!f.launch().join("launched").exists());
    assert_eq!(f.roots(), [id]);
    drop(original);
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_handoff_that_cannot_save_the_build_runs_nothing_and_allows_retry() {
    let f = Fixture::new(Script::Plan { fail_build: false }).await;
    let (mut client, id) = terminal(&f, OpenStart::New).await;
    client.submit(id, "plan this").await;
    let original = f.probe(id).await;
    let shown = until_session(&original, |s| s.plan_review().is_some()).await;
    let review = shown.plan_review().unwrap();
    let action = Action::PlanDecision {
        session_id: id,
        review_id: review.review_id,
        decision: PlanDecision::Approve {
            context: BuildContext::Clear,
            note: None,
        },
    };
    // The next log opened is the fresh root's.
    miso_session::writer_faults_for_next_opened_log_under(f.tmp.path()).fail_next_serialize();

    let failure = client.request(id, action.clone()).await;
    assert!(matches!(failure, Reply::Failed { .. }), "{failure:?}");
    eventually("the fresh root stops", || f.roots() == [id]).await;
    assert_eq!(f.model.received_requests().await.unwrap().len(), 3);
    let retained = crate::test_support::snapshot(&original).await;
    assert_eq!(retained.plan_review(), Some(review));
    assert_eq!(retained.active_plan(), shown.active_plan());

    let reply = client.request(id, action).await;
    let Some(Outcome::NewSession {
        session_id: Some(new),
    }) = outcome(&reply)
    else {
        panic!("{reply:?}")
    };
    let destination = f.probe(*new).await;
    until_session(&destination, |s| answered(s, "built")).await;
    assert_eq!(f.model.received_requests().await.unwrap().len(), 4);
    drop((destination, original));
    client.leave().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_revise_leaves_the_review_waiting() {
    let f = Fixture::new(Script::Plan { fail_build: false }).await;
    let (mut client, id) = terminal(&f, OpenStart::New).await;
    client.submit(id, "plan this").await;
    let original = f.probe(id).await;
    let shown = until_session(&original, |s| s.plan_review().is_some()).await;
    let review = shown.plan_review().unwrap();
    let asked = f.model.received_requests().await.unwrap().len();
    let action = |decision| Action::PlanDecision {
        session_id: id,
        review_id: review.review_id,
        decision,
    };

    // No Client can build a blank Revise, so the line is written by hand.
    let request = Uuid::new_v4();
    let mut line = serde_json::to_value(ClientMessage {
        id: request,
        call: ClientCall::Request(RequestParams {
            session_id: id,
            action: action(PlanDecision::Dismiss),
        }),
    })
    .unwrap();
    line["params"]["action"]["PlanDecision"]["decision"] = json!({"Revise": " \n "});
    client.writer.send(&line).await.unwrap();
    let (answered, outcome) = client.recv().await;
    assert_eq!(answered, Some(request));
    assert!(
        matches!(outcome, Err(RpcError::InvalidParams(_))),
        "{outcome:?}"
    );
    let waiting = crate::test_support::snapshot(&original).await;
    assert_eq!(waiting.plan_review(), Some(review));
    assert_eq!(f.model.received_requests().await.unwrap().len(), asked);

    let reply = client.request(id, action(PlanDecision::Dismiss)).await;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    drop(original);
    client.leave().await;
    f.settle().await;
}

/// `/plan <task>` is a Mode change and then a submission, sent without waiting in between.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_sent_right_after_the_mode_change_runs_in_plan_mode() {
    let f = Fixture::new(instant("planned")).await;
    let (mut client, id) = f.open(OpenStart::New).await;

    for action in [Action::SetMode("plan".into()), submission("add a cache")] {
        let call = ClientCall::Request(RequestParams {
            session_id: id,
            action,
        });
        client.send(Uuid::new_v4(), call).await;
    }

    for _ in 0..2 {
        let (_, reply) = client.recv().await;
        assert!(
            matches!(reply, Ok(ServerResult::Reply(Reply::Accepted { .. }))),
            "{reply:?}"
        );
    }
    let probe = f.probe(id).await;
    until_session(&probe, |s| answered(s, "planned")).await;
    let requests = f.model.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let call = requests[0].body_json::<serde_json::Value>().unwrap();
    let instructions = call["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("## Planning-Only Mode"),
        "{instructions}"
    );
    assert!(!instructions.contains("## Coding Mode"));
    drop(probe);
    client.leave().await;
    f.settle().await;
}
