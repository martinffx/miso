use super::*;
use crate::config::{Config, LoadedConfig};
use crate::protocol::ReloadParams;

fn loaded_config() -> LoadedConfig {
    let state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg/miso.toml"));
    LoadedConfig {
        config: Config::default(),
        saved: (*state.saved).clone(),
        env_locks: Default::default(),
        warnings: Vec::new(),
    }
}

#[test]
fn a_reload_success_hands_the_ui_the_fresh_catalogs_and_config() {
    let mut rig = Rig::new();

    assert!(rig.store.remote.reload(loaded_config(), Default::default()));
    let calls = rig.calls();
    let Some(ClientMessage {
        id,
        call: ClientCall::Reload(ReloadParams { session_id }),
    }) = calls.last()
    else {
        panic!("expected a reload call, got {calls:?}");
    };
    assert_eq!(*session_id, rig.root);
    let id = *id;

    rig.receive(answer(id, ServerResult::Reloaded(Box::default())));

    assert!(
        rig.store.take_reloaded().is_some(),
        "fresh catalogs are offered"
    );
    assert_eq!(
        rig.store.take_notice(),
        Some(TurnSummary::Notice("Reloaded".into()))
    );
}

#[test]
fn a_refused_reload_shows_its_error_and_keeps_nothing_to_apply() {
    let mut rig = Rig::new();
    assert!(rig.store.remote.reload(loaded_config(), Default::default()));
    let id = rig.calls().last().unwrap().id;

    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(id),
        error: crate::protocol::RpcError::Server(ServerError::Io {
            message: "bad miso.toml".into(),
        }),
    }));

    assert!(rig.store.take_reloaded().is_none());
    assert!(matches!(
        rig.store.take_notice(),
        Some(TurnSummary::Error(message)) if message.contains("bad miso.toml")
    ));
}
