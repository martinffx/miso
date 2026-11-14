//! `SetSetting` against the real root loop: it saves to `miso.toml` and publishes the result.
use super::harness::{ChannelProvider, LoopHarness};
use super::*;
use crate::config::{EnvLock, Setting, SettingKey};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

fn inert() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

fn root(locks: BTreeMap<SettingKey, EnvLock>) -> LoopHarness {
    LoopHarness::root_with_config(inert(), Arc::new(inert()), locks)
}

fn saved(session: &Session) -> Arc<crate::config::Settings> {
    session
        .live()
        .config()
        .expect("config published")
        .saved
        .clone()
}

fn save_error(session: &Session) -> Option<(SettingKey, String)> {
    let state = session.live().config().expect("config published");
    state.save_error.as_ref().map(|error| (**error).clone())
}

#[tokio::test]
async fn each_save_only_setting_is_written_and_published() {
    let mut harness = root(BTreeMap::new());
    let n = NonZeroUsize::new(7).unwrap();

    harness.send(Command::SetSetting(Setting::Theme("dracula".into())));
    harness.send(Command::SetSetting(Setting::LogLevel("debug".into())));
    harness.send(Command::SetSetting(Setting::MaxConcurrentAgents(n)));
    let session = harness
        .session_until(|s| saved(s).max_concurrent_agents == n)
        .await;

    let saved = saved(&session);
    assert_eq!(saved.theme, "dracula");
    assert_eq!(saved.log_level, "debug");
    let file = std::fs::read_to_string(harness.config_path()).unwrap();
    assert!(file.contains("theme = \"dracula\""), "{file}");
    assert!(file.contains("log_level = \"debug\""), "{file}");
    assert!(file.contains("max_concurrent = 7"), "{file}");
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn a_locked_key_is_refused_and_the_file_is_unchanged() {
    let lock = EnvLock {
        var: "MISO_THEME",
        value: "gruvbox".into(),
    };
    let mut harness = root(BTreeMap::from([(SettingKey::Theme, lock)]));

    harness.send(Command::SetSetting(Setting::Theme("dracula".into())));
    let session = harness.session_until(|s| s.live().error().is_some()).await;

    assert!(
        session
            .live()
            .error()
            .unwrap()
            .to_string()
            .contains("MISO_THEME")
    );
    assert_eq!(saved(&session).theme, "default");
    assert!(!harness.config_path().exists());
}

#[tokio::test]
async fn a_failed_save_sets_save_error_and_the_next_success_clears_it() {
    let mut harness = root(BTreeMap::new());
    std::fs::write(harness.config_path(), "= not toml").unwrap();

    harness.send(Command::SetSetting(Setting::Theme("dracula".into())));
    let session = harness.session_until(|s| save_error(s).is_some()).await;
    let (key, message) = save_error(&session).unwrap();
    assert_eq!(key, SettingKey::Theme);
    assert!(!message.is_empty());
    assert_eq!(saved(&session).theme, "default");

    std::fs::write(harness.config_path(), "mode = \"code\"\n").unwrap();
    harness.send(Command::SetSetting(Setting::Theme("dracula".into())));
    let session = harness.session_until(|s| save_error(s).is_none()).await;
    assert_eq!(saved(&session).theme, "dracula");
}

#[tokio::test]
async fn settings_the_agent_cannot_apply_yet_are_refused() {
    let mut harness = root(BTreeMap::new());

    harness.send(Command::SetSetting(Setting::Mode("plan".into())));
    let session = harness.session_until(|s| s.live().error().is_some()).await;

    assert!(
        session
            .live()
            .error()
            .unwrap()
            .to_string()
            .contains("not yet supported")
    );
    assert!(!harness.config_path().exists());
}

#[tokio::test]
async fn a_new_session_keeps_the_config() {
    let mut harness = root(BTreeMap::new());
    let first = harness.id;

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    let fresh = harness.session_until(|s| s.id() != first).await;

    assert!(fresh.live().config().is_some());
}

#[tokio::test]
async fn a_child_does_not_act_on_set_setting() {
    // Keep the provider's receiver alive so the child waits on its stream instead of exiting.
    let (tx, _requests) = mpsc::unbounded_channel();
    let mut child = LoopHarness::child(
        "inspect",
        ChannelProvider(tx),
        Vec::new(),
        crate::config::ToolLimits::default(),
    );

    child.send(Command::SetSetting(Setting::Theme("dracula".into())));
    child.send(Command::Cancel);
    let session = child.run_ended().await.ok();

    let session = session.unwrap_or_else(|| child.view().observe());
    assert!(session.live().error().is_none());
    assert!(session.live().config().is_none());
}
