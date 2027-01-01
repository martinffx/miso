use super::*;
use miso_core::config::SettingKey;

#[tokio::test]
async fn acp_disconnecting_during_startup_reaps_the_unbound_process() {
    let f = Fixture::new(instant("native")).await;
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
    let mut c = f.connect();
    c.hello().await;
    c.send(
        Uuid::new_v4(),
        ClientCall::Open(OpenParams {
            start: OpenStart::New,
            cwd: f.launch(),
            env: BTreeMap::from([("SHELL".into(), "/bin/sh".into())]),
        }),
    )
    .await;
    eventually("CLI sees initialize", || f.launch().join("sent").exists()).await;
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
    let (fresh, _) = f.open(OpenStart::New).await;
    drop(fresh);
    f.settle().await;
}
