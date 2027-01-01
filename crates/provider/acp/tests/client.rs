mod support;

use miso_core::project::ClientEnv;
use miso_provider_acp::AcpClient;
use std::fs;
use support::Agent;

#[tokio::test]
async fn the_agents_exit_revokes_the_relay_even_when_the_client_is_still_open() {
    use miso_core::acp::{AcpClient as _, Delegation, Relay};
    use tokio::sync::{mpsc, oneshot, watch};
    let agent = Agent::new();
    let (lease, revoked) = oneshot::channel();
    let env = ClientEnv::from_vars([("PATH", "/usr/bin:/bin"), ("SCENARIO", "die")]);
    let (_, available) = watch::channel(false);
    let (_, calls) = mpsc::channel(1);
    let relay = Relay {
        executable: "/test/miso".into(),
        socket: "/tmp/example.socket".into(),
        secret: agent
            .cwd()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        lease,
    };
    let client = AcpClient::main(
        &agent.profile("sh"),
        agent.cwd(),
        &env,
        "default",
        None,
        Some((relay, Delegation { available, calls })),
    )
    .await
    .unwrap();
    let (tx, _rx) = mpsc::channel(8);
    assert!(client.prompt("task".into(), tx).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), revoked)
            .await
            .expect("lease still held after CLI exit")
            .is_err()
    );
    client.close().await;
}

#[tokio::test]
async fn only_main_offers_the_relay_and_an_ignored_offer_is_unavailable() {
    use miso_core::acp::{Delegation, Relay};
    use tokio::sync::{mpsc, oneshot, watch};
    for recorded in [
        None,
        Some(miso_core::types::AcpSessionId::try_from("opaque".to_owned()).unwrap()),
    ] {
        let agent = Agent::new();
        let (lease, revoked) = oneshot::channel();
        let env = ClientEnv::from_vars([("PATH", "/usr/bin:/bin"), (Relay::KEY, "untrusted")]);
        let (available, status) = watch::channel(false);
        let (_, calls) = mpsc::channel(1);
        let expected = agent.cwd().file_name().unwrap().to_string_lossy();
        let relay = Relay {
            executable: "/test/miso".into(),
            socket: "/tmp/example.socket".into(),
            secret: expected.to_string(),
            lease,
        };
        let mut client = AcpClient::main(
            &agent.profile("sh"),
            agent.cwd(),
            &env,
            "default",
            recorded.as_ref(),
            Some((
                relay,
                Delegation {
                    available: status,
                    calls,
                },
            )),
        )
        .await
        .unwrap();
        let feed = miso_core::acp::AcpClient::take_delegation(&mut client).unwrap();
        assert!(!*feed.available.borrow());
        assert!(!client.conversation().capabilities.delegation);
        assert!(!available.is_closed());
        let requests = agent.requests();
        let servers = requests[1]["params"]["mcpServers"].as_array().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["command"], "/test/miso");
        assert_eq!(
            servers[0]["args"],
            serde_json::json!([Relay::COMMAND, "/tmp/example.socket"])
        );
        assert_eq!(
            servers[0]["env"],
            serde_json::json!([{"name":Relay::KEY,"value":expected}])
        );
        client.close().await;
        assert!(revoked.await.is_err());
    }
}

#[tokio::test]
async fn recovery_prefers_resume_and_never_opens_a_replacement() {
    let id = miso_core::types::AcpSessionId::try_from("opaque 42".to_owned()).unwrap();
    for scenario in ["ok", "expired", "unsupported"] {
        let agent = Agent::new();
        let env = ClientEnv::from_vars([("SCENARIO", scenario), ("PATH", "/usr/bin:/bin")]);
        let result =
            AcpClient::reopen(&agent.profile("sh"), agent.cwd(), &env, "default", &id).await;
        if scenario == "ok" {
            let client = result.unwrap();
            assert_eq!(client.conversation().session_id, id);
            assert_eq!(client.conversation().capabilities.models, ["one", "two"]);
            client.close().await;
        } else {
            let error = result.err().unwrap();
            assert!(error.contains("sh") && error.contains("reopen"), "{error}");
            if scenario == "expired" {
                assert!(error.contains("expired"), "{error}");
            }
            assert!(!error.contains("private") && !error.contains("opaque"));
        }
        let requests = agent.requests();
        if scenario == "unsupported" {
            assert_eq!(requests.len(), 1);
        } else {
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1]["method"], "session/resume");
            assert_eq!(requests[1]["params"]["sessionId"], "opaque 42");
            assert_eq!(requests[1]["params"]["cwd"], agent.cwd().to_str().unwrap());
        }
        agent.reaped();
    }
}

#[tokio::test]
async fn launches_in_the_workspace_and_leaves_default_to_the_agent() {
    let agent = Agent::new();
    let client = agent.start("ok", "default").await.unwrap();
    let conversation = client.conversation();
    assert_eq!(conversation.session_id.as_str(), "external");
    assert_eq!(conversation.capabilities.models, ["one", "two"]);
    assert_eq!(
        conversation.capabilities.current_model.as_deref(),
        Some("one")
    );
    assert!(conversation.capabilities.load);
    assert!(conversation.capabilities.resume);
    client.close().await;
    assert_eq!(
        fs::read_to_string(agent.cwd().join("argv")).unwrap(),
        "$(touch injected) * ' literal"
    );
    assert!(!agent.cwd().join("injected").exists());
    let requests = agent.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["method"], "initialize");
    assert_eq!(requests[0]["params"]["protocolVersion"], 1);
    assert_eq!(requests[1]["method"], "session/new");
    assert_eq!(requests[1]["params"]["cwd"], agent.cwd().to_str().unwrap());
    assert_eq!(requests[1]["params"]["mcpServers"], serde_json::json!([]));
    assert!(agent.cwd().join("eof").exists());
    agent.reaped();
}

#[tokio::test]
async fn only_sets_an_advertised_model_and_checks_the_confirmation() {
    let agent = Agent::new();
    let client = agent.start("changed", "two").await.unwrap();
    assert_eq!(
        client.conversation().capabilities.current_model.as_deref(),
        Some("two")
    );
    client.close().await;
    let requests = agent.requests();
    assert_eq!(requests[2]["method"], "session/set_config_option");
    assert_eq!(
        requests[2]["params"],
        serde_json::json!({"sessionId":"external","configId":"picker","value":"two"})
    );

    for (scenario, model, count) in [
        ("ok", "absent", 2),
        ("plain", "two", 2),
        ("ignored", "two", 3),
    ] {
        let agent = Agent::new();
        let err = agent.start(scenario, model).await.err().unwrap();
        assert!(err.contains("model"), "{err}");
        assert_eq!(agent.requests().len(), count);
        agent.reaped();
    }
}

#[tokio::test]
async fn reports_the_cli_and_stops_without_printing_diagnostics_or_retrying() {
    for (scenario, count) in [
        ("exit", 1),
        ("wrong-id", 1),
        ("malformed", 1),
        ("version", 1),
        ("blank", 2),
        ("login", 2),
    ] {
        let agent = Agent::new();
        let err = agent.start(scenario, "default").await.err().unwrap();
        assert!(err.contains("sh"), "{err}");
        assert!(!err.contains("private"), "{err}");
        if scenario == "login" {
            assert!(err.contains("sign in"), "{err}");
        }
        assert_eq!(agent.requests().len(), count);
        agent.reaped();
    }
}

#[tokio::test]
async fn reaps_an_agent_that_ignores_eof() {
    let agent = Agent::new();
    let client = agent.start("stuck", "default").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), client.close())
        .await
        .expect("shutdown hung");
    agent.reaped();
}

#[tokio::test]
async fn foreign_and_ambiguous_permissions_are_cancelled_before_the_user_can_choose() {
    use miso_core::acp::{AcpClient as _, Update};
    let agent = Agent::new();
    let client = agent.start("permission", "default").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let prompt = client.prompt("task".into(), tx);
    let answer = async {
        let Some(Update::Permission(request)) = rx.recv().await else {
            panic!("expected a choice")
        };
        assert_eq!(request.title, "Try");
        assert_eq!(request.options.len(), 1);
        assert!(!client.answer(request.id, Some("forged".into())).await);
        assert!(client.answer(request.id, Some("run".into())).await);
        assert!(!client.answer(request.id, Some("run".into())).await);
        assert_eq!(rx.recv().await, None);
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(prompt, answer)
    })
    .await
    .unwrap();
    result.unwrap();
    client.close().await;
    let sent = agent.requests();
    for id in [70, 71] {
        assert_eq!(
            sent.iter().find(|line| line["id"] == id).unwrap()["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }
    assert_eq!(
        sent.iter().find(|line| line["id"] == 72).unwrap()["result"]["outcome"]["optionId"],
        "run"
    );
}

#[tokio::test]
async fn identifies_a_missing_executable() {
    let agent = Agent::new();
    let error = AcpClient::start(
        &agent.profile("missing-cli"),
        agent.cwd(),
        &ClientEnv::default(),
        "default",
    )
    .await
    .err()
    .unwrap();
    assert!(error.contains("missing-cli"), "{error}");
}

#[tokio::test]
async fn only_the_prompted_conversation_streams_in_wire_order() {
    use miso_core::acp::{AcpClient as _, Update};
    use miso_core::types::{ActivityUpdate, ExternalStatus};
    let agent = Agent::new();
    let client = agent.start("stream", "default").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    client.prompt("task".into(), tx).await.unwrap();
    assert_eq!(rx.recv().await, Some(Update::Thought("thinking".into())));
    assert_eq!(
        rx.recv().await,
        Some(Update::Activity(ActivityUpdate {
            call_id: "1".into(),
            title: Some("subagent".into()),
            status: Some(ExternalStatus::Pending),
            output: Some(String::new())
        }))
    );
    assert_eq!(
        rx.recv().await,
        Some(Update::Activity(ActivityUpdate {
            call_id: "1".into(),
            title: None,
            status: Some(ExternalStatus::Completed),
            output: Some("output".into())
        }))
    );
    assert_eq!(rx.recv().await, Some(Update::Text("done".into())));
    assert_eq!(rx.recv().await, None);
    client.close().await;
}

#[tokio::test]
async fn a_prompt_login_failure_names_the_cli_and_keeps_diagnostics_private() {
    use miso_core::acp::AcpClient as _;
    let agent = Agent::new();
    let client = agent.start("prompt-login", "default").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let error = client.prompt("private task".into(), tx).await.unwrap_err();
    assert!(error.starts_with("sh: "), "{error}");
    assert!(error.contains("sign in"), "{error}");
    assert!(!error.contains("private"), "{error}");
    assert_eq!(rx.recv().await, None);
    client.close().await;
    assert_eq!(agent.requests().len(), 3);
    agent.reaped();
}

#[tokio::test]
async fn a_helper_holding_stdout_open_cannot_delay_exit_or_hide_a_final_reply() {
    use miso_core::acp::AcpClient as _;
    for scenario in ["inherited-pipe", "final-reply"] {
        let agent = Agent::new();
        let client = agent.start(scenario, "default").await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let result = client.prompt("task".into(), tx).await;
            assert_eq!(result.is_ok(), scenario == "final-reply", "{result:?}");
            assert_eq!(rx.recv().await, None);
            client.close().await;
        })
        .await
        .expect("agent exit waited for its helper");
        agent.reaped();
    }
}

#[tokio::test]
async fn a_failed_prompt_closes_its_stream() {
    use miso_core::acp::AcpClient as _;
    for scenario in ["die", "malformed-stop"] {
        let agent = Agent::new();
        let client = agent.start(scenario, "default").await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.prompt("task".into(), tx),
        )
        .await
        .expect("prompt hung")
        .unwrap_err();
        assert_eq!(rx.recv().await, None);
        client.close().await;
    }
}

#[tokio::test]
async fn closing_a_client_bounds_blocked_writes_and_stops_helpers() {
    use miso_core::acp::AcpClient as _;
    use std::time::Duration;
    let agent = Agent::new();
    let client = agent.start("blocked", "default").await.unwrap();
    let (tx, _) = tokio::sync::mpsc::channel(8);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(200),
            client.prompt("x".repeat(2_000_000), tx)
        )
        .await
        .is_err()
    );
    tokio::time::timeout(Duration::from_secs(4), client.close())
        .await
        .unwrap();
    agent.reaped();

    let helper = Agent::new();
    helper
        .start("helper", "default")
        .await
        .unwrap()
        .close()
        .await;
    helper.reaped();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!helper.cwd().join("escaped").exists());
}

#[tokio::test]
async fn a_withdrawn_permission_cannot_be_granted() {
    use miso_core::acp::{AcpClient as _, Update};
    let agent = Agent::new();
    let client = agent.start("withdraw", "default").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let response = client.prompt("task".into(), tx);
    let answer = async {
        let Some(Update::Permission(request)) = rx.recv().await else {
            panic!("missing permission")
        };
        let removed = rx.recv().await;
        assert_eq!(removed, Some(Update::Withdraw(request.id)));
        assert!(!client.answer(request.id, Some("run".into())).await);
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(response, answer)
    })
    .await
    .unwrap();
    result.unwrap();
    client.close().await;
    assert!(
        agent
            .requests()
            .iter()
            .all(|r| r["result"]["outcome"]["outcome"] != "selected")
    );
}
