//! An idle loop reads no turns: passes over a Session that did not move answer from what the last
//! change left. The passes are driven by what wakes an idle root and leaves its turns alone.
use super::super::harness::RootOptions;
use super::super::submission_tests::{finished_call, pending_approval};
use super::*;
use crate::agent_loop::RootClose;
use crate::config_owner::ConfigOwner;
use crate::fake_providers::FakeProviders;
use miso_core::config::{ConfigState, ModelNames, ProviderTable, Setting, SettingKey};
use miso_core::protocol::Action;
use miso_session::FeedHandle;
use miso_tools::SharedAdmission;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::watch;

fn theme(session: &Session) -> Option<&str> {
    session.live().config().map(|c| c.saved.theme.as_str())
}

/// A root parked on an approval, which has work in its scheduler and calls under the gate.
#[tokio::test]
async fn a_parked_root_reads_no_turns_while_nothing_moves_them() {
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let shell = Arc::new(HoldTool::new("shell").approval(pending_approval()));
    let (seats, held) = watch::channel(1usize);
    let mut harness = LoopHarness::root_with_options(
        ChannelProvider(streams_tx),
        Arc::new(inert_provider()),
        vec![shell],
        RootOptions {
            close: Some(RootClose::new(held, Box::new(|| false))),
            ..RootOptions::default()
        },
    );
    harness.send(Action::SubmitComposer {
        text: "run it".into(),
        submission_id: miso_core::protocol::SubmissionId::new_v4(),
    });
    let stream = streams.recv().await.unwrap();
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        stream.send(event).unwrap();
    }
    harness
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    // A first save settles whatever the parking pass left to work out.
    harness.send(Action::SetSetting(Setting::Theme("dracula".into())));
    harness.session_until(|s| theme(s) == Some("dracula")).await;
    let read = harness.turn_reads.load(Ordering::Relaxed);
    assert!(read > 0, "the loop asked of the turns on the way here");

    for name in ["gruvbox", "solarized", "catppuccin"] {
        seats.send_modify(|seats| *seats += 1);
        harness.send(Action::SetSetting(Setting::Theme(name.into())));
        harness.session_until(|s| theme(s) == Some(name)).await;
    }

    assert_eq!(harness.turn_reads.load(Ordering::Relaxed), read);
}

/// Publishes a config with `name` as its theme, as a save by another root does, and waits for a
/// Client of this root to see it.
async fn publish_theme(owner: &ConfigOwner, feed: &mut Follower, name: &str) {
    let mut saved = (*owner.watch().borrow().saved).clone();
    saved.theme = name.into();
    owner.save(SettingKey::Theme, |_, _| Ok(saved));
    feed.session_until(|s| theme(s) == Some(name)).await;
}

/// The count once `owner` has published twice, and again after more publishes and seat changes.
async fn reads_across_idle_passes(
    owner: &ConfigOwner,
    feed: FeedHandle,
    seats: &watch::Sender<usize>,
    reads: &AtomicU64,
) -> (u64, u64) {
    let mut follower = Follower::attach(feed);
    publish_theme(owner, &mut follower, "dracula").await;
    let before = reads.load(Ordering::Relaxed);
    for name in ["gruvbox", "solarized", "catppuccin"] {
        seats.send_modify(|seats| *seats += 1);
        publish_theme(owner, &mut follower, name).await;
    }
    (before, reads.load(Ordering::Relaxed))
}

#[tokio::test]
async fn an_idle_acp_root_reads_no_turns_while_nothing_moves_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let provider = CallSettings::on_openai().model.provider();
    runtime.change(|draft| {
        let conversation = String::from("conversation").try_into().unwrap();
        draft
            .apply_decider(|s| s.bind_acp(provider, conversation))
            .unwrap();
        miso_session::add_turn(draft, "seed");
    });
    let model = miso_core::config::Config::on_openai().model;
    let state = ConfigState::for_test_on(model, Default::default(), &dir.path().join("miso.toml"));
    runtime.change(|draft| draft.live_mut().set_config(Arc::new(state.clone())));
    let owner = ConfigOwner::new(state, ProviderTable::built_in(), ModelNames::default());
    let (seats, held) = watch::channel(1usize);
    let (reads, feed) = (runtime.turn_reads(), runtime.feed_handle());
    let (commands, input) = mpsc::unbounded_channel();
    let mut config = LoopConfig::new(
        input,
        Err::<Box<dyn miso_core::acp::AcpClient>, String>("no agent".into()),
        runtime,
        Arc::new(ToolRegistry::default()),
    );
    config.wiring = LoopWiring::<ChannelProvider> {
        admission: Some(SharedAdmission::new(NonZeroUsize::new(1).unwrap())),
        provider_switch: Some(FakeProviders::switch(
            |_| Box::pin(async { Err(AgentError::Other("no provider to build".into())) }),
            Vec::new,
        )),
        config: Some(owner.follow()),
        close: Some(RootClose::new(held, Box::new(|| false))),
        ..LoopWiring::default()
    };
    let run = tokio::spawn(crate::agent_loop::acp::run(config));

    let (before, after) = reads_across_idle_passes(&owner, feed, &seats, &reads).await;
    assert!(before > 0, "the close check asked of the turns");
    assert_eq!(after, before);

    commands.send(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();
}
