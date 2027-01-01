//! What was picked in a Composer Picker, how often and how recently, kept in the state directory
//! so it outlives a run and is shared by every Miso process. The scoring is zoxide's.

use crate::fs_private::{read_private_file, replace_private_file, state_dir_from};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// The most all stored scores may add up to.
const MAX_TOTAL: f64 = 1000.0;
/// What they are scaled down to when a Pick would pass that.
const SCALED_TOTAL: f64 = 900.0;

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// The Picks stored at one path. Nothing is held in memory, so each read sees what other
/// processes recorded.
#[derive(Debug, Clone)]
pub struct Frecency {
    path: PathBuf,
}

/// The frecency of each picked name at one moment.
#[derive(Debug, Clone, Default)]
pub struct Scores(HashMap<String, f64>);

impl Scores {
    /// 0 for a name never picked.
    pub fn of(&self, name: &str) -> f64 {
        self.0.get(name).copied().unwrap_or(0.0)
    }
}

/// One element of the stored array.
#[derive(Serialize, Deserialize)]
struct Stored {
    name: String,
    score: f64,
    /// Unix seconds.
    last_used: i64,
}

struct Tally {
    score: f64,
    last_used: i64,
}

impl Frecency {
    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// `file_name` in the state directory.
    pub fn in_state_dir(file_name: &str) -> Self {
        let dir = state_dir_from(
            std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
        );
        Self::at(dir.join(file_name))
    }

    /// Each score multiplied by a factor for its age. A missing or invalid file has none.
    pub fn scores(&self, now: DateTime<Utc>) -> Scores {
        let now = now.timestamp();
        Scores(
            self.load()
                .into_iter()
                .map(|(name, tally)| {
                    // A last use in the future has a negative age, so it counts as now.
                    let factor = match now.saturating_sub(tally.last_used) {
                        age if age < HOUR => 4.0,
                        age if age < DAY => 2.0,
                        age if age < WEEK => 0.5,
                        _ => 0.25,
                    };
                    (name, tally.score * factor)
                })
                .collect(),
        )
    }

    /// Adds a Pick of `name`. A failed write is logged.
    pub fn record(&self, name: &str, now: DateTime<Utc>) {
        let mut tallies = self.load();
        let total: f64 = tallies.values().map(|tally| tally.score).sum();
        if total + 1.0 > MAX_TOTAL {
            let scale = SCALED_TOTAL / total;
            tallies.retain(|_, tally| {
                tally.score *= scale;
                tally.score >= 1.0
            });
        }
        let tally = tallies.entry(name.to_owned()).or_insert(Tally {
            score: 0.0,
            last_used: 0,
        });
        tally.score += 1.0;
        tally.last_used = now.timestamp();

        let stored: Vec<Stored> = tallies
            .into_iter()
            .map(|(name, tally)| Stored {
                name,
                score: tally.score,
                last_used: tally.last_used,
            })
            .collect();
        let written = serde_json::to_vec(&stored)
            .map_err(std::io::Error::from)
            .and_then(|bytes| replace_private_file(&self.path, &bytes));
        if let Err(error) = written {
            tracing::warn!(path = %self.path.display(), %error, "could not save the picks");
        }
    }

    /// The file by name. A score that is not positive is dropped and one over the cap is held to
    /// it, so a hand-edited file cannot overflow the total; a repeated name keeps its last entry.
    fn load(&self) -> HashMap<String, Tally> {
        let stored: Vec<Stored> = read_private_file(&self.path)
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_default();
        stored
            .into_iter()
            .filter(|pick| pick.score > 0.0)
            .map(|pick| {
                let tally = Tally {
                    score: pick.score.min(MAX_TOTAL),
                    last_used: pick.last_used,
                };
                (pick.name, tally)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use serde_json::{Value, json};

    const NOW: i64 = 1_798_793_883;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).unwrap()
    }

    fn now() -> DateTime<Utc> {
        at(NOW)
    }

    fn store() -> (tempfile::TempDir, Frecency) {
        let dir = tempfile::tempdir().unwrap();
        let store = Frecency::at(dir.path().join("state").join("command-picks.json"));
        (dir, store)
    }

    fn write(store: &Frecency, contents: &str) {
        std::fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        std::fs::write(&store.path, contents).unwrap();
    }

    fn write_picks(store: &Frecency, picks: &[(&str, f64)]) {
        let picks: Vec<Value> = picks
            .iter()
            .map(|(name, score)| json!({"name": name, "score": score, "last_used": NOW}))
            .collect();
        write(store, &Value::from(picks).to_string());
    }

    /// The stored scores by name, sorted.
    fn stored(store: &Frecency) -> Vec<(String, f64)> {
        let contents = std::fs::read_to_string(&store.path).unwrap();
        let mut picks: Vec<(String, f64)> = serde_json::from_str::<Vec<Stored>>(&contents)
            .unwrap()
            .into_iter()
            .map(|pick| (pick.name, pick.score))
            .collect();
        picks.sort_by(|a, b| a.0.cmp(&b.0));
        picks
    }

    fn named(picks: &[(&str, f64)]) -> Vec<(String, f64)> {
        picks
            .iter()
            .map(|(name, score)| (name.to_string(), *score))
            .collect()
    }

    #[test]
    fn each_pick_adds_one_and_the_score_is_multiplied_by_its_age() {
        let (_dir, store) = store();
        store.record("spec-plan", now());
        store.record("spec-plan", now());
        for (age, factor) in [
            (TimeDelta::zero(), 4.0),
            (TimeDelta::seconds(HOUR - 1), 4.0),
            (TimeDelta::seconds(HOUR), 2.0),
            (TimeDelta::seconds(DAY - 1), 2.0),
            (TimeDelta::seconds(DAY), 0.5),
            (TimeDelta::seconds(WEEK - 1), 0.5),
            (TimeDelta::seconds(WEEK), 0.25),
            (TimeDelta::days(3650), 0.25),
        ] {
            let scores = store.scores(now() + age);
            assert_eq!(scores.of("spec-plan"), 2.0 * factor, "{age}");
            assert_eq!(scores.of("spec-loop"), 0.0);
        }
    }

    #[test]
    fn a_last_use_in_the_future_counts_as_now() {
        let (_dir, store) = store();
        store.record("a", at(NOW + 30 * DAY));
        assert_eq!(store.scores(now()).of("a"), 4.0);
    }

    #[test]
    fn a_pick_sets_the_last_use() {
        let (_dir, store) = store();
        store.record("a", at(NOW - 30 * DAY));
        store.record("a", now());
        assert_eq!(store.scores(now()).of("a"), 8.0);
    }

    #[test]
    fn the_file_is_an_array_of_name_score_and_last_use_in_unix_seconds() {
        let (_dir, store) = store();
        store.record("spec-plan", now());
        let contents = std::fs::read_to_string(&store.path).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&contents).unwrap(),
            json!([{"name": "spec-plan", "score": 1.0, "last_used": NOW}])
        );
    }

    #[test]
    fn a_total_of_exactly_the_cap_is_not_scaled() {
        let (_dir, store) = store();
        write_picks(&store, &[("a", 998.5), ("b", 0.5)]);
        store.record("c", now());
        assert_eq!(
            stored(&store),
            named(&[("a", 998.5), ("b", 0.5), ("c", 1.0)])
        );
    }

    #[test]
    fn a_first_pick_at_the_cap_survives_and_faded_picks_are_dropped() {
        let (_dir, store) = store();
        // Totals 1000: scaled by 0.9, "kept" stays at least 1 and "faded" does not.
        write_picks(&store, &[("big", 997.75), ("kept", 1.25), ("faded", 1.0)]);
        store.record("new", now());
        let picks = stored(&store);
        let names: Vec<&str> = picks.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["big", "kept", "new"]);
        assert!((picks[0].1 - 897.975).abs() < 1e-9, "{picks:?}");
        assert!((picks[1].1 - 1.125).abs() < 1e-9, "{picks:?}");
        assert_eq!(picks[2].1, 1.0);
    }

    #[test]
    fn a_pick_of_a_faded_name_at_the_cap_starts_again_at_one() {
        let (_dir, store) = store();
        write_picks(&store, &[("big", 999.0), ("faded", 1.0)]);
        store.record("faded", now());
        let picks = stored(&store);
        assert_eq!(picks[1], ("faded".to_string(), 1.0));
    }

    #[test]
    fn a_score_that_is_not_positive_is_ignored_and_a_huge_one_is_capped() {
        let (_dir, store) = store();
        write_picks(
            &store,
            &[
                ("negative", -5.0),
                ("zero", 0.0),
                ("huge", 1e308),
                ("also", 1e308),
            ],
        );
        let scores = store.scores(now());
        assert_eq!(scores.of("negative"), 0.0);
        assert_eq!(scores.of("zero"), 0.0);
        assert_eq!(scores.of("huge"), 4000.0);

        store.record("new", now());
        assert_eq!(
            stored(&store),
            named(&[("also", 450.0), ("huge", 450.0), ("new", 1.0)])
        );
    }

    #[test]
    fn a_repeated_name_is_one_pick_and_any_last_use_is_safe() {
        let (_dir, store) = store();
        write(
            &store,
            &format!(
                r#"[{{"name":"a","score":600,"last_used":0}},
                    {{"name":"a","score":2,"last_used":{}}}]"#,
                i64::MIN
            ),
        );
        assert_eq!(store.scores(now()).of("a"), 0.5);
        store.record("a", now());
        assert_eq!(stored(&store), named(&[("a", 3.0)]));
    }

    #[test]
    fn a_missing_or_invalid_file_is_empty_and_the_next_pick_replaces_it() {
        let (_dir, store) = store();
        assert_eq!(store.scores(now()).of("a"), 0.0);
        for invalid in [
            "not json",
            r#"{"a":1}"#,
            r#"[{"name":"a"}]"#,
            r#"[{"name":"a","score":1e999,"last_used":0}]"#,
            r#"[{"name":"a","score":1,"last_used":1.5}]"#,
        ] {
            write(&store, invalid);
            assert_eq!(store.scores(now()).of("a"), 0.0, "{invalid}");
        }
        store.record("b", now());
        assert_eq!(stored(&store), named(&[("b", 1.0)]));
    }

    #[test]
    fn two_handles_on_one_path_see_each_others_picks() {
        let (_dir, store) = store();
        let other = Frecency::at(store.path.clone());
        store.record("a", now());
        other.record("a", now());
        other.record("b", now());
        assert_eq!(store.scores(now()).of("a"), 8.0);
        assert_eq!(store.scores(now()).of("b"), 4.0);
    }

    #[test]
    fn a_failed_write_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let store = Frecency::at(file.join("command-picks.json"));
        store.record("a", now());
        assert_eq!(store.scores(now()).of("a"), 0.0);
    }
}
