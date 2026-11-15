use super::*;

#[test]
fn begin_new_session_and_drop_each_write_the_latest_published_session() {
    let (_dir, mut live, view) = new_live();
    let id = live.session().id();
    let store = live.store().clone();
    live.update(|session| add_finished_user_turn(session, "last words"));
    let fresh = live.begin_new_session(CallSettings::default());
    assert_ne!(fresh.id(), id);
    assert_eq!(view.observe().id(), fresh.id());
    assert_eq!(store.read(id).unwrap().session.turns().len(), 1);

    live.update(|session| add_finished_user_turn(session, "unsaved"));
    drop(live);
    assert_eq!(store.read(fresh.id()).unwrap().session.turns().len(), 1);
}

#[tokio::test]
async fn the_saver_writes_the_settings_model_to_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, _) = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let model: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let fresh = runtime.begin_new_session(CallSettings::with_model(model.clone()));
    runtime.update(|session| add_finished_user_turn(session, "hello"));
    runtime.flush().await;

    let record = store.read(fresh.id()).unwrap();
    let SessionKind::Root { model: stored, .. } = record.session.kind() else {
        panic!("a saved root Session is a root record");
    };
    assert_eq!(stored.as_ref(), Some(&model));
}

#[test]
fn startup_reports_the_model_id_a_session_was_saved_with() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let model: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let mut saved = finalized_session("saved");
    saved.replace_settings(CallSettings::with_model(model.clone()));
    let with_model = record_for(saved, Utc::now());
    store.write(&with_model).unwrap();
    let without = record_for(finalized_session("old"), Utc::now());
    store.write(&without).unwrap();

    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(with_model.id()))
            .unwrap()
            .1
            .model,
        Some(model)
    );
    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(without.id()))
            .unwrap()
            .1
            .model,
        None
    );
    assert_eq!(
        LiveSession::validate_startup(&store, StartupSessionMode::New)
            .unwrap()
            .1
            .model,
        None
    );
}

#[test]
fn overlay_applies_the_stored_model_id_over_config() {
    let stored: crate::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();

    let overlaid = overlay_session_model(config_with_model("openai/gpt-5"), Some(&stored));

    assert_eq!(overlaid.model, stored);
}

#[test]
fn overlay_keeps_config_without_a_stored_model_id() {
    let config = config_with_model("openai/gpt-5");

    assert_eq!(overlay_session_model(config.clone(), None), config);
}
