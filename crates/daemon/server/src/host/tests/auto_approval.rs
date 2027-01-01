use super::*;
use crate::test_support::active_openai;
use miso_core::config::ModelId;
use miso_core::protocol::AgentError;

fn model_id(raw: &str) -> ModelId {
    raw.parse().expect("valid test model id")
}

#[test]
fn host_start_root_initializes_auto_approval_and_writes_no_log_for_empty_session() {
    let tmp = tempfile::tempdir().unwrap();
    let auth_path = tmp.path().join("auth.json");
    miso_provider_http::store_openrouter_api_key(&auth_path, "sk-or-test".into()).unwrap();
    let launch = tmp.path().join("ws");
    std::fs::create_dir_all(&launch).unwrap();
    let launch = launch.canonicalize().unwrap();
    let config_path = tmp.path().join("miso.toml");
    let state_dir = tmp.path().join("state");
    let provider = Arc::new(active_openai(
        OpenAiProvider::for_api_key(miso_provider_http::SecretValue::from("sk-test")).unwrap(),
    ));
    let start_with = |auth: PathBuf, decision_model: Option<ModelId>, mode: StartupSessionMode| {
        let mut cfg_state = ConfigState::for_test(Default::default(), &config_path);
        cfg_state.saved = Arc::new(SavedDefaults {
            auto_approval: true,
            decision_model,
            ..(*cfg_state.saved).clone()
        });
        let host = Host::new(HostInputs {
            config: &Config::default(),
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: auth.clone(),
            config_state: cfg_state,
            providers: crate::factory::ProviderPool::new(
                Config::default().model.provider(),
                provider.clone(),
                auth,
                &Config::default(),
            ),
            model_names: miso_core::config::ModelNames::default(),
            models: miso_core::model_catalog::ModelCatalog::empty(),
            reload_log_filter: |_| {},
        });
        let startup = miso_session::resolve_startup(
            state_dir.clone(),
            &UserPaths {
                config_path: config_path.clone(),
                home: None,
            },
            ClientEnv::from_vars([("SHELL", "/bin/sh")]),
            &ToolLimits::default(),
            &miso_core::config::ProviderTable::built_in(),
            &launch,
            mode,
        )
        .unwrap();
        host.start_root(startup, CallSettings::default(), provider.clone())
            .unwrap()
    };

    let or_model = Some(model_id("openrouter/moonshotai/kimi-k2.5"));
    // A thread with no turns that comes back after a restart must not gain Auto Approval.
    let empty = StartupSessionMode::Empty(uuid::Uuid::new_v4());
    let reopened = start_with(auth_path.clone(), or_model.clone(), empty);
    assert!(!reopened.live_session.session().auto_approval());
    drop(reopened);

    let root = start_with(auth_path, or_model.clone(), StartupSessionMode::New);
    assert!(root.live_session.session().auto_approval());
    assert!(
        !root
            .live_session
            .store()
            .log_path(root.live_session.session().id())
            .exists(),
        "empty session must not create a log"
    );
    drop(root);

    let root_no_model = start_with(
        tmp.path().join("empty_auth.json"),
        None,
        StartupSessionMode::New,
    );
    assert!(!root_no_model.live_session.session().auto_approval());
    drop(root_no_model);

    if std::env::var("OPENROUTER_API_KEY").is_err() {
        let root_missing_creds = start_with(
            tmp.path().join("empty_auth.json"),
            or_model,
            StartupSessionMode::New,
        );
        assert!(!root_missing_creds.live_session.session().auto_approval());
        let err = root_missing_creds
            .live_session
            .session()
            .live()
            .error()
            .expect("missing decision_model credentials should emit LiveChange::Error");
        assert!(matches!(&**err, AgentError::Config(msg) if msg.contains("OPENROUTER_API_KEY")));
    }
}
