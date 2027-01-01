use super::*;
use miso_core::config::SettingKey;

#[tokio::test]
async fn acp_disconnecting_during_startup_reaps_the_unbound_process() {
    disconnect_during_startup(Startup::Open).await;
}

#[tokio::test]
async fn acp_disconnecting_after_a_pipelined_call_abandons_startup() {
    disconnect_during_startup(Startup::PipelinedOpen).await;
}

#[tokio::test]
async fn acp_disconnecting_during_clear_abandons_startup() {
    disconnect_during_startup(Startup::Clear).await;
}

enum Startup {
    Open,
    PipelinedOpen,
    Clear,
}

async fn disconnect_during_startup(start: Startup) {
    let f = Fixture::new(instant("native")).await;
    let mut c = f.connect();
    c.hello().await;
    let open = ClientCall::Open(OpenParams {
        start: OpenStart::New,
        cwd: f.launch(),
        env: BTreeMap::from([("SHELL".into(), "/bin/sh".into())]),
    });
    let opening = match start {
        Startup::Clear => ClientCall::Request(RequestParams {
            session_id: c.open(OpenStart::New).await,
            action: submission("/clear"),
        }),
        Startup::Open | Startup::PipelinedOpen => open.clone(),
    };
    let config: miso_core::config::Config = toml::from_str(
        r#"
        model = "script/default"
        [providers.script]
        type = "acp"
        command = "/bin/sh"
        args = ["hung.sh"]
        "#,
    )
    .unwrap();
    f.providers.reload(&config);
    let owner = f.registry.config_owner_for_test();
    let mut defaults = (*owner.follow().current().saved).clone();
    defaults.model = config.model;
    owner.save(SettingKey::Model, |_, _| Ok(defaults));
    std::fs::write(
        f.launch().join("hung.sh"),
        r#"
echo $$ > pid
while IFS= read -r line; do
    echo "$line" >> sent
    /bin/sleep 15
done
"#,
    )
    .unwrap();
    c.send(Uuid::new_v4(), opening).await;
    eventually("CLI sees initialize", || f.launch().join("sent").exists()).await;
    if matches!(start, Startup::PipelinedOpen) {
        c.send(
            Uuid::new_v4(),
            ClientCall::Hello(HelloParams::ours(test_build_id())),
        )
        .await;
    }
    let pid = std::fs::read_to_string(f.launch().join("pid")).unwrap();
    drop((c.writer, c.reader));
    tokio::time::timeout(Duration::from_secs(3), c.served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    eventually("the CLI exits", || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    })
    .await;
    assert!(
        !std::fs::read_to_string(f.launch().join("sent"))
            .unwrap()
            .contains("session/prompt")
    );
    std::fs::write(
        f.launch().join("hung.sh"),
        r#"
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
      *'"session/new"'*) result='{"sessionId":"external"}' ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
"#,
    )
    .unwrap();
    let mut fresh = f.connect();
    fresh.hello().await;
    let opening_id = Uuid::new_v4();
    fresh.send(opening_id, open).await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for id in [first, second] {
        fresh
            .send(id, ClientCall::Hello(HelloParams::ours(test_build_id())))
            .await;
    }
    assert!(
        matches!(fresh.recv().await, (Some(id), Ok(ServerResult::Opened(_))) if id == opening_id)
    );
    for expected in [first, second] {
        assert!(
            matches!(fresh.recv().await, (Some(id), Ok(ServerResult::Hello(_))) if id == expected)
        );
    }
    drop(fresh);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_moves_only_the_caller_and_only_after_the_cli_confirms_the_model() {
    use miso_core::config::{ModelId, Setting};
    let f = Fixture::new(instant("native")).await;
    let (mut caller, original) = f.open(OpenStart::New).await;
    let (mut other, _) = f.open(OpenStart::Resume { id: original }).await;
    let table = r#"[providers.script]
type = "acp"
command = "/bin/sh"
args = ["pick.sh"]"#;
    let config: miso_core::config::Config = toml::from_str(table).unwrap();
    let original_default = f.registry.config_state_for_test().effective_model();
    let mut config = config;
    config.model = original_default.clone();
    std::fs::write(
        &f.registry.config_state_for_test().path,
        format!("model = \"{original_default}\"\n{table}"),
    )
    .unwrap();
    f.registry.apply_reload(f.reloaded(config)).await.unwrap();
    std::fs::write(f.launch().join("pick.sh"), r#"
while IFS= read -r line; do
    echo "$line" >> requests
    id=$(printf '%s\n' "$line" | /usr/bin/sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
      *'"session/new"'*) result='{"sessionId":"external","configOptions":[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"one","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]}' ;;
      *'"session/set_config_option"'*) result='{"configOptions":[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"two","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]}' ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
"#).unwrap();
    let model = |id: &str| id.parse::<ModelId>().unwrap();
    let bad = caller
        .request(original, Action::SetModel(model("script/missing")))
        .await;
    assert!(
        matches!(&bad, Reply::Failed { message } if message.contains("advertise")),
        "{bad:?}"
    );
    assert_eq!(
        outcome(&caller.submit(original, "still here").await),
        Some(&Outcome::UserTurn)
    );
    let req = Uuid::new_v4();
    let pick = Action::SetModel(model("script/two"));
    let reply = caller.request_with(req, original, pick.clone()).await;
    let Some(Outcome::NewSession {
        session_id: Some(next),
    }) = outcome(&reply)
    else {
        panic!("{reply:?}")
    };
    assert_ne!(*next, original);
    assert_eq!(caller.request_with(req, original, pick).await, reply);
    let probe = f.probe(*next).await;
    until_session(&probe, |s| s.settings().model == model("script/two")).await;
    assert_eq!(
        f.registry.config_state_for_test().effective_model(),
        original_default
    );
    assert_eq!(
        outcome(&other.submit(original, "keep working").await),
        Some(&Outcome::UserTurn)
    );
    let rejected = caller
        .request(*next, Action::SetModel(model("script/one")))
        .await;
    assert!(
        matches!(&rejected, Reply::Failed { message } if message.contains("confirm")),
        "{rejected:?}"
    );
    let invalid = caller
        .request(*next, Action::SetModel(model("script/unknown")))
        .await;
    assert!(
        matches!(&invalid, Reply::Failed { message } if message.contains("advertise")),
        "{invalid:?}"
    );
    let saved = caller
        .request(
            *next,
            Action::SetSetting(Setting::Model(model("script/two"))),
        )
        .await;
    assert!(matches!(saved, Reply::Accepted { .. }), "{saved:?}");
    eventually("save confirmed model", || {
        f.registry.config_state_for_test().effective_model() == model("script/two")
    })
    .await;
    f.registry
        .apply_reload(f.reloaded(Default::default()))
        .await
        .unwrap();
    let after_reload = caller
        .request(*next, Action::SetModel(model("script/one")))
        .await;
    assert!(
        matches!(after_reload, Reply::Failed { .. }),
        "{after_reload:?}"
    );
    let native = caller
        .request(*next, Action::SetModel(model("gone/missing")))
        .await;
    assert!(matches!(native, Reply::Failed { .. }), "{native:?}");
    until_session(&probe, |s| s.settings().model == model("script/two")).await;
    let sent = std::fs::read_to_string(f.launch().join("requests")).unwrap();
    assert_eq!(sent.matches("session/new").count(), 2, "{sent}");
    assert_eq!(
        sent.matches("session/set_config_option").count(),
        2,
        "{sent}"
    );
    drop(probe);
    caller.leave().await;
    other.leave().await;
    f.settle().await;
}
