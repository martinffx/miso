//! An ACP Session on the wire.

use super::*;

#[test]
fn acp_snapshots_and_updates_agree_on_the_binding_and_live_models() {
    use miso_core::types::{RuntimeCapabilities, apply_decider};
    use std::sync::Arc;
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.bind_acp(
            miso_core::config::ProviderId::new("cursor").unwrap(),
            "conversation".to_owned().try_into().unwrap(),
        )
    })
    .unwrap();
    let caps = Arc::new(RuntimeCapabilities {
        models: vec!["advertised".into()],
        ..Default::default()
    });
    let change = LiveChange::RuntimeCapabilities(Some(caps.clone()));
    let changed = session.apply_live(&change);
    let child = ChildSnapshot::of(session.id(), 3, changed.clone(), changed.live());
    let snapshot = Snapshot::of(2, changed.clone(), Vec::new());
    let line = wire(&snapshot);
    assert!(!line["session"].to_string().contains("advertised"));
    let decoded: Snapshot = serde_json::from_value(line).unwrap();
    let child: ChildSnapshot = serde_json::from_value(wire(&child)).unwrap();
    for (saved, changes) in [
        (&decoded.session, &decoded.live),
        (&child.session, &child.live),
    ] {
        assert_eq!(saved.runtime(), changed.runtime());
        assert!(saved.live().runtime_capabilities().is_none());
        let current = changes
            .iter()
            .fold(saved.clone(), |session, change| session.apply_live(change));
        assert_eq!(current.live().runtime_capabilities(), Some(&caps));
        assert!(
            current
                .apply_live(&LiveChange::RuntimeCapabilities(None))
                .live()
                .runtime_capabilities()
                .is_none()
        );
    }
}
