//! `/reload` and providers: what a new Session and an open one do when `[providers]` or a URL
//! override changed.

use super::*;
use crate::agent::protocol::{Action, Rejection, Reply, ReplySender};
use crate::config::{Config, Endpoint, ProviderDefinition, ProviderId};
use crate::daemon::test_support::{
    Fixture, Script, answered, eventually, instant, model, until_session,
};
use std::time::Duration;
use wiremock::MockServer;

/// Submits `text`, again while the loop refuses it because it is still rebuilding the provider: a
/// reload publishes its config before that rebuild ends.
async fn submit(attached: &Attached, text: &str) {
    let send = async {
        loop {
            let (reply, answered) = ReplySender::channel();
            let sent = attached.send(Command::Request {
                request_id: Uuid::new_v4(),
                session_id: attached.session_id(),
                reply,
                action: Action::SubmitComposer {
                    submission_id: Uuid::new_v4(),
                    text: text.into(),
                },
            });
            assert!(sent.is_ok(), "the root's loop takes the request");
            match answered.await.unwrap() {
                Reply::Accepted { .. } => return,
                Reply::Rejected {
                    reason: Rejection::SwitchInProgress,
                } => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                other => panic!("the submit was refused: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), send)
        .await
        .expect("the provider rebuild ends");
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// A config whose default model is `cf/model` on a configured profile named `cf`.
fn config_with_cf() -> Config {
    let mut config = Config::default();
    config.providers.with_definition(
        ProviderId::new("cf").unwrap(),
        ProviderDefinition::configured(
            "https://gateway.example/v1",
            Endpoint::Responses,
            "MISO_TEST_CF_TOKEN_UNSET",
        ),
    );
    config.model = "cf/model".parse().unwrap();
    config
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_added_by_reload_opens_a_new_session_on_its_default_model() {
    let f = Fixture::new(instant("answer")).await;

    f.registry
        .apply_reload(f.reloaded(config_with_cf()))
        .await
        .unwrap();
    let attached = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::default())
        .await
        .unwrap();

    let session = until_session(&attached, |_| true).await;
    assert_eq!(session.settings().model, "cf/model".parse().unwrap());
    // Its token variable is unset, so the Session opens and says what to set.
    let shown = session
        .live()
        .error()
        .expect("the missing token is shown")
        .to_string();
    assert!(shown.contains("MISO_TEST_CF_TOKEN_UNSET"), "{shown}");
    drop(attached);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_agent_model_in_the_file_is_kept_by_reload_for_open_and_new_sessions() {
    let f = Fixture::new(instant("answer")).await;
    let opus = "claude-agent/claude-opus-5-5".parse().unwrap();
    let open = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::default())
        .await
        .unwrap();
    std::fs::write(
        f.tmp.path().join("miso.toml"),
        "model = \"claude-agent/claude-opus-5-5\"\n",
    )
    .unwrap();

    f.registry.reload().await.unwrap();

    until_session(&open, |s| s.settings().model == opus).await;
    let new = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::default())
        .await
        .unwrap();
    let session = until_session(&new, |_| true).await;
    assert_eq!(session.settings().model, opus);
    drop((open, new));
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_file_changes_nothing_and_the_old_table_keeps_working() {
    let f = Fixture::new(instant("answer")).await;
    std::fs::write(
        f.tmp.path().join("miso.toml"),
        "model = \"cf/model\"\n[providers.cf]\nurl = \"not a url\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();

    let error = f.registry.reload().await.unwrap_err();

    assert!(error.contains("providers.cf"), "{error}");
    let attached = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::default())
        .await
        .unwrap();
    let session = until_session(&attached, |_| true).await;
    assert_eq!(session.settings().model, Config::on_openai().model);
    drop(attached);
    f.settle().await;
}

/// A Session on OpenRouter calling server `a`, and a second server `b` to move it to.
async fn session_on_a(script_a: Script) -> (Fixture, MockServer, MockServer, Attached) {
    let a = model(script_a).await;
    let b = model(instant("from b")).await;
    let f = Fixture::on_openrouter_at(&a.uri()).await;
    let attached = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::default())
        .await
        .unwrap();
    (f, a, b, attached)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_session_on_an_edited_provider_sends_its_next_call_to_the_new_url() {
    let (f, a, b, attached) = session_on_a(instant("from a")).await;
    submit(&attached, "one").await;
    until_session(&attached, |s| answered(s, "from a")).await;

    f.registry
        .apply_reload(f.reloaded(Fixture::openrouter_config(&b.uri())))
        .await
        .unwrap();
    let published = f.registry.config_state_for_test();
    until_session(&attached, |s| {
        s.live()
            .config()
            .is_some_and(|c| Arc::ptr_eq(c, &published))
    })
    .await;
    submit(&attached, "two").await;
    until_session(&attached, |s| answered(s, "from b")).await;

    assert_eq!((requests(&a).await, requests(&b).await), (1, 1));
    drop(attached);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_turn_keeps_its_provider_and_a_later_reload_picks_up_the_change() {
    let (f, a, b, attached) = session_on_a(Script::Text {
        text: "from a",
        delay: Duration::from_millis(1500),
    })
    .await;
    submit(&attached, "one").await;
    eventually("the turn reached a", || {
        futures::executor::block_on(requests(&a)) == 1
    })
    .await;

    // The definition changes while the turn runs: the turn finishes on `a`.
    f.registry
        .apply_reload(f.reloaded(Fixture::openrouter_config(&b.uri())))
        .await
        .unwrap();
    let published = f.registry.config_state_for_test();
    until_session(&attached, |s| {
        s.live()
            .config()
            .is_some_and(|c| Arc::ptr_eq(c, &published))
    })
    .await;
    until_session(&attached, |s| answered(s, "from a")).await;
    assert_eq!(requests(&b).await, 0);

    // The file did not change again, so this reload names no provider; the Session still
    // remembers that its own is out of date.
    f.registry
        .apply_reload(f.reloaded(Fixture::openrouter_config(&b.uri())))
        .await
        .unwrap();
    let published = f.registry.config_state_for_test();
    until_session(&attached, |s| {
        s.live()
            .config()
            .is_some_and(|c| Arc::ptr_eq(c, &published))
    })
    .await;
    submit(&attached, "two").await;
    until_session(&attached, |s| answered(s, "from b")).await;

    assert_eq!((requests(&a).await, requests(&b).await), (1, 1));
    drop(attached);
    f.settle().await;
}
