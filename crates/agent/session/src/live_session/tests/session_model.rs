use super::*;
use miso_core::types::CallSettings;
use miso_core::types::apply_settings;

#[tokio::test]
async fn the_log_stores_the_settings_model() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let model: miso_core::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let mut runtime = LiveSession::start_with_session(
        store.clone(),
        Session::with_settings(CallSettings::with_model(model.clone())),
    );
    let id = runtime.session().id();
    runtime.change(|draft| add_finished_user_turn(draft, "hello"));
    runtime.flush().await.unwrap();

    let record = store.read(id).unwrap();
    let SessionKind::Root { model: stored, .. } = record.session.kind() else {
        panic!("a saved root Session is a root record");
    };
    assert_eq!(stored.as_ref(), Some(&model));
}

#[test]
fn startup_reports_the_model_id_a_session_was_saved_with() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let model: miso_core::config::ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let mut saved = finalized_session("saved");
    apply_settings(&mut saved, CallSettings::with_model(model.clone()));
    let with_model = record_for(saved, Utc::now());
    seed_record(&store, &with_model);
    let without = record_for(finalized_session("old"), Utc::now());
    seed_record(&store, &without);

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
