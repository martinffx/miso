//! Shell Permission Rules: which commands may skip the approval prompt.
//!
//! A [`PermissionRule`] is a whitespace-separated sequence of literal words with an optional final
//! standalone `*` meaning "any number of trailing words, including zero". A command is permitted
//! when every [`Segment`] of it matches some rule in the union of Default, Config and Session
//! rules. This is a convenience filter, not a security boundary.

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::shell_segments::{self, ParseOutcome, Segment};
use super::workspace_scope::WorkspaceScope;

/// Longest accepted rule, in bytes.
pub(crate) const MAX_PERMISSION_RULE_BYTES: usize = 512;
/// Most rules a [`ShellRules`] set may hold.
pub(crate) const MAX_SESSION_PERMISSION_RULES: usize = 256;

/// Built-in Default Permissions: routine read-only commands. A Default matches ANY arguments
/// after its program, so each program here must have no switch that runs another program or
/// writes a file (ADR-0005). That is why `rg` (`--pre`), `fd` (`-x`), `tree` (`-o`) and
/// `git diff/log/show` (`--output`) are not Defaults. Bare `pwd` and bare `git branch` match only
/// the argument-less invocation; `git status *` also matches plain `git status`.
const DEFAULT_RULES: &[&str] = &[
    "ls *",
    "pwd",
    "cat *",
    "head *",
    "tail *",
    "wc *",
    "grep *",
    "which *",
    "echo *",
    "git status *",
    "git branch",
];

/// The Defaults that only read files: the commands allowed to name a read-only workspace
/// (`[permissions] read_roots`). The rest of [`DEFAULT_RULES`] inspect the repository itself.
const READ_FILE_DEFAULTS: usize = 9;

/// Why a rule string was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PermissionRuleError {
    #[error("permission rule is blank")]
    Blank,
    #[error("permission rule is {len} bytes, over the {MAX_PERMISSION_RULE_BYTES}-byte limit")]
    TooLong { len: usize },
    #[error("`*` is only allowed as the final standalone word of a permission rule")]
    MisplacedStar,
}

/// A parsed shell Permission Rule. Built only through `TryFrom<String>`, so every value in the
/// program is well-formed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PermissionRule {
    words: Vec<String>,
    trailing_star: bool,
}

impl TryFrom<String> for PermissionRule {
    type Error = PermissionRuleError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        if raw.len() > MAX_PERMISSION_RULE_BYTES {
            return Err(PermissionRuleError::TooLong { len: raw.len() });
        }
        let mut words: Vec<String> = raw.split_whitespace().map(str::to_owned).collect();
        let trailing_star = words.last().is_some_and(|word| word == "*");
        if trailing_star {
            words.pop();
        }
        if words.is_empty() && !trailing_star {
            return Err(PermissionRuleError::Blank);
        }
        if words.iter().any(|word| word.contains('*')) {
            return Err(PermissionRuleError::MisplacedStar);
        }
        Ok(Self {
            words,
            trailing_star,
        })
    }
}

impl From<PermissionRule> for String {
    fn from(rule: PermissionRule) -> Self {
        rule.to_string()
    }
}

impl std::fmt::Display for PermissionRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words.join(" "))?;
        if self.trailing_star {
            f.write_str(if self.words.is_empty() { "*" } else { " *" })?;
        }
        Ok(())
    }
}

impl PermissionRule {
    /// True when `segment` starts with this rule's words and, unless the rule ends in `*`, has no
    /// more.
    pub(crate) fn matches(&self, segment: &Segment) -> bool {
        let Some(prefix) = segment.words.get(..self.words.len()) else {
            return false;
        };
        prefix == self.words.as_slice()
            && (self.trailing_star || segment.words.len() == self.words.len())
    }
}

/// Why a set of rules was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShellRulesError {
    #[error("{count} permission rules, over the {MAX_SESSION_PERMISSION_RULES}-rule limit")]
    TooMany { count: usize },
}

/// A bounded, de-duplicated set of rules from one source, in first-seen order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<PermissionRule>", into = "Vec<PermissionRule>")]
pub struct ShellRules(Vec<PermissionRule>);

impl TryFrom<Vec<PermissionRule>> for ShellRules {
    type Error = ShellRulesError;

    fn try_from(rules: Vec<PermissionRule>) -> Result<Self, Self::Error> {
        let mut unique: Vec<PermissionRule> = Vec::with_capacity(rules.len());
        for rule in rules {
            if !unique.contains(&rule) {
                unique.push(rule);
            }
        }
        if unique.len() > MAX_SESSION_PERMISSION_RULES {
            return Err(ShellRulesError::TooMany {
                count: unique.len(),
            });
        }
        Ok(Self(unique))
    }
}

impl From<ShellRules> for Vec<PermissionRule> {
    fn from(rules: ShellRules) -> Self {
        rules.0
    }
}

impl ShellRules {
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, PermissionRule> {
        self.0.iter()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// This set plus `rules`, skipping ones already present; refused if the result would exceed
    /// the bound.
    pub(crate) fn with_added(&self, rules: &[PermissionRule]) -> Result<Self, ShellRulesError> {
        let mut combined = self.0.clone();
        combined.extend_from_slice(rules);
        Self::try_from(combined)
    }

    /// This set without exactly `rule`, or `None` if it was not present.
    pub(crate) fn without(&self, rule: &PermissionRule) -> Option<Self> {
        let remaining: Vec<PermissionRule> = self
            .0
            .iter()
            .filter(|kept| *kept != rule)
            .cloned()
            .collect();
        // A subset of a valid set is already unique and within the bound.
        (remaining.len() != self.0.len()).then_some(Self(remaining))
    }
}

/// The built-in Default Permissions.
pub(crate) fn default_rules() -> Vec<PermissionRule> {
    DEFAULT_RULES
        .iter()
        .map(|text| {
            PermissionRule::try_from((*text).to_owned()).expect("built-in default rule is valid")
        })
        .collect()
}

/// True when `segments` is non-empty and every segment matches at least one of `rules`.
pub(crate) fn permits<'a>(
    rules: impl IntoIterator<Item = &'a PermissionRule> + Clone,
    segments: &[Segment],
) -> bool {
    !segments.is_empty()
        && segments
            .iter()
            .all(|segment| rules.clone().into_iter().any(|rule| rule.matches(segment)))
}

/// Rules to offer for "don't ask again": one per segment no rule in `rules` matches,
/// de-duplicated, in segment order.
///
/// Empty when every segment is already permitted, or when any unmatched segment cannot be
/// written as a rule that matches itself (for example a quoted argument containing a space);
/// offering a partial set would not make the command permitted next time.
pub(crate) fn propose_rules<'a>(
    rules: impl IntoIterator<Item = &'a PermissionRule> + Clone,
    segments: &[Segment],
) -> Vec<PermissionRule> {
    let mut proposed: Vec<PermissionRule> = Vec::new();
    for segment in segments {
        if rules.clone().into_iter().any(|rule| rule.matches(segment)) {
            continue;
        }
        let Some(rule) = propose_for(segment) else {
            return Vec::new();
        };
        if !proposed.contains(&rule) {
            proposed.push(rule);
        }
    }
    proposed
}

/// Programs whose first argument names the operation, so `git push` and `git status` differ.
const SUBCOMMAND_TOOLS: &[&str] = &["git", "cargo", "npm", "go", "docker"];

/// The narrowest useful rule for one unmatched segment: `<program> <subcommand> *` for
/// subcommand-shaped tools, `<program> *` otherwise, and the exact segment (no widening) when
/// the second word is a flag or a subcommand tool was run bare. `None` when the result would not
/// match the segment it came from (words that contain whitespace or `*`).
fn propose_for(segment: &Segment) -> Option<PermissionRule> {
    let words = &segment.words;
    let program = words.first()?;
    let second = words.get(1).map(String::as_str);
    let text = match second {
        // An "exact" rule that ends in a literal `*` would parse as the glob, not the argument.
        Some(flag) if flag.starts_with('-') => {
            if words.iter().any(|word| word.contains('*')) {
                return None;
            }
            words.join(" ")
        }
        Some(subcommand) if SUBCOMMAND_TOOLS.contains(&program.as_str()) => {
            format!("{program} {subcommand} *")
        }
        None if SUBCOMMAND_TOOLS.contains(&program.as_str()) => program.clone(),
        _ => format!("{program} *"),
    };
    PermissionRule::try_from(text)
        .ok()
        .filter(|rule| rule.matches(segment))
}

/// Read handle on the rules in force. Cheap to clone: every clone sees Session Rule changes made
/// through the one [`SessionRuleWriter`]. Cloned into `ShellTool` and into every loop, root and
/// child; only the root loop is given the writer.
#[derive(Clone)]
pub(crate) struct ShellPermissions {
    default_rules: Arc<[PermissionRule]>,
    config_rules: Arc<ShellRules>,
    session_rules: Arc<RwLock<ShellRules>>,
    scope: Arc<WorkspaceScope>,
    changes: watch::Receiver<u64>,
}

/// Whether a shell command may skip the approval prompt, decided in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Permitted,
    /// The user must decide. `offer` holds the rules "don't ask again" would add; it is empty
    /// when no rule could help (the command could not be read, or it leaves the workspace).
    Prompt {
        offer: Vec<PermissionRule>,
    },
}

/// Write handle on the Session Rules. Root loop only; a child loop is handed a
/// [`ShellPermissions`] and no writer.
pub(crate) struct SessionRuleWriter {
    session_rules: Arc<RwLock<ShellRules>>,
    changes: watch::Sender<u64>,
}

impl ShellPermissions {
    pub(crate) fn new(
        config: ShellRules,
        session: ShellRules,
        scope: WorkspaceScope,
    ) -> (Self, SessionRuleWriter) {
        let session_rules = Arc::new(RwLock::new(session));
        let (changes_tx, changes_rx) = watch::channel(0);
        let permissions = Self {
            default_rules: default_rules().into(),
            config_rules: Arc::new(config),
            session_rules: Arc::clone(&session_rules),
            scope: Arc::new(scope),
            changes: changes_rx,
        };
        let writer = SessionRuleWriter {
            session_rules,
            changes: changes_tx,
        };
        (permissions, writer)
    }

    /// No rules at all, not even Defaults: every command prompts. For tests and entry points
    /// that predate permission rules.
    pub(crate) fn prompt_always() -> Self {
        Self {
            default_rules: Arc::from([]),
            config_rules: Arc::default(),
            session_rules: Arc::default(),
            scope: Arc::new(WorkspaceScope::new(std::path::PathBuf::from("/"))),
            changes: watch::channel(0).1,
        }
    }

    /// Decides whether `command` may skip approval. In order: a command that cannot be read
    /// fully always prompts; so does one with a path argument outside the workspace, whichever
    /// rule would match (ADR-0005); otherwise every segment must match a rule.
    pub(crate) fn evaluate(&self, command: &str) -> Verdict {
        let ParseOutcome::Segments(segments) = shell_segments::parse(command) else {
            return Verdict::Prompt { offer: Vec::new() };
        };
        if self
            .scope
            .leaves_workspace(&segments, self.reads_files_only(&segments))
        {
            return Verdict::Prompt { offer: Vec::new() };
        }
        if self.permits(&segments) {
            Verdict::Permitted
        } else {
            Verdict::Prompt {
                offer: self.propose_rules(&segments),
            }
        }
    }

    /// True when every segment is one of the file-reading Defaults, which may name a read-only
    /// workspace. Config and Session rules never qualify: the user granted them for the project.
    fn reads_files_only(&self, segments: &[Segment]) -> bool {
        permits(self.default_rules.iter().take(READ_FILE_DEFAULTS), segments)
    }

    fn rules<'a>(
        &'a self,
        session: &'a ShellRules,
    ) -> impl Iterator<Item = &'a PermissionRule> + Clone {
        self.default_rules
            .iter()
            .chain(self.config_rules.iter())
            .chain(session.iter())
    }

    pub(crate) fn permits(&self, segments: &[Segment]) -> bool {
        let session = read(&self.session_rules);
        permits(self.rules(&session), segments)
    }

    pub(crate) fn propose_rules(&self, segments: &[Segment]) -> Vec<PermissionRule> {
        let session = read(&self.session_rules);
        propose_rules(self.rules(&session), segments)
    }

    /// A receiver whose value increases every time the Session Rules change.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.clone()
    }
}

impl SessionRuleWriter {
    /// Replaces the whole Session Rule set (loop start, new session).
    pub(crate) fn replace(&self, rules: ShellRules) {
        let changed = {
            let mut session = write(&self.session_rules);
            let changed = *session != rules;
            *session = rules;
            changed
        };
        if changed {
            self.bump();
        }
    }

    /// Adds rules, skipping ones already present. Refused, changing nothing, if the result would
    /// exceed the bound. Production publishes whole sets through `replace`; these two are used
    /// by tests until the writer becomes publish-only (miso-jod8.3).
    #[cfg(test)]
    pub(crate) fn append(&self, rules: &[PermissionRule]) -> Result<(), ShellRulesError> {
        let changed = {
            let mut session = write(&self.session_rules);
            let next = session.with_added(rules)?;
            let changed = next != *session;
            *session = next;
            changed
        };
        if changed {
            self.bump();
        }
        Ok(())
    }

    /// Removes exactly `rule`; returns whether it was present.
    #[cfg(test)]
    pub(crate) fn remove(&self, rule: &PermissionRule) -> bool {
        let removed = {
            let mut session = write(&self.session_rules);
            match session.without(rule) {
                Some(remaining) => {
                    *session = remaining;
                    true
                }
                None => false,
            }
        };
        if removed {
            self.bump();
        }
        removed
    }

    fn bump(&self) {
        self.changes.send_modify(|generation| *generation += 1);
    }
}

/// What a loop may do with shell Permission Rules. Every loop can read them; only the root loop
/// is given the writer, so "children never write" is a fact about the value passed in.
pub(crate) struct LoopRules {
    reader: Option<ShellPermissions>,
    writer: Option<SessionRuleWriter>,
}

impl LoopRules {
    /// No rules: the loop prompts for every shell command (legacy entry points and tests).
    pub(crate) fn none() -> Self {
        Self {
            reader: None,
            writer: None,
        }
    }

    /// The root loop: reads the rules and is the only one that writes the Session Rules.
    pub(crate) fn root(reader: ShellPermissions, writer: SessionRuleWriter) -> Self {
        Self {
            reader: Some(reader),
            writer: Some(writer),
        }
    }

    /// A child loop: reads the rules its Delegating Session holds, never writes them.
    pub(crate) fn child(reader: Option<ShellPermissions>) -> Self {
        Self {
            reader,
            writer: None,
        }
    }

    pub(crate) fn reader(&self) -> Option<&ShellPermissions> {
        self.reader.as_ref()
    }

    pub(crate) fn writer(&self) -> Option<&SessionRuleWriter> {
        self.writer.as_ref()
    }
}

fn read(lock: &RwLock<ShellRules>) -> RwLockReadGuard<'_, ShellRules> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write(lock: &RwLock<ShellRules>) -> RwLockWriteGuard<'_, ShellRules> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).expect("valid rule")
    }

    fn seg(words: &[&str]) -> Segment {
        Segment {
            words: words.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    fn shell_rules(texts: &[&str]) -> ShellRules {
        ShellRules::try_from(texts.iter().map(|text| rule(text)).collect::<Vec<_>>())
            .expect("within bounds")
    }

    #[test]
    fn trailing_star_matches_zero_or_more_words() {
        let r = rule("cargo test *");
        assert!(r.matches(&seg(&["cargo", "test"])));
        assert!(r.matches(&seg(&["cargo", "test", "--lib"])));
        assert!(r.matches(&seg(&["cargo", "test", "--lib", "foo"])));
        assert!(!r.matches(&seg(&["cargo"])));
        assert!(!r.matches(&seg(&["cargo", "build"])));
        assert!(!r.matches(&seg(&["xcargo", "test"])));
    }

    #[test]
    fn bare_rules_match_exact_invocation_only() {
        let pwd = rule("pwd");
        assert!(pwd.matches(&seg(&["pwd"])));
        assert!(!pwd.matches(&seg(&["pwd", "-L"])));
        let branch = rule("git branch");
        assert!(branch.matches(&seg(&["git", "branch"])));
        assert!(!branch.matches(&seg(&["git", "branch", "-a"])));
        assert!(!branch.matches(&seg(&["git"])));
    }

    #[test]
    fn a_lone_star_matches_every_command() {
        let any = rule("*");
        assert!(any.matches(&seg(&["rm", "-rf", "x"])));
    }

    #[test]
    fn cargo_test_rule_does_not_permit_cargo_publish() {
        let rules = [rule("cargo test *")];
        assert!(permits(&rules, &[seg(&["cargo", "test", "--lib"])]));
        assert!(!permits(&rules, &[seg(&["cargo", "publish"])]));
    }

    #[test]
    fn every_segment_must_match() {
        let rules = default_rules();
        assert!(permits(&rules, &[seg(&["git", "status"])]));
        assert!(permits(
            &rules,
            &[seg(&["git", "status"]), seg(&["ls", "-la"])]
        ));
        assert!(!permits(
            &rules,
            &[seg(&["git", "status"]), seg(&["rm", "-rf", "/tmp/x"])]
        ));
    }

    #[test]
    fn no_segments_is_never_permitted() {
        assert!(!permits(&[rule("*")], &[]));
    }

    #[test]
    fn default_rules_are_the_minimal_flagless_set() {
        // Every Default must be safe with ANY arguments, so only programs with no switch that
        // runs another program or writes a file belong here (ADR-0005).
        assert_eq!(
            texts(&default_rules()),
            [
                "ls *",
                "pwd",
                "cat *",
                "head *",
                "tail *",
                "wc *",
                "grep *",
                "which *",
                "echo *",
                "git status *",
                "git branch",
            ]
        );
    }

    #[test]
    fn default_rules_cover_routine_read_only_commands() {
        let defaults = default_rules();
        assert_eq!(defaults.len(), DEFAULT_RULES.len());
        for command in [
            &["ls"][..],
            &["ls", "-la", "src"],
            &["pwd"],
            &["cat", "Cargo.toml"],
            &["grep", "-rn", "todo", "src"],
            &["git", "status"],
            &["git", "branch"],
        ] {
            assert!(permits(&defaults, &[seg(command)]), "{command:?}");
        }
        for command in [
            &["pwd", "-L"][..],
            &["git", "branch", "-a"],
            &["git", "push"],
            &["rm", "x"],
            &["cargo", "test"],
            // Tools with switches that run programs or write files are not Defaults.
            &["rg", "--pre", "./pre.sh", "needle", "a.txt"],
            &["rg", "foo", "src"],
            &["fd", ".", "-x", "rm"],
            &["fd", "-X", "rm", "-rf"],
            &["git", "diff", "--output=out.txt", "a", "b"],
            &["git", "log", "-5"],
            &["git", "show", "HEAD"],
            &["tree", "-o", "out.txt"],
        ] {
            assert!(!permits(&defaults, &[seg(command)]), "{command:?}");
        }
    }

    #[test]
    fn rule_try_from_normalizes_whitespace_and_round_trips_display() {
        assert_eq!(rule("  cargo   test \t*  ").to_string(), "cargo test *");
        assert_eq!(rule("pwd").to_string(), "pwd");
        assert_eq!(rule("*").to_string(), "*");
    }

    #[test]
    fn rule_try_from_rejects_blank_oversized_and_misplaced_star() {
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                PermissionRule::try_from(blank.to_owned()),
                Err(PermissionRuleError::Blank),
                "{blank:?}"
            );
        }
        for misplaced in [
            "* test",
            "cargo * test",
            "cargo te*",
            "ca*go test",
            "**",
            "cargo test **",
        ] {
            assert_eq!(
                PermissionRule::try_from(misplaced.to_owned()),
                Err(PermissionRuleError::MisplacedStar),
                "{misplaced:?}"
            );
        }
        let oversized = "a".repeat(MAX_PERMISSION_RULE_BYTES + 1);
        assert_eq!(
            PermissionRule::try_from(oversized),
            Err(PermissionRuleError::TooLong {
                len: MAX_PERMISSION_RULE_BYTES + 1
            })
        );
        assert!(PermissionRule::try_from("a".repeat(MAX_PERMISSION_RULE_BYTES)).is_ok());
    }

    #[test]
    fn rule_serde_parses_at_the_boundary() {
        let parsed: PermissionRule = serde_json::from_str("\"cargo  test *\"").expect("valid");
        assert_eq!(
            serde_json::to_string(&parsed).expect("serializes"),
            "\"cargo test *\""
        );
        assert!(serde_json::from_str::<PermissionRule>("\"\"").is_err());
        assert!(serde_json::from_str::<PermissionRule>("\"a * b\"").is_err());
    }

    #[test]
    fn shell_rules_reject_oversized_sets_and_dedupe() {
        let deduped = shell_rules(&["ls *", "pwd", "ls  *", "pwd"]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(
            deduped.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["ls *", "pwd"]
        );

        let at_limit: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
            .map(|n| rule(&format!("cmd{n}")))
            .collect();
        assert_eq!(
            ShellRules::try_from(at_limit.clone()).map(|r| r.len()),
            Ok(MAX_SESSION_PERMISSION_RULES)
        );
        let mut over = at_limit;
        over.push(rule("one-too-many"));
        assert_eq!(
            ShellRules::try_from(over),
            Err(ShellRulesError::TooMany {
                count: MAX_SESSION_PERMISSION_RULES + 1
            })
        );
    }

    #[test]
    fn duplicates_do_not_count_toward_the_bound() {
        let many_dupes = vec![rule("ls *"); MAX_SESSION_PERMISSION_RULES * 2];
        assert_eq!(ShellRules::try_from(many_dupes).map(|r| r.len()), Ok(1));
    }

    fn proposals(segments: &[&[&str]]) -> Vec<String> {
        let segments: Vec<Segment> = segments.iter().map(|words| seg(words)).collect();
        propose_rules(&default_rules(), &segments)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn proposes_subcommand_globs_for_subcommand_tools() {
        assert_eq!(
            proposals(&[&["cargo", "publish", "--dry-run"]]),
            ["cargo publish *"]
        );
        assert_eq!(proposals(&[&["git", "push", "origin"]]), ["git push *"]);
        assert_eq!(
            proposals(&[&["npm", "install", "left-pad"]]),
            ["npm install *"]
        );
        assert_eq!(proposals(&[&["go", "test", "./..."]]), ["go test *"]);
        assert_eq!(proposals(&[&["docker", "run", "alpine"]]), ["docker run *"]);
    }

    #[test]
    fn proposes_program_glob_otherwise() {
        assert_eq!(proposals(&[&["rm", "x"]]), ["rm *"]);
        assert_eq!(proposals(&[&["curl", "https://example.com"]]), ["curl *"]);
        assert_eq!(proposals(&[&["make"]]), ["make *"]);
    }

    #[test]
    fn skips_already_matched_segments_and_dedupes() {
        assert_eq!(
            proposals(&[
                &["git", "status"],
                &["cargo", "publish"],
                &["rm", "a"],
                &["cargo", "publish", "--dry-run"],
                &["rm", "b"],
            ]),
            ["cargo publish *", "rm *"]
        );
        assert!(proposals(&[&["git", "status"], &["ls", "-la"]]).is_empty());
        assert!(proposals(&[]).is_empty());
    }

    #[test]
    fn flag_second_word_proposes_exact_segment() {
        assert_eq!(proposals(&[&["rm", "-rf", "/tmp/x"]]), ["rm -rf /tmp/x"]);
        assert_eq!(proposals(&[&["cargo", "--version"]]), ["cargo --version"]);
        assert_eq!(
            proposals(&[&["git", "-C", "repo", "push"]]),
            ["git -C repo push"]
        );
    }

    #[test]
    fn literal_star_argument_offers_no_rule() {
        // `rm -rf '*'` removes a file literally named `*`; an "exact" rule `rm -rf *` would be
        // the glob that matches every argument.
        assert!(proposals(&[&["rm", "-rf", "*"]]).is_empty());
        assert!(proposals(&[&["rm", "-f", "*.o"]]).is_empty());
        assert!(proposals(&[&["cargo", "--features", "*"]]).is_empty());
        // A star in a later word of a widened form is not part of the proposed rule.
        assert_eq!(proposals(&[&["make", "a*b"]]), ["make *"]);
    }

    #[test]
    fn a_lone_subcommand_tool_is_not_widened() {
        assert_eq!(proposals(&[&["git"]]), ["git"]);
        assert_eq!(proposals(&[&["cargo"]]), ["cargo"]);
    }

    #[test]
    fn unexpressible_segments_withhold_the_whole_offer() {
        // An exact rule for `rm -f "a b"` would split into three words and never match.
        assert!(proposals(&[&["rm", "-f", "a b"]]).is_empty());
        assert!(proposals(&[&["curl", "x"], &["rm", "-f", "a b"]]).is_empty());
        assert!(proposals(&[&["rm", "-f", "*.o"]]).is_empty());
        // A program word containing a space cannot be a rule word either.
        assert!(proposals(&[&["my prog", "x"]]).is_empty());
    }

    #[test]
    fn every_proposal_permits_the_command_it_came_from() {
        let segments = [
            seg(&["cargo", "publish", "--dry-run"]),
            seg(&["rm", "-rf", "/tmp/x"]),
            seg(&["curl", "https://example.com"]),
        ];
        let proposed = propose_rules(&default_rules(), &segments);
        assert!(!permits(&default_rules(), &segments));
        assert!(permits(&proposed, &segments));
    }

    fn segs(commands: &[&[&str]]) -> Vec<Segment> {
        commands.iter().map(|words| seg(words)).collect()
    }

    fn texts(rules: &[PermissionRule]) -> Vec<String> {
        rules.iter().map(ToString::to_string).collect()
    }

    fn generation(permissions: &ShellPermissions) -> u64 {
        *permissions.subscribe().borrow()
    }

    #[test]
    fn prompt_always_permits_nothing() {
        let permissions = ShellPermissions::prompt_always();
        assert!(!permissions.permits(&segs(&[&["ls"]])));
        assert!(!permissions.permits(&segs(&[&["git", "status"]])));
        assert_eq!(
            texts(&permissions.propose_rules(&segs(&[&["ls"]]))),
            ["ls *"]
        );
    }

    #[test]
    fn new_permits_the_union_of_default_config_and_session() {
        let (permissions, _writer) = ShellPermissions::new(
            shell_rules(&["cargo test *"]),
            shell_rules(&["npm run *"]),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        assert!(permissions.permits(&segs(&[&["git", "status"]])));
        assert!(permissions.permits(&segs(&[&["cargo", "test", "--lib"]])));
        assert!(permissions.permits(&segs(&[&["npm", "run", "build"]])));
        assert!(permissions.permits(&segs(&[
            &["git", "status"],
            &["cargo", "test"],
            &["npm", "run", "x"]
        ])));
        assert!(!permissions.permits(&segs(&[&["cargo", "publish"]])));
        assert!(!permissions.permits(&segs(&[&["git", "status"], &["cargo", "publish"]])));
        assert!(!permissions.permits(&[]));
    }

    #[test]
    fn propose_rules_skips_segments_any_source_already_permits() {
        let (permissions, _writer) = ShellPermissions::new(
            shell_rules(&["cargo test *"]),
            ShellRules::default(),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        let proposed = permissions.propose_rules(&segs(&[
            &["git", "status"],
            &["cargo", "test"],
            &["rm", "x"],
        ]));
        assert_eq!(texts(&proposed), ["rm *"]);
    }

    #[test]
    fn every_source_contributes_rules() {
        let (permissions, _writer) = ShellPermissions::new(
            shell_rules(&["cargo test *"]),
            shell_rules(&["npm run *"]),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        assert!(permissions.permits(&segs(&[&["git", "status"]])));
        assert!(permissions.permits(&segs(&[&["cargo", "test"]])));
        assert!(permissions.permits(&segs(&[&["npm", "run", "x"]])));
        assert!(!permissions.permits(&segs(&[&["npm", "publish"]])));
    }

    // --- the workspace-boundary guard and the single `evaluate` entry point (ADR-0005) ---------

    fn prompt(offer: &[&str]) -> Verdict {
        Verdict::Prompt {
            offer: offer.iter().map(|text| rule(text)).collect(),
        }
    }

    fn permissions_in(
        workspace: &std::path::Path,
        config: &[&str],
        session: &[&str],
    ) -> ShellPermissions {
        ShellPermissions::new(
            shell_rules(config),
            shell_rules(session),
            WorkspaceScope::new(workspace.to_path_buf()),
        )
        .0
    }

    #[test]
    fn absolute_and_parent_paths_always_prompt() {
        let workspace = tempfile::tempdir().unwrap();
        // Even with rules that match every one of these commands.
        let permissions = permissions_in(workspace.path(), &["cd *", "sudo *"], &["tool *"]);
        for command in [
            "cat /etc/passwd",
            "cat ../x",
            "ls /",
            "ls ..",
            "cat a/../../x",
            "grep -r secret /Users/me",
            "head -n1 /etc/hosts",
            "cd ..",
            "cd /tmp",
            "tool /etc/passwd",
            "ls && cat /etc/passwd",
        ] {
            assert_eq!(permissions.evaluate(command), prompt(&[]), "{command:?}");
        }
    }

    #[test]
    fn relative_paths_inside_the_workspace_still_skip() {
        let workspace = tempfile::tempdir().unwrap();
        let permissions = permissions_in(workspace.path(), &["cd *"], &[]);
        for command in [
            "ls",
            "ls src",
            "cat src/main.rs",
            "cat ./src/main.rs",
            "grep -rn todo .",
            "ls a/../b",
            "git status",
            "echo hello",
            "cd sub && ls",
            "echo https://example.com/a/../b",
        ] {
            assert_eq!(
                permissions.evaluate(command),
                Verdict::Permitted,
                "{command:?}"
            );
        }
    }

    #[test]
    fn guard_beats_a_matching_session_rule() {
        let workspace = tempfile::tempdir().unwrap();
        // A user rule that names the very command still cannot skip the prompt.
        let permissions = permissions_in(workspace.path(), &[], &["cat /etc/passwd", "rm *"]);
        assert_eq!(permissions.evaluate("cat /etc/passwd"), prompt(&[]));
        assert_eq!(permissions.evaluate("rm /tmp/x"), prompt(&[]));
        assert_eq!(permissions.evaluate("rm build/x"), Verdict::Permitted);
    }

    #[test]
    fn guard_prompt_offers_no_rule() {
        let workspace = tempfile::tempdir().unwrap();
        let permissions = permissions_in(workspace.path(), &[], &[]);
        // Inside the workspace an unmatched command offers a rule; outside it never does,
        // because a rule could not take effect.
        assert_eq!(permissions.evaluate("rm build/x"), prompt(&["rm *"]));
        assert_eq!(permissions.evaluate("rm /tmp/x"), prompt(&[]));
        assert_eq!(
            permissions.evaluate("rm build/x && cat /etc/passwd"),
            prompt(&[])
        );
    }

    #[test]
    fn unreadable_commands_and_program_paths_keep_their_old_behaviour() {
        let workspace = tempfile::tempdir().unwrap();
        let permissions = permissions_in(workspace.path(), &[], &[]);
        assert_eq!(permissions.evaluate("echo $(date)"), prompt(&[]));
        assert_eq!(permissions.evaluate(""), prompt(&[]));
        // An absolute program path is not a path argument; rules just do not match it.
        assert_eq!(
            permissions.evaluate("/usr/bin/git status"),
            prompt(&["/usr/bin/git *"])
        );
    }

    #[test]
    fn prompt_always_offers_rules_but_permits_nothing() {
        let permissions = ShellPermissions::prompt_always();
        assert_eq!(permissions.evaluate("ls"), prompt(&["ls *"]));
        assert_eq!(
            permissions.evaluate("git status"),
            prompt(&["git status *"])
        );
    }

    #[test]
    fn writer_changes_are_visible_to_clones_and_bump_generation() {
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            ShellRules::default(),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        let clone = permissions.clone();
        let command = segs(&[&["make", "build"]]);
        assert!(!clone.permits(&command));
        assert_eq!(generation(&clone), 0);

        writer.append(&[rule("make *")]).expect("within bounds");
        assert!(clone.permits(&command));
        assert!(permissions.permits(&command));
        assert_eq!(generation(&clone), 1);

        assert!(writer.remove(&rule("make *")));
        assert!(!clone.permits(&command));
        assert_eq!(generation(&clone), 2);
    }

    #[test]
    fn append_dedupes_and_remove_is_exact() {
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            ShellRules::default(),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        writer
            .append(&[rule("make *"), rule("make  *"), rule("just *")])
            .expect("within bounds");
        assert!(permissions.permits(&segs(&[&["make"], &["just", "x"]])));
        let before = generation(&permissions);
        writer.append(&[rule("make *")]).expect("within bounds");
        assert_eq!(
            generation(&permissions),
            before,
            "adding a present rule changes nothing"
        );

        // `make` is not `make *`.
        assert!(!writer.remove(&rule("make")));
        assert_eq!(generation(&permissions), before);
        assert!(writer.remove(&rule("make *")));
        assert!(!permissions.permits(&segs(&[&["make", "all"]])));
        assert!(permissions.permits(&segs(&[&["just", "x"]])));
    }

    #[test]
    fn append_over_the_bound_is_refused_and_changes_nothing() {
        let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
            .map(|n| rule(&format!("cmd{n}")))
            .collect();
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            ShellRules::try_from(full).expect("at the limit"),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        assert_eq!(
            writer.append(&[rule("one-too-many")]),
            Err(ShellRulesError::TooMany {
                count: MAX_SESSION_PERMISSION_RULES + 1
            })
        );
        assert!(permissions.permits(&segs(&[&["cmd0"]])));
        assert!(!permissions.permits(&segs(&[&["one-too-many"]])));
        assert_eq!(generation(&permissions), 0);
        // A rule that is already present still fits.
        writer
            .append(&[rule("cmd0")])
            .expect("duplicate adds nothing");
    }

    #[test]
    fn replace_swaps_the_set_and_an_identical_replace_does_not_bump() {
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            shell_rules(&["make *"]),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        writer.replace(shell_rules(&["make *"]));
        assert_eq!(generation(&permissions), 0);
        writer.replace(shell_rules(&["just *"]));
        assert!(permissions.permits(&segs(&[&["just", "x"]])));
        assert!(!permissions.permits(&segs(&[&["make", "x"]])));
        assert_eq!(generation(&permissions), 1);
        writer.replace(ShellRules::default());
        assert!(!permissions.permits(&segs(&[&["just", "x"]])));
        assert_eq!(generation(&permissions), 2);
    }

    #[test]
    fn default_and_config_rules_cannot_be_removed_through_the_writer() {
        let (permissions, writer) = ShellPermissions::new(
            shell_rules(&["cargo test *"]),
            ShellRules::default(),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        assert!(!writer.remove(&rule("cargo test *")));
        assert!(!writer.remove(&rule("git status *")));
        assert!(permissions.permits(&segs(&[&["cargo", "test"]])));
        assert!(permissions.permits(&segs(&[&["git", "status"]])));
        assert_eq!(generation(&permissions), 0);
    }

    #[test]
    fn poisoned_lock_recovers_inner_value() {
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            shell_rules(&["make *"]),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        let lock = Arc::clone(&permissions.session_rules);
        let _ = std::thread::spawn(move || {
            let _guard = lock.write().expect("not yet poisoned");
            panic!("poison the session rules lock");
        })
        .join();
        assert!(permissions.session_rules.is_poisoned());

        assert!(permissions.permits(&segs(&[&["make", "all"]])));
        assert!(permissions.permits(&segs(&[&["make", "x"]])));
        writer.append(&[rule("just *")]).expect("within bounds");
        assert!(permissions.permits(&segs(&[&["just", "build"]])));
        assert!(writer.remove(&rule("make *")));
    }

    #[tokio::test]
    async fn subscribers_are_woken_by_a_change() {
        let (permissions, writer) = ShellPermissions::new(
            ShellRules::default(),
            ShellRules::default(),
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        );
        let mut changes = permissions.subscribe();
        writer.append(&[rule("make *")]).expect("within bounds");
        changes.changed().await.expect("sender alive");
        assert_eq!(*changes.borrow_and_update(), 1);
    }

    #[test]
    fn shell_rules_serde_rejects_oversized_sets_and_bad_rules() {
        let json = serde_json::to_string(&shell_rules(&["ls *", "pwd"])).expect("serializes");
        assert_eq!(json, "[\"ls *\",\"pwd\"]");
        assert_eq!(
            serde_json::from_str::<ShellRules>(&json).expect("round trips"),
            shell_rules(&["ls *", "pwd"])
        );
        assert!(serde_json::from_str::<ShellRules>("[\"ls *\",\"\"]").is_err());
        let oversized = serde_json::to_string(
            &(0..=MAX_SESSION_PERMISSION_RULES)
                .map(|n| format!("cmd{n}"))
                .collect::<Vec<_>>(),
        )
        .expect("serializes");
        assert!(serde_json::from_str::<ShellRules>(&oversized).is_err());
    }

    #[test]
    fn only_file_reading_defaults_may_touch_a_read_only_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let other_path = std::fs::canonicalize(other.path()).unwrap();
        let read_root =
            crate::agent::workspace_scope::ReadRoot::try_from(other_path.display().to_string())
                .unwrap();
        let (permissions, _writer) = ShellPermissions::new(
            shell_rules(&["rm *", "git log *"]),
            shell_rules(&["touch *"]),
            WorkspaceScope::new(workspace.path().to_path_buf()).with_read_roots(&[read_root]),
        );
        let file = format!("{}/lib.rs", other_path.display());
        for command in [
            format!("cat {file}"),
            format!("grep -rn todo {other_path:?}"),
        ] {
            assert_eq!(
                permissions.evaluate(&command),
                Verdict::Permitted,
                "{command}"
            );
        }
        // Writing, running or repository commands there still ask, even with a matching rule,
        // and offer nothing: a rule could not change the answer.
        for command in [
            format!("rm {file}"),
            format!("touch {file}"),
            format!("git log {file}"),
            format!("cat {file} | rm x"),
            format!("cat {}-x/f", other_path.display()),
        ] {
            assert_eq!(permissions.evaluate(&command), prompt(&[]), "{command}");
        }
    }
}
