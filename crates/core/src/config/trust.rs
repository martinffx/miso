//! Directory Trust: whether the user trusts a Workspace Root with a writable Sandbox.

use crate::project::ClientEnv;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The user's decision for a Workspace Root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectoryTrust {
    Trusted,
    Untrusted,
}

impl DirectoryTrust {
    /// The `[projects."<root>"] trust` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
        }
    }

    /// The trust a `miso.toml` value names; anything else is no decision.
    pub(super) fn parse(raw: &str) -> Option<Self> {
        [Self::Trusted, Self::Untrusted]
            .into_iter()
            .find(|trust| trust.as_str() == raw)
    }
}

/// The key of a saved decision: an absolute UTF-8 canonical Workspace Root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TrustKey(String);

impl TrustKey {
    /// `None` unless `root` is an absolute UTF-8 path.
    pub fn new(root: &Path) -> Option<Self> {
        root.is_absolute()
            .then(|| root.to_str().map(|root| Self(root.to_owned())))
            .flatten()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TrustKey {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        if Path::new(&raw).is_absolute() {
            Ok(Self(raw))
        } else {
            Err(format!("trust key `{raw}` is not an absolute path"))
        }
    }
}

impl From<TrustKey> for String {
    fn from(key: TrustKey) -> Self {
        key.0
    }
}

/// The saved decisions, by Workspace Root.
pub type Projects = BTreeMap<TrustKey, DirectoryTrust>;

/// What Miso knows about a Workspace Root's trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStanding {
    /// HOME, an ancestor of it, a root with no parent, or a path that cannot be a key: always
    /// Untrusted, never asked.
    Untrustable,
    /// No saved decision; acts as Untrusted.
    Undecided(TrustKey),
    Decided(TrustKey, DirectoryTrust),
}

impl TrustStanding {
    /// The standing of the canonical `root`. A root with no parent (whatever HOME is), HOME and
    /// its ancestors are checked first, so a hand-edited `trusted` for them is ignored.
    pub fn of(root: &Path, home: Option<&Path>, projects: &Projects) -> Self {
        if root.parent().is_none() || home.is_some_and(|home| home.starts_with(root)) {
            return Self::Untrustable;
        }
        let Some(key) = TrustKey::new(root) else {
            return Self::Untrustable;
        };
        match projects.get(&key) {
            Some(trust) => Self::Decided(key, *trust),
            None => Self::Undecided(key),
        }
    }

    /// The trust the Sandbox is built with.
    pub fn effective(&self) -> DirectoryTrust {
        match self {
            Self::Decided(_, DirectoryTrust::Trusted) => DirectoryTrust::Trusted,
            _ => DirectoryTrust::Untrusted,
        }
    }

    pub fn key(&self) -> Option<&TrustKey> {
        match self {
            Self::Untrustable => None,
            Self::Undecided(key) | Self::Decided(key, _) => Some(key),
        }
    }
}

/// The canonical HOME of the Client Environment, when it is set and exists.
pub fn home_of(env: &ClientEnv) -> Option<PathBuf> {
    env.get("HOME")
        .filter(|home| !home.is_empty())
        .and_then(|home| Path::new(home).canonicalize().ok())
}

/// Reads `[projects."<root>"] trust` leniently: a non-absolute key or an unknown value is
/// skipped.
pub(super) fn projects_from_file(table: &toml::Table) -> Projects {
    let Some(projects) = table.get("projects").and_then(toml::Value::as_table) else {
        return Projects::new();
    };
    projects
        .iter()
        .filter_map(|(key, project)| {
            let key = TrustKey::new(Path::new(key))?;
            let trust = project
                .get("trust")?
                .as_str()
                .and_then(DirectoryTrust::parse)?;
            Some((key, trust))
        })
        .collect()
}
