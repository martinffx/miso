//! `/plan`: what it sends, and what becomes of the typed text.

use super::*;
use miso_ui_store::test_support::ActionReceiver;

fn plan_mode() -> Action {
    Action::SetMode("plan".into())
}

/// Types `text` and presses Enter; returns what was sent.
fn enter(stores: &Stores, rx: &mut ActionReceiver, text: &str) -> (bool, Vec<Action>) {
    stores
        .composer
        .borrow_mut()
        .edit(text, text.chars().count());
    let sent = send(stores, text);
    (sent, std::iter::from_fn(|| rx.try_recv().ok()).collect())
}

fn draft(stores: &Stores) -> String {
    stores.composer.borrow().draft().to_string()
}

#[test]
fn bare_plan_sends_only_the_mode_and_settles_the_draft() {
    for text in ["/plan", "/plan   ", "/plan \n\t\n"] {
        let (stores, mut rx) = stores();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(sent, "{text:?}");
        assert_eq!(actions, [plan_mode()], "{text:?}");
        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert_eq!(draft(&stores), "", "{text:?}");
    }
}

#[test]
fn a_task_is_sent_after_the_mode_as_an_ordinary_message_would_be() {
    for (text, task) in [
        ("/plan add a cache", "add a cache"),
        ("/plan\nfirst\n\nsecond @a.rs\n", "first\n\nsecond @a.rs\n"),
        ("/plan /tmp/x is full", "/tmp/x is full"),
        ("/plan /review @a.rs", "/review @a.rs"),
        ("/plan /skill:clear", "/skill:clear"),
    ] {
        let (stores, mut rx) = stores();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(sent, "{text:?}");
        assert!(
            matches!(
                actions.as_slice(),
                [mode, Action::SubmitComposer { text: sent, .. }]
                    if *mode == plan_mode() && sent == task
            ),
            "{text:?}: {actions:?}"
        );
        assert!(awaiting(stores.agent.borrow().state()).is_some());
        assert_eq!(draft(&stores), text, "it stays until the Agent accepts it");
    }
}

/// The Agent would act on these instead of reading them: `/clear` would drop the Session.
#[test]
fn a_built_in_as_the_task_is_refused_and_keeps_the_draft() {
    for text in ["/plan /clear", "/plan /quit", "/plan /model x", "/plan /"] {
        let (stores, mut rx) = stores();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(!sent, "{text}");
        assert!(actions.is_empty(), "{text}: {actions:?}");
        assert_eq!(draft(&stores), text);
        assert!(!stores.ui.borrow().select(quit), "{text}");
        let props = activity_props(&stores.agent, &stores.ui, &stores.turn);
        assert_eq!(
            props.text(),
            "error: a command cannot be a plan task",
            "{text}"
        );
    }
}

#[test]
fn a_gone_agent_keeps_the_draft() {
    for text in ["/plan", "/plan add a cache"] {
        let (stores, mut rx) = stores();
        stores.disconnect();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(!sent, "{text}");
        assert!(actions.is_empty(), "{text}: {actions:?}");
        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert_eq!(draft(&stores), text);
        let props = activity_props(&stores.agent, &stores.ui, &stores.turn);
        assert_eq!(
            props.text(),
            format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
        );
    }
}

#[test]
fn nothing_is_sent_while_a_submission_awaits() {
    let (stores, mut rx) = stores();
    enter(&stores, &mut rx, "hello");

    let (sent, actions) = enter(&stores, &mut rx, "/plan add a cache");

    assert!(!sent);
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(draft(&stores), "/plan add a cache");
}

/// `/plan` is for this Session, as Shift+Tab is: with a config that `/mode` would save to, it
/// still sends no `SetSetting`. In Plan Mode already, it asks for Plan Mode again.
#[test]
fn the_mode_is_not_saved_and_is_asked_for_even_when_in_force() {
    let mut fixture = miso_ui_store::test_support::LiveFixture::new();
    let config = miso_core::config::ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        std::path::Path::new("/cfg/miso.toml"),
    );
    fixture.live.change(|draft| {
        draft.live_mut().set_config(std::sync::Arc::new(config));
        draft.emit(miso_core::types::LiveChange::Mode("plan".into()));
    });
    let mut rx = fixture.receiver();
    let stores = Stores {
        agent: Shared::new(fixture.store()),
        ui: Shared::default(),
        turn: Shared::default(),
        composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
        wire: fixture.wire.clone(),
    };
    stores.agent.borrow_mut().pin_root();

    let (_, actions) = enter(&stores, &mut rx, "/plan");

    assert_eq!(actions, [plan_mode()]);
}

/// As Shift+Tab and a message do then: the Mode is for the next call, and the task steers.
#[test]
fn a_task_sent_while_a_turn_runs_is_sent_the_same_way() {
    let mut fixture = miso_ui_store::test_support::LiveFixture::new();
    fixture.edit(|session| miso_core::types::apply_start_assistant_turn(session).unwrap());
    let mut rx = fixture.receiver();
    let stores = Stores {
        agent: Shared::new(fixture.store()),
        ui: Shared::default(),
        turn: Shared::default(),
        composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
        wire: fixture.wire.clone(),
    };
    stores.agent.borrow_mut().pin_root();

    let (_, actions) = enter(&stores, &mut rx, "/plan add a cache");

    assert!(
        matches!(
            actions.as_slice(),
            [mode, Action::SubmitComposer { .. }] if *mode == plan_mode()
        ),
        "{actions:?}"
    );
}
