//! Project Server Decision: the user's saved answer on whether a root's `.mcp.json` may start.

use super::trust::{DirectoryTrust, TrustKey, TrustStanding};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// The SHA-256 of a `.mcp.json`, written as 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileHash([u8; 32]);

impl FileHash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

impl TryFrom<String> for FileHash {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        let digits = raw.as_bytes();
        if digits.len() != 64 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err("a file hash is 64 hex digits".to_owned());
        }
        let mut bytes = [0u8; 32];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(|e| e.to_string())?;
            *byte = u8::from_str_radix(pair, 16).map_err(|e| e.to_string())?;
        }
        Ok(Self(bytes))
    }
}

impl From<FileHash> for String {
    fn from(hash: FileHash) -> Self {
        hash.0
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            })
    }
}

/// What the user answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerAnswer {
    Approved,
    Declined,
}

impl ServerAnswer {
    /// The `mcp_json.decision` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Declined => "declined",
        }
    }
}

/// An answer and the hash of the file the user was shown when giving it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectServerDecision {
    #[serde(rename = "decision")]
    pub answer: ServerAnswer,
    #[serde(rename = "sha256")]
    pub hash: FileHash,
}

/// The saved decisions, by Workspace Root.
pub(super) type ProjectServerDecisions = BTreeMap<TrustKey, ProjectServerDecision>;

/// What Miso does about a root's `.mcp.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectServerStanding {
    /// Never start, never ask.
    Blocked,
    /// Start none until the user answers.
    Ask,
    Approved,
    Declined,
}

impl ProjectServerStanding {
    /// A root marked untrusted, HOME and its ancestors are blocked; an undecided root is not.
    /// A decision made for another version of the file is no answer.
    pub(super) fn of(
        trust: &TrustStanding,
        saved: Option<&ProjectServerDecision>,
        file: &FileHash,
    ) -> Self {
        match (trust, saved) {
            (TrustStanding::Untrustable, _)
            | (TrustStanding::Decided(_, DirectoryTrust::Untrusted), _) => Self::Blocked,
            (_, Some(decision)) if decision.hash == *file => match decision.answer {
                ServerAnswer::Approved => Self::Approved,
                ServerAnswer::Declined => Self::Declined,
            },
            _ => Self::Ask,
        }
    }
}

/// Reads `[projects."<root>"] mcp_json` leniently: a relative key or an entry that does not parse
/// is no answer.
pub(super) fn decisions_from_file(table: &toml::Table) -> ProjectServerDecisions {
    let Some(projects) = table.get("projects").and_then(toml::Value::as_table) else {
        return ProjectServerDecisions::new();
    };
    projects
        .iter()
        .filter_map(|(key, project)| {
            let key = TrustKey::new(Path::new(key))?;
            let decision = project.get("mcp_json")?.clone().try_into().ok()?;
            Some((key, decision))
        })
        .collect()
}
