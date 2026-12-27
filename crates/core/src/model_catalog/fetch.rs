//! The Model Catalog's IO edge: keeps the disk cache of models.dev `api.json` fresh and
//! publishes what it loads. A failure is logged and never stops anything: the handle keeps
//! whatever it already holds.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::de::IgnoredAny;
use serde_json::value::RawValue;

use super::{Catalog, CatalogError, ModelCatalog, provider_models};
use crate::config::ModelNames;
use crate::fs_private::write_atomically;

const CATALOG_URL: &str = "https://models.dev/api.json";
const CACHE_FILE: &str = "models-dev.json";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Several times the size of `api.json`, so only a wrong answer reaches it.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a fetched catalog was not published.
#[derive(Debug, thiserror::Error)]
enum RefreshError {
    #[error("fetch failed: {0}")]
    Fetch(String),
    #[error(transparent)]
    Invalid(#[from] CatalogError),
}

fn cache_path() -> PathBuf {
    crate::fs_private::cache_dir_from(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
    .join(CACHE_FILE)
}

/// Starts the one refresh of `handle` for this process, on the real cache file, clock and
/// network. Call it once at startup, inside a tokio runtime.
pub fn spawn_refresh(handle: ModelCatalog) {
    let cache_path = cache_path();
    tokio::spawn(async move {
        refresh(&cache_path, SystemTime::now(), fetch_models_dev, &handle).await;
    });
}

/// The model names of every models.dev provider in the cache file, or empty when the cache is
/// missing, unreadable or invalid. It holds no Provider types.
pub fn read_model_names() -> ModelNames {
    read_model_names_at(&cache_path())
}

pub(crate) fn read_model_names_at(path: &Path) -> ModelNames {
    let Some(bytes) = read_cache_bytes(path) else {
        return ModelNames::default();
    };
    match parse_model_names(&bytes) {
        Ok(names) => names,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "model catalog cache is not valid");
            ModelNames::default()
        }
    }
}

/// Reads the cache file's bytes; a missing file is `None` silently, another read failure warns.
fn read_cache_bytes(path: &Path) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "model catalog cache unreadable");
            None
        }
    }
}

fn parse_model_names(bytes: &[u8]) -> Result<ModelNames, serde_json::Error> {
    let document: BTreeMap<String, &RawValue> = serde_json::from_slice(bytes)?;
    Ok(ModelNames::new(
        document
            .into_iter()
            .map(|(provider, entry)| {
                let models: BTreeMap<String, IgnoredAny> = provider_models(entry);
                (provider, models.into_keys().collect())
            })
            .collect(),
    ))
}

/// Publishes the cached catalog if it parses; when the cache is missing, unparseable or older
/// than 24 hours by mtime, fetches a new one, publishes it and caches its bytes (a failed write is only logged).
pub(crate) async fn refresh<F, Fut>(
    cache_path: &Path,
    now: SystemTime,
    fetcher: F,
    handle: &ModelCatalog,
) where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    if let Some((catalog, modified)) = read_cache(cache_path) {
        handle.publish(catalog);
        // A future mtime is not fresh: the clock or the file is wrong.
        if now.duration_since(modified).is_ok_and(|age| age <= MAX_AGE) {
            return;
        }
    }
    if let Err(error) = fetch_and_cache(cache_path, fetcher, handle).await {
        tracing::warn!(%error, "model catalog refresh failed");
    }
}

fn read_cache(path: &Path) -> Option<(Catalog, SystemTime)> {
    let bytes = read_cache_bytes(path)?;
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    match Catalog::parse(&bytes) {
        Ok(catalog) => Some((catalog, modified)),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "model catalog cache is not valid");
            None
        }
    }
}

/// Publishes the fetched catalog, then caches its bytes; a failed cache write is logged only.
async fn fetch_and_cache<F, Fut>(
    cache_path: &Path,
    fetcher: F,
    handle: &ModelCatalog,
) -> Result<(), RefreshError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    let bytes = fetcher().await.map_err(RefreshError::Fetch)?;
    let catalog = Catalog::parse(&bytes)?;
    handle.publish(catalog);
    if let Err(error) = write_atomically(cache_path, &bytes) {
        tracing::warn!(%error, path = %cache_path.display(), "model catalog cache write failed");
    }
    Ok(())
}

async fn fetch_models_dev() -> Result<Vec<u8>, String> {
    fetch(CATALOG_URL, MAX_BODY_BYTES).await
}

async fn fetch(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut response = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if chunk.len() > max_bytes - body.len() {
            return Err(format!("the body is larger than {max_bytes} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs::File;

    use super::*;
    use crate::config::ModelId;

    const OLD: &str = r#"{"openai":{"models":{"old":{"limit":{"context":1000}}}}}"#;
    const NEW: &str = r#"{"openai":{"models":{"new":{"limit":{"context":2000}}}}}"#;

    struct Rig {
        dir: tempfile::TempDir,
        now: SystemTime,
        handle: ModelCatalog,
        fetches: Cell<usize>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                now: SystemTime::now(),
                handle: ModelCatalog::empty(),
                fetches: Cell::new(0),
            }
        }

        fn cache(&self) -> PathBuf {
            self.dir.path().join("miso").join(CACHE_FILE)
        }

        /// Writes a cache file last modified `age` ago.
        fn write_cache(&self, body: &str, age: Duration) {
            std::fs::create_dir_all(self.cache().parent().unwrap()).unwrap();
            std::fs::write(self.cache(), body).unwrap();
            File::options()
                .write(true)
                .open(self.cache())
                .unwrap()
                .set_modified(self.now - age)
                .unwrap();
        }

        /// Runs a refresh whose fetcher answers `reply`.
        async fn refresh(&self, reply: Result<&str, &str>) {
            let fetcher = || async {
                self.fetches.set(self.fetches.get() + 1);
                reply
                    .map(|body| body.as_bytes().to_vec())
                    .map_err(String::from)
            };
            refresh(&self.cache(), self.now, fetcher, &self.handle).await;
        }

        fn context_of(&self, model: &str) -> Option<u64> {
            let id: ModelId = format!("openai/{model}").parse().unwrap();
            self.handle.lookup(&id).and_then(|info| info.context)
        }

        fn cached(&self) -> Option<String> {
            std::fs::read_to_string(self.cache()).ok()
        }
    }

    const HOUR: Duration = Duration::from_secs(60 * 60);

    #[tokio::test]
    async fn a_fresh_cache_is_published_without_a_fetch() {
        let rig = Rig::new();
        rig.write_cache(OLD, HOUR);
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.context_of("old"), Some(1000));
        assert_eq!(rig.fetches.get(), 0);
        assert_eq!(rig.cached().as_deref(), Some(OLD));
    }

    #[tokio::test]
    async fn a_stale_cache_is_refetched_and_replaced() {
        let rig = Rig::new();
        rig.write_cache(OLD, 25 * HOUR);
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("new"), Some(2000));
        assert_eq!(rig.context_of("old"), None);
        assert_eq!(rig.cached().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn a_missing_cache_is_fetched_written_and_published() {
        let rig = Rig::new();
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("new"), Some(2000));
        assert_eq!(rig.cached().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn a_corrupt_cache_is_treated_as_missing() {
        let rig = Rig::new();
        rig.write_cache("not json", HOUR);
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("new"), Some(2000));
        assert_eq!(rig.cached().as_deref(), Some(NEW));
    }

    #[tokio::test]
    async fn a_body_over_the_limit_fails_instead_of_being_cut_short() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(NEW))
            .mount(&server)
            .await;

        let whole = fetch(&server.uri(), NEW.len()).await.unwrap();
        assert_eq!(whole, NEW.as_bytes());
        let error = fetch(&server.uri(), NEW.len() - 1).await.unwrap_err();
        assert!(error.contains("larger than"), "{error}");
    }

    #[tokio::test]
    async fn a_failed_fetch_leaves_a_stale_cache_published() {
        let rig = Rig::new();
        rig.write_cache(OLD, 25 * HOUR);
        rig.refresh(Err("offline")).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("old"), Some(1000));
        assert_eq!(rig.cached().as_deref(), Some(OLD));
    }

    #[tokio::test]
    async fn a_failed_fetch_without_a_cache_publishes_nothing() {
        let rig = Rig::new();
        rig.refresh(Err("offline")).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("old"), None);
        assert_eq!(rig.cached(), None);
    }

    #[tokio::test]
    async fn a_cache_with_a_future_mtime_is_stale_and_refetched() {
        let rig = Rig::new();
        rig.write_cache(OLD, HOUR);
        File::options()
            .write(true)
            .open(rig.cache())
            .unwrap()
            .set_modified(rig.now + HOUR)
            .unwrap();
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("new"), Some(2000));
    }

    #[tokio::test]
    async fn a_cache_write_failure_still_publishes_the_fetched_catalog() {
        let rig = Rig::new();
        // A regular file where the cache directory should be makes the write fail.
        std::fs::write(rig.dir.path().join("miso"), "in the way").unwrap();
        rig.refresh(Ok(NEW)).await;
        assert_eq!(rig.fetches.get(), 1);
        assert_eq!(rig.context_of("new"), Some(2000));
        assert_eq!(rig.cached(), None);
    }

    #[tokio::test]
    async fn a_fetched_body_that_does_not_parse_is_not_written() {
        let rig = Rig::new();
        rig.write_cache(OLD, 25 * HOUR);
        rig.refresh(Ok("<html>")).await;
        assert_eq!(rig.context_of("old"), Some(1000));
        assert_eq!(rig.cached().as_deref(), Some(OLD));

        let empty = Rig::new();
        empty.refresh(Ok("<html>")).await;
        assert_eq!(empty.cached(), None);
        assert_eq!(empty.context_of("old"), None);
    }

    #[test]
    fn model_names_are_read_for_each_provider_alphabetically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CACHE_FILE);
        std::fs::write(
            &path,
            r#"{"openai":{"models":{"b":{},"a":{}}},"openrouter":{"models":{"z/x":{},"a/y":{}}},"empty":{}}"#,
        )
        .unwrap();

        let names = read_model_names_at(&path);

        assert_eq!(names.models("openai"), ["a", "b"]);
        assert_eq!(names.models("openrouter"), ["a/y", "z/x"]);
        assert!(names.models("empty").is_empty());
        assert!(names.models("absent").is_empty());
    }

    #[test]
    fn a_provider_of_the_wrong_shape_has_no_model_names() {
        let names = parse_model_names(
            br#"{"text":"nope","list":[{"models":{"m":{}}}],"null":{"models":null},
                "open\u0061i":{"models":{"g\u006fod":7}}}"#,
        )
        .unwrap();

        assert_eq!(names.models("openai"), ["good"]);
        for provider in ["text", "list", "null"] {
            assert!(names.models(provider).is_empty(), "{provider}");
        }
    }

    #[test]
    fn a_missing_or_invalid_cache_gives_no_model_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_model_names_at(&dir.path().join("missing.json")),
            ModelNames::default()
        );

        let invalid = dir.path().join("invalid.json");
        std::fs::write(&invalid, "not json").unwrap();
        assert_eq!(read_model_names_at(&invalid), ModelNames::default());
    }
}
