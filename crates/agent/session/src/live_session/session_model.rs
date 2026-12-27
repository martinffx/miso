//! The Model ID a client runs with: the stored Model ID over the configured default.

use miso_core::config::{ModelId, ProviderKind, ProviderTable};

/// The Model ID to run with: `stored` when its Provider Profile is in `providers` or is
/// `claude-agent`, else `default` (which respects Env Locks) with a warning that the profile is
/// gone.
pub fn resolve_stored_model(
    stored: &ModelId,
    default: ModelId,
    providers: &ProviderTable,
) -> ModelId {
    if ProviderKind::resolve(&stored.provider(), providers).is_some() {
        return stored.clone();
    }
    tracing::warn!(
        stored = %stored,
        default = %default,
        "the stored Model ID names a Provider Profile not in the config; using the default model"
    );
    default
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);

    impl io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn logged<T>(run: impl FnOnce() -> T) -> (T, String) {
        let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // Keep a second live dispatcher so a parallel test does not turn these logs off.
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let value = run();
        let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        (value, output)
    }

    #[test]
    fn a_stored_model_of_a_removed_profile_resolves_to_the_default_with_a_warning() {
        let stored: ModelId = "gone/model".parse().unwrap();
        let default: ModelId = "openai/gpt-5".parse().unwrap();

        let (resolved, logs) =
            logged(|| resolve_stored_model(&stored, default.clone(), &ProviderTable::built_in()));

        assert_eq!(resolved, default);
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains("gone/model"), "{logs}");
        assert!(logs.contains("openai/gpt-5"), "{logs}");
    }

    #[test]
    fn a_stored_model_of_a_profile_in_the_table_resolves_to_itself() {
        let config: miso_core::config::Config = toml::from_str(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
        )
        .unwrap();
        let stored: ModelId = "cf/llama".parse().unwrap();

        let resolved = resolve_stored_model(&stored, config.model.clone(), &config.providers);

        assert_eq!(resolved, stored);
    }

    #[test]
    fn a_stored_claude_agent_model_resolves_to_itself_without_a_warning() {
        let stored: ModelId = "claude-agent/claude-opus-5-5".parse().unwrap();
        let default: ModelId = "openai/gpt-5".parse().unwrap();

        let (resolved, logs) =
            logged(|| resolve_stored_model(&stored, default, &ProviderTable::built_in()));

        assert_eq!(resolved, stored);
        assert!(logs.is_empty(), "{logs}");
    }
}
