//! The models picked with `/model`, newest first, kept in the state directory so they outlive a
//! run and are shared by every Miso process.

use crate::config::ModelId;
use crate::fs_private::{read_private_file, replace_private_file, state_dir_from};
use std::path::PathBuf;

/// The most picks that are kept.
const MAX_RECENT_MODELS: usize = 20;

/// The recent model picks stored at one path. Nothing is held in memory, so each read sees what
/// other processes recorded.
#[derive(Debug, Clone)]
pub struct RecentModels {
    path: PathBuf,
}

impl RecentModels {
    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// `recent-models.json` in the state directory.
    pub fn in_state_dir() -> Self {
        let dir = state_dir_from(
            std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        );
        Self::at(dir.join("recent-models.json"))
    }

    /// The picks, newest first. A missing or invalid file is an empty list.
    pub fn list(&self) -> Vec<ModelId> {
        read_private_file(&self.path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_default()
    }

    /// Puts `model` first, keeping each model once. A failed write is logged.
    pub fn record(&self, model: &ModelId) {
        let mut models = self.list();
        models.retain(|recent| recent != model);
        models.insert(0, model.clone());
        models.truncate(MAX_RECENT_MODELS);
        let written = serde_json::to_vec(&models)
            .map_err(std::io::Error::from)
            .and_then(|bytes| replace_private_file(&self.path, &bytes));
        if let Err(error) = written {
            tracing::warn!(path = %self.path.display(), %error, "could not save the recent models");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(name: &str) -> ModelId {
        name.parse().unwrap()
    }

    fn recents() -> (tempfile::TempDir, RecentModels) {
        let dir = tempfile::tempdir().unwrap();
        let recents = RecentModels::at(dir.path().join("state").join("recent-models.json"));
        (dir, recents)
    }

    #[test]
    fn picks_are_listed_newest_first_and_a_repeat_moves_to_the_front() {
        let (_dir, recents) = recents();
        for name in ["openai/a", "openrouter/vendor/b", "openai/c", "openai/a"] {
            recents.record(&model(name));
        }
        assert_eq!(
            recents.list(),
            [
                model("openai/a"),
                model("openai/c"),
                model("openrouter/vendor/b")
            ]
        );
    }

    #[test]
    fn only_the_newest_twenty_are_kept() {
        let (_dir, recents) = recents();
        for n in 0..25 {
            recents.record(&model(&format!("openai/m{n}")));
        }
        let listed = recents.list();
        assert_eq!(listed.len(), 20);
        assert_eq!(listed[0], model("openai/m24"));
        assert_eq!(listed[19], model("openai/m5"));
    }

    #[test]
    fn another_handle_on_the_same_path_sees_the_picks() {
        let (dir, recents) = recents();
        let other = RecentModels::at(dir.path().join("state").join("recent-models.json"));
        recents.record(&model("openai/a"));
        other.record(&model("openai/b"));
        assert_eq!(recents.list(), [model("openai/b"), model("openai/a")]);
    }

    #[test]
    fn a_missing_or_invalid_file_is_an_empty_list_and_the_next_pick_replaces_it() {
        let (dir, recents) = recents();
        assert!(recents.list().is_empty());
        let path = dir.path().join("state").join("recent-models.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for invalid in ["not json", r#"["no-provider"]"#, r#"{"a":1}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert!(recents.list().is_empty(), "{invalid}");
        }
        recents.record(&model("openai/a"));
        assert_eq!(recents.list(), [model("openai/a")]);
    }

    #[test]
    fn a_failed_write_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let recents = RecentModels::at(file.join("recent-models.json"));
        recents.record(&model("openai/a"));
        assert!(recents.list().is_empty());
    }
}
