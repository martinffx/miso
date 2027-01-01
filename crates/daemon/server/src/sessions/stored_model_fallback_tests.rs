use super::*;
use crate::test_support::{Fixture, instant, snapshot};
use miso_core::config::{EnvLock, SettingKey};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn capture_warnings() -> (
    LogWriter,
    tracing::subscriber::DefaultGuard,
    tracing::Dispatch,
) {
    let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    (logs, guard, second)
}

pub(super) fn output(logs: &LogWriter) -> String {
    String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
}

/// Seeds a stored root Session whose last saved Model ID names `gone/model`.
async fn seed_stored_model(f: &Fixture) -> (Uuid, PathBuf) {
    let launch = f.launch();
    let origin = miso_core::project::SessionOrigin::from_launch(&launch).unwrap();
    let project = miso_core::project::Project::from_origin(&origin).unwrap();
    let store =
        miso_session::SessionStore::from_config_root(f.tmp.path().join("state"), project, origin);
    let mut session = miso_core::types::Session::default();
    miso_core::types::apply_settings(
        &mut session,
        CallSettings::with_model("gone/model".parse().unwrap()),
    );
    miso_session::seed_log(&store, &session);
    (session.id(), launch)
}

#[tokio::test]
async fn a_stored_model_whose_provider_is_gone_opens_on_the_default_model_with_a_warning() {
    let f = Fixture::new(instant("ok")).await;
    let (id, launch) = seed_stored_model(&f).await;
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);

    let (logs, _guard, _second) = capture_warnings();
    let attached = f
        .registry
        .open(OpenStart::Resume { id }, launch, env)
        .await
        .unwrap();
    let session = snapshot(&attached).await;
    let logs = output(&logs);

    assert_eq!(
        session.settings().model,
        "openai/gpt-6.2-sol".parse().unwrap()
    );
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains("gone/model"), "{logs}");
    assert!(logs.contains("openai/gpt-6.2-sol"), "{logs}");
    drop(attached);
    f.settle().await;
}

#[tokio::test]
async fn the_default_for_a_gone_stored_provider_respects_the_environment_lock() {
    let locks = BTreeMap::from([(
        SettingKey::Model,
        EnvLock {
            var: "MISO_MODEL",
            value: "openai/gpt-5".into(),
        },
    )]);
    let f = Fixture::with_env_locks(instant("ok"), locks).await;
    let (id, launch) = seed_stored_model(&f).await;
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);

    let attached = f
        .registry
        .open(OpenStart::Resume { id }, launch, env)
        .await
        .unwrap();
    let session = snapshot(&attached).await;

    assert_eq!(session.settings().model, "openai/gpt-5".parse().unwrap());
    drop(attached);
    f.settle().await;
}
