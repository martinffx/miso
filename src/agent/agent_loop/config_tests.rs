//! `SetSetting` against the real root loop: it saves to `miso.toml` and publishes the result.
use super::harness::{ChannelProvider, HoldTool, LoopHarness, shown_model};
use super::provider_switch_tests::{
    Behaviour, FINISH_FIRST, Resolution, calls, error_text, inert_child, model, resolution_started,
    run_turn, submit, switching, switching_with_tools,
};
use super::submission_tests::pending_approval;
use super::*;
use crate::agent::types::Turn;
use crate::config::{EnvLock, Setting, SettingKey};
use crate::tool::Tool;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn inert() -> ChannelProvider {
    let (tx, _rx) = mpsc::unbounded_channel();
    ChannelProvider(tx)
}

fn root(locks: BTreeMap<SettingKey, EnvLock>) -> LoopHarness {
    LoopHarness::root_with_config(inert(), Arc::new(inert()), locks)
}

fn saved(session: &Session) -> Arc<crate::config::SavedDefaults> {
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

    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
    harness.send(Action::SetSetting(Setting::LogLevel("debug".into())));
    harness.send(Action::SetSetting(Setting::MaxConcurrentAgents(n)));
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
async fn a_directory_trust_decision_is_written_and_published() {
    use crate::config::{DirectoryTrust, TrustKey};
    let mut harness = root(BTreeMap::new());
    let key = TrustKey::new(std::path::Path::new("/work/app")).unwrap();

    harness.send(Action::SetSetting(Setting::ProjectTrust(
        key.clone(),
        DirectoryTrust::Trusted,
    )));
    let session = harness
        .session_until(|s| saved(s).projects.contains_key(&key))
        .await;

    assert_eq!(saved(&session).projects[&key], DirectoryTrust::Trusted);
    let file = std::fs::read_to_string(harness.config_path()).unwrap();
    assert!(
        file.contains("[projects.\"/work/app\"]\ntrust = \"trusted\""),
        "{file}"
    );
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn the_new_restart_only_keys_are_written_and_published() {
    use crate::config::ToolLimit;
    let mut harness = root(BTreeMap::new());
    let n = NonZeroUsize::new(77).unwrap();

    harness.send(Action::SetSetting(Setting::ToolLimit(
        ToolLimit::ReadLines,
        n,
    )));
    harness.send(Action::SetSetting(Setting::ShellRules(vec!["ls".into()])));
    let session = harness
        .session_until(|s| saved(s).tool_limits.get(ToolLimit::ReadLines) == n)
        .await;
    let session = if saved(&session).shell_rules.is_empty() {
        harness
            .session_until(|s| !saved(s).shell_rules.is_empty())
            .await
    } else {
        session
    };

    assert_eq!(saved(&session).shell_rules, ["ls"]);
    let file = file_text(&harness);
    assert!(file.contains("read_lines = 77"), "{file}");
    assert!(file.contains("shell = [\"ls\"]"), "{file}");
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn a_locked_key_is_refused_and_the_file_is_unchanged() {
    let lock = EnvLock {
        var: "MISO_THEME",
        value: "gruvbox".into(),
    };
    let mut harness = root(BTreeMap::from([(SettingKey::Theme, lock)]));

    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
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

    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
    let session = harness.session_until(|s| save_error(s).is_some()).await;
    let (key, message) = save_error(&session).unwrap();
    assert_eq!(key, SettingKey::Theme);
    assert!(!message.is_empty());
    assert_eq!(saved(&session).theme, "default");

    std::fs::write(harness.config_path(), "mode = \"code\"\n").unwrap();
    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
    let session = harness.session_until(|s| save_error(s).is_none()).await;
    assert_eq!(saved(&session).theme, "dracula");
}

/// Saves the theme and waits for it, so every earlier command has been fully handled.
async fn settle(harness: &mut LoopHarness) -> Session {
    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
    harness.session_until(|s| saved(s).theme == "dracula").await
}

fn file_text(harness: &LoopHarness) -> String {
    std::fs::read_to_string(harness.config_path()).unwrap_or_default()
}

#[tokio::test]
async fn an_unknown_mode_is_refused_and_nothing_is_saved() {
    let mut harness = root(BTreeMap::new());

    harness.send(Action::SetSetting(Setting::Mode("nonsense".into())));
    let session = harness.session_until(|s| s.live().error().is_some()).await;
    assert!(session.live().error().is_some());
    let session = settle(&mut harness).await;

    assert_eq!(saved(&session).mode, "code");
    assert!(file_text(&harness).contains("mode = \"code\""));
}

#[tokio::test]
async fn a_known_mode_applies_and_is_saved() {
    let mut harness = root(BTreeMap::new());

    harness.send(Action::SetSetting(Setting::Mode("plan".into())));
    let session = harness.session_until(|s| saved(s).mode == "plan").await;

    assert_eq!(session.live().mode(), "plan");
    assert!(file_text(&harness).contains("mode = \"plan\""));
}

/// Records the reasoning effort of each provider call and answers.
struct EffortProvider(Arc<std::sync::Mutex<Vec<Option<crate::agent::types::Effort>>>>);

impl Provider for EffortProvider {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &crate::agent::projection::PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = crate::provider::types::ProviderEvent> + Send>> {
        use crate::provider::types::{ProviderEvent, StopReason};
        self.0.lock().unwrap().push(settings.reasoning_effort);
        Box::pin(futures::stream::iter([
            ProviderEvent::TextDelta("ok".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]))
    }
}

#[tokio::test]
async fn reasoning_effort_applies_and_the_next_provider_call_carries_it() {
    use crate::agent::types::Effort;
    let efforts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut harness = LoopHarness::root_with_config(
        EffortProvider(efforts.clone()),
        Arc::new(inert()),
        BTreeMap::new(),
    );

    harness.send(Action::SetSetting(Setting::ReasoningEffort(Some(
        Effort::High,
    ))));
    harness
        .session_until(|s| saved(s).reasoning_effort == Some(Effort::High))
        .await;
    run_turn(&mut harness, "hello").await;

    assert_eq!(*efforts.lock().unwrap(), vec![Some(Effort::High)]);
    assert!(file_text(&harness).contains("reasoning_effort"));
}

#[tokio::test]
async fn an_idle_model_switch_applies_and_is_saved() {
    let picked = model("openrouter/moonshotai/kimi-k3");
    let mut s = switching(
        Behaviour::Answer,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );

    s.harness
        .send(Action::SetSetting(Setting::Model(picked.clone())));
    let session = s.harness.session_until(|x| saved(x).model == picked).await;

    assert_eq!(shown_model(&session), Some(picked.clone()));
    assert!(file_text(&s.harness).contains("kimi-k3"));
    run_turn(&mut s.harness, "hello").await;
    assert_eq!(calls(&s.log), vec![("switched", picked)]);
}

// The provider hangs on the turn's first call, so the loop is in the startup stream wait, not idle.
#[tokio::test]
async fn a_cross_provider_model_mid_turn_is_refused_and_nothing_is_saved() {
    let mut s = switching(
        Behaviour::Hang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    let before = saved(&s.harness.session()).model.clone();
    submit(&s.harness, "hello");
    tokio::time::timeout(Duration::from_secs(5), async {
        while calls(&s.log).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the provider was called");

    s.harness.send(Action::SetSetting(Setting::Model(model(
        "openrouter/moonshotai/kimi-k3",
    ))));
    assert_eq!(error_text(&mut s.harness).await, FINISH_FIRST);
    let session = settle(&mut s.harness).await;

    assert_eq!(s.resolutions.load(Ordering::SeqCst), 0);
    assert_eq!(saved(&session).model, before);
    assert!(file_text(&s.harness).contains(&format!("model = \"{before}\"")));
}

#[tokio::test]
async fn a_cross_provider_model_with_an_approval_pending_is_refused_and_nothing_is_saved() {
    let shell = Arc::new(HoldTool::new("shell").approval(pending_approval()));
    let mut s = switching_with_tools(
        Behaviour::CallShell,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
        vec![shell as Arc<dyn Tool>],
    );
    let before = saved(&s.harness.session()).model.clone();
    submit(&s.harness, "run it");
    s.harness
        .session_until(|session| !session.awaiting_approvals().is_empty())
        .await;

    s.harness.send(Action::SetSetting(Setting::Model(model(
        "openrouter/moonshotai/kimi-k3",
    ))));
    assert_eq!(error_text(&mut s.harness).await, FINISH_FIRST);
    let session = settle(&mut s.harness).await;

    assert_eq!(s.resolutions.load(Ordering::SeqCst), 0);
    assert_eq!(saved(&session).model, before);
    assert!(file_text(&s.harness).contains(&format!("model = \"{before}\"")));
}

#[tokio::test]
async fn reasoning_effort_while_streaming_applies_and_is_saved() {
    use crate::agent::types::Effort;
    let mut s = switching(
        Behaviour::TextThenHang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    submit(&s.harness, "hello");
    s.harness
        .session_until(|session| {
            matches!(session.turns().last().map(|turn| &**turn),
                Some(Turn::Assistant(t)) if t.response_text() == "partial")
        })
        .await;

    s.harness
        .send(Action::SetSetting(Setting::ReasoningEffort(Some(
            Effort::Low,
        ))));
    s.harness
        .session_until(|x| saved(x).reasoning_effort == Some(Effort::Low))
        .await;

    assert!(file_text(&s.harness).contains("reasoning_effort"));
}

#[tokio::test]
async fn a_cancel_right_after_a_setting_mid_stream_takes_effect_and_the_save_still_publishes() {
    let mut s = switching(
        Behaviour::TextThenHang,
        Resolution::Succeeds(Behaviour::Answer),
        inert_child(),
    );
    submit(&s.harness, "hello");
    s.harness
        .session_until(|session| session.has_active_assistant_turn())
        .await;

    s.harness
        .send(Action::SetSetting(Setting::Theme("dracula".into())));
    s.harness.send(s.harness.cancel_action());
    let session = s
        .harness
        .session_until(|x| saved(x).theme == "dracula" && !x.has_active_assistant_turn())
        .await;

    assert!(save_error(&session).is_none());
    assert!(file_text(&s.harness).contains("theme = \"dracula\""));
}

#[tokio::test]
async fn a_cancel_during_a_provider_switch_saves_nothing() {
    let mut s = switching(Behaviour::Answer, Resolution::Stalls, inert_child());
    let before = saved(&s.harness.session()).model.clone();

    s.harness.send(Action::SetSetting(Setting::Model(model(
        "openrouter/moonshotai/kimi-k3",
    ))));
    resolution_started(&s).await;
    s.harness.send(s.harness.cancel_action());
    let session = settle(&mut s.harness).await;

    assert_eq!(saved(&session).model, before);
    assert_eq!(
        shown_model(&session).map(|model| model.provider()),
        Some(before.provider())
    );
    assert!(file_text(&s.harness).contains(&format!("model = \"{before}\"")));
}

#[tokio::test]
async fn a_failed_provider_resolution_saves_nothing() {
    let mut s = switching(Behaviour::Answer, Resolution::Fails, inert_child());
    let before = saved(&s.harness.session()).model.clone();

    s.harness.send(Action::SetSetting(Setting::Model(model(
        "openrouter/moonshotai/kimi-k3",
    ))));
    error_text(&mut s.harness).await;
    let session = settle(&mut s.harness).await;

    assert_eq!(saved(&session).model, before);
    assert!(file_text(&s.harness).contains(&format!("model = \"{before}\"")));
}

#[tokio::test]
async fn a_new_session_keeps_the_config() {
    let mut harness = root(BTreeMap::new());
    let first = harness.id;

    harness.send(Action::SubmitComposer {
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

    child.send(Action::SetSetting(Setting::Theme("dracula".into())));
    child.send(child.cancel_action());
    let session = child.run_ended().await.ok();

    let session = session.unwrap_or_else(|| child.session());
    assert!(session.live().error().is_none());
    assert!(session.live().config().is_none());
}
