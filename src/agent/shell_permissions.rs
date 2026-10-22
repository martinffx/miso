//! Shell Permission Rules: which commands may skip the approval prompt.
//!
//! A [`PermissionRule`] is a whitespace-separated sequence of literal words with an optional final
//! standalone `*` meaning "any number of trailing words, including zero". A command is permitted
//! when every [`Segment`] of it matches some rule in the union of Default, Config and Session
//! rules. This is a convenience filter, not a security boundary.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::shell_segments::{self, ParseOutcome, Segment};
use super::workspace_scope::WorkspaceScope;

/// Longest accepted rule, in bytes.
pub(crate) const MAX_PERMISSION_RULE_BYTES: usize = 512;
/// Most rules a [`ShellRules`] set may hold.
pub(crate) const MAX_SESSION_PERMISSION_RULES: usize = 256;

/// Defaults that only read files. They are the only commands allowed to name a read-only
/// workspace (`[permissions] read_roots`). A Default matches ANY arguments after its program, so
/// each program here must have no switch that runs another program or writes a file (ADR-0005).
/// That is why `rg` (`--pre`), `fd` (`-x`), `tree` (`-o`) and `git diff/log/show` (`--output`) are
/// not Defaults. (`git status` is the one accepted exception; see [`REPO_DEFAULTS`].)
const READ_DEFAULTS: &[&str] = &[
    "ls *", "pwd", "cat *", "head *", "tail *", "wc *", "grep *", "which *", "echo *",
];

/// Defaults that inspect the repository itself. Bare `git branch` matches only the argument-less
/// invocation; `git status *` also matches plain `git status`.
// review-decision: `git status *` is a Default although git runs repo-config hooks (core.fsmonitor) and write/edit can change .git/config unprompted — Miso trusts the model it runs and is not hardened against prompt injection (ADR-0001/0005). Reconsider if Miso must defend against a prompt-injected model or write/edit gain an approval gate.
const REPO_DEFAULTS: &[&str] = &["git status *", "git branch"];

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
///
/// Programmatic construction (`try_from`) is strict. Deserializing a stored Session or Config is
/// lenient: a rule that no longer parses, or one past the bound, is dropped with a warning rather
/// than making the whole file unreadable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(into = "Vec<PermissionRule>")]
pub struct ShellRules(imbl::Vector<PermissionRule>);

impl<'de> Deserialize<'de> for ShellRules {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<String>::deserialize(deserializer).map(Self::lenient)
    }
}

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
        Ok(Self(unique.into_iter().collect()))
    }
}

impl From<ShellRules> for Vec<PermissionRule> {
    fn from(rules: ShellRules) -> Self {
        rules.0.into_iter().collect()
    }
}

impl ShellRules {
    /// The valid, distinct rules among `stored`, up to the bound. Everything else is dropped with
    /// a warning naming the rule, so a typo narrows permissions visibly in `miso.log` instead of
    /// stopping miso. Callers run after tracing starts (the app wiring, not config parsing).
    pub(crate) fn lenient(stored: Vec<String>) -> Self {
        let mut rules: Vec<PermissionRule> = Vec::new();
        for text in stored {
            let preview: String = text.chars().take(80).collect();
            match PermissionRule::try_from(text) {
                Ok(rule) if rules.contains(&rule) => {}
                Ok(_) if rules.len() == MAX_SESSION_PERMISSION_RULES => {
                    tracing::warn!(rule = %preview, "dropping a permission rule: over the {MAX_SESSION_PERMISSION_RULES}-rule limit");
                }
                Ok(rule) => rules.push(rule),
                Err(error) => {
                    tracing::warn!(rule = %preview, %error, "dropping an invalid permission rule");
                }
            }
        }
        Self(rules.into_iter().collect())
    }

    pub(crate) fn iter(
        &self,
    ) -> imbl::vector::Iter<'_, PermissionRule, imbl::shared_ptr::DefaultSharedPtr> {
        self.0.iter()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// This set plus `rules`, skipping ones already present; refused if the result would exceed
    /// the bound.
    pub(crate) fn with_added(&self, rules: &[PermissionRule]) -> Result<Self, ShellRulesError> {
        let mut combined: Vec<PermissionRule> = self.0.iter().cloned().collect();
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
        (remaining.len() != self.0.len()).then_some(Self(remaining.into_iter().collect()))
    }
}

/// The built-in Default Permissions.
pub(crate) fn default_rules() -> Vec<PermissionRule> {
    READ_DEFAULTS
        .iter()
        .chain(REPO_DEFAULTS)
        .map(|text| default_rule(text))
        .collect()
}

fn default_rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).expect("built-in default rule is valid")
}

/// True when `segments` is non-empty and every segment matches at least one of `rules`.
fn permits<'a>(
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
fn propose_rules<'a>(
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

/// The rule "don't ask again" offers for one unmatched segment: exactly that segment, never a
/// wildcard. A wildcard on a launcher or interpreter (`sh *`, `python *`, `env *`) would approve
/// arbitrary code. `None` when the segment cannot be written as a rule that matches itself
/// (a word that contains whitespace or `*`).
fn propose_for(segment: &Segment) -> Option<PermissionRule> {
    // `rm -rf '*'` removes a file literally named `*`, but the rule `rm -rf *` is the glob.
    if segment.words.iter().any(|word| word.contains('*')) {
        return None;
    }
    PermissionRule::try_from(segment.words.join(" "))
        .ok()
        .filter(|rule| rule.matches(segment))
}

/// Read handle on the rules in force. Cheap to clone: every clone sees Session Rule changes made
/// through the one [`SessionRuleWriter`]. Cloned into `ShellTool` and into every loop, root and
/// child; only the root loop is given the writer.
#[derive(Clone)]
pub(crate) struct ShellPermissions {
    read_defaults: Arc<[PermissionRule]>,
    repo_defaults: Arc<[PermissionRule]>,
    config_rules: Arc<ShellRules>,
    scope: Arc<WorkspaceScope>,
    session_rules: watch::Receiver<Arc<ShellRules>>,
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
    session_rules: watch::Sender<Arc<ShellRules>>,
}

impl ShellPermissions {
    pub(crate) fn new(
        config: ShellRules,
        session: ShellRules,
        scope: WorkspaceScope,
    ) -> (Self, SessionRuleWriter) {
        let (session_tx, session_rx) = watch::channel(Arc::new(session));
        let permissions = Self {
            read_defaults: defaults(READ_DEFAULTS),
            repo_defaults: defaults(REPO_DEFAULTS),
            config_rules: Arc::new(config),
            scope: Arc::new(scope),
            session_rules: session_rx,
        };
        (
            permissions,
            SessionRuleWriter {
                session_rules: session_tx,
            },
        )
    }

    /// No rules at all, not even Defaults: every command prompts. For tests and entry points
    /// that predate permission rules.
    pub(crate) fn prompt_always() -> Self {
        Self {
            read_defaults: Arc::from([]),
            repo_defaults: Arc::from([]),
            config_rules: Arc::default(),
            scope: Arc::new(WorkspaceScope::new(std::path::PathBuf::from("/"))),
            session_rules: watch::channel(Arc::default()).1,
        }
    }

    /// Decides whether `command` may skip approval. In order: a command that cannot be read
    /// fully always prompts; so does one with a path argument outside the workspace, whichever
    /// rule would match (ADR-0005); otherwise every segment must match a rule. The Session Rules
    /// are read once, so the verdict and its offer come from the same rule set.
    pub(crate) fn evaluate(&self, command: &str) -> Verdict {
        let ParseOutcome::Segments(segments) = shell_segments::parse(command) else {
            return Verdict::Prompt { offer: Vec::new() };
        };
        if self
            .scope
            .leaves_workspace(&segments, permits(self.read_defaults.iter(), &segments))
        {
            return Verdict::Prompt { offer: Vec::new() };
        }
        let session = self.session_rules.borrow().clone();
        let rules = self.rules(&session);
        if permits(rules.clone(), &segments) {
            Verdict::Permitted
        } else {
            Verdict::Prompt {
                offer: propose_rules(rules, &segments),
            }
        }
    }

    fn rules<'a>(
        &'a self,
        session: &'a ShellRules,
    ) -> impl Iterator<Item = &'a PermissionRule> + Clone {
        self.read_defaults
            .iter()
            .chain(self.repo_defaults.iter())
            .chain(self.config_rules.iter())
            .chain(session.iter())
    }

    /// A receiver that is marked changed every time the Session Rules change.
    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<ShellRules>> {
        self.session_rules.clone()
    }
}

fn defaults(texts: &[&str]) -> Arc<[PermissionRule]> {
    texts.iter().map(|text| default_rule(text)).collect()
}

impl SessionRuleWriter {
    /// Replaces the whole Session Rule set (loop start, new session, every rule change). Readers
    /// are only woken when the set actually differs.
    pub(crate) fn replace(&self, rules: ShellRules) {
        self.session_rules.send_if_modified(|current| {
            if **current == rules {
                return false;
            }
            *current = Arc::new(rules);
            true
        });
    }
}

/// What a loop may do with shell Permission Rules. Every loop can read them; only the root loop
/// is given the writer, so "children never write" is a fact about the value passed in.
pub(crate) enum LoopRules {
    /// No rules: the loop prompts for every shell command (legacy entry points and tests).
    None,
    /// A child loop: reads the rules its Delegating Session holds, never writes them. When a
    /// user-approved call offers rules to remember, it hands them to its coordinator, which
    /// passes them to the root. `None` drops them.
    Child(ShellPermissions, Option<RememberSink>),
    /// The root loop: reads the rules and is the only one that writes the Session Rules.
    Root {
        reader: ShellPermissions,
        writer: SessionRuleWriter,
    },
}

impl LoopRules {
    pub(crate) fn reader(&self) -> Option<&ShellPermissions> {
        match self {
            Self::None => None,
            Self::Child(reader, _) | Self::Root { reader, .. } => Some(reader),
        }
    }

    pub(crate) fn writer(&self) -> Option<&SessionRuleWriter> {
        match self {
            Self::Root { writer, .. } => Some(writer),
            Self::None | Self::Child(..) => None,
        }
    }

    /// Where a child loop sends the rules the user chose to remember.
    pub(crate) fn remember_sink(&self) -> Option<&RememberSink> {
        match self {
            Self::Child(_, sink) => sink.as_ref(),
            Self::None | Self::Root { .. } => None,
        }
    }
}

/// A child loop's line to its coordinator for "always allow" rules. Internal: the UI never sees it.
pub(crate) type RememberSink = tokio::sync::mpsc::UnboundedSender<Vec<PermissionRule>>;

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
        assert_eq!(defaults.len(), READ_DEFAULTS.len() + REPO_DEFAULTS.len());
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
        assert_eq!(deduped.iter().count(), 2);
        assert_eq!(
            deduped.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["ls *", "pwd"]
        );

        let at_limit: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
            .map(|n| rule(&format!("cmd{n}")))
            .collect();
        assert_eq!(
            ShellRules::try_from(at_limit.clone()).map(|r| r.iter().count()),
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
        assert_eq!(
            ShellRules::try_from(many_dupes).map(|r| r.iter().count()),
            Ok(1)
        );
    }

    fn proposals(segments: &[&[&str]]) -> Vec<String> {
        let segments: Vec<Segment> = segments.iter().map(|words| seg(words)).collect();
        propose_rules(&default_rules(), &segments)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn proposes_the_exact_segment_never_a_wildcard() {
        // A wildcard on a launcher or interpreter would approve arbitrary code.
        assert_eq!(
            proposals(&[&["cargo", "publish", "--dry-run"]]),
            ["cargo publish --dry-run"]
        );
        assert_eq!(proposals(&[&["python", "build.py"]]), ["python build.py"]);
        assert_eq!(proposals(&[&["sh", "x.sh"]]), ["sh x.sh"]);
        assert_eq!(proposals(&[&["rm", "-rf", "/tmp/x"]]), ["rm -rf /tmp/x"]);
        assert_eq!(proposals(&[&["make"]]), ["make"]);
        assert_eq!(proposals(&[&["git"]]), ["git"]);
    }

    #[test]
    fn skips_already_matched_segments_and_dedupes() {
        assert_eq!(
            proposals(&[
                &["git", "status"],
                &["cargo", "publish"],
                &["rm", "a"],
                &["cargo", "publish"],
                &["rm", "b"],
            ]),
            ["cargo publish", "rm a", "rm b"]
        );
        assert!(proposals(&[&["git", "status"], &["ls", "-la"]]).is_empty());
        assert!(proposals(&[]).is_empty());
    }

    #[test]
    fn unexpressible_segments_withhold_the_whole_offer() {
        // `rm -rf '*'` removes a file literally named `*`; an "exact" rule `rm -rf *` would be
        // the glob that matches every argument.
        assert!(proposals(&[&["rm", "-rf", "*"]]).is_empty());
        assert!(proposals(&[&["rm", "-f", "*.o"]]).is_empty());
        assert!(proposals(&[&["make", "a*b"]]).is_empty());
        // An exact rule for `rm -f "a b"` would split into three words and never match.
        assert!(proposals(&[&["rm", "-f", "a b"]]).is_empty());
        assert!(proposals(&[&["curl", "x"], &["rm", "-f", "a b"]]).is_empty());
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

    fn texts(rules: &[PermissionRule]) -> Vec<String> {
        rules.iter().map(ToString::to_string).collect()
    }

    fn permitted(permissions: &ShellPermissions, command: &str) -> bool {
        permissions.evaluate(command) == Verdict::Permitted
    }

    fn offer(permissions: &ShellPermissions, command: &str) -> Vec<String> {
        match permissions.evaluate(command) {
            Verdict::Prompt { offer } => texts(&offer),
            Verdict::Permitted => panic!("{command:?} was permitted"),
        }
    }

    fn for_tests(config: ShellRules, session: ShellRules) -> (ShellPermissions, SessionRuleWriter) {
        ShellPermissions::new(
            config,
            session,
            crate::agent::workspace_scope::WorkspaceScope::for_tests(),
        )
    }

    #[test]
    fn prompt_always_permits_nothing() {
        let permissions = ShellPermissions::prompt_always();
        assert!(!permitted(&permissions, "ls"));
        assert!(!permitted(&permissions, "git status"));
        assert_eq!(offer(&permissions, "ls"), ["ls"]);
    }

    #[test]
    fn evaluate_permits_the_union_of_default_config_and_session() {
        let (permissions, _writer) =
            for_tests(shell_rules(&["cargo test *"]), shell_rules(&["npm run *"]));
        assert!(permitted(&permissions, "git status"));
        assert!(permitted(&permissions, "cargo test --lib"));
        assert!(permitted(&permissions, "npm run build"));
        assert!(permitted(
            &permissions,
            "git status && cargo test && npm run x"
        ));
        assert!(!permitted(&permissions, "cargo publish"));
        assert!(!permitted(&permissions, "git status && cargo publish"));
        assert!(!permitted(&permissions, "npm publish"));
    }

    #[test]
    fn offer_skips_segments_any_source_already_permits() {
        let (permissions, _writer) =
            for_tests(shell_rules(&["cargo test *"]), ShellRules::default());
        assert_eq!(
            offer(&permissions, "git status && cargo test && rm x"),
            ["rm x"]
        );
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
        assert_eq!(permissions.evaluate("rm build/x"), prompt(&["rm build/x"]));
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
            prompt(&["/usr/bin/git status"])
        );
    }

    #[test]
    fn prompt_always_offers_rules_but_permits_nothing() {
        let permissions = ShellPermissions::prompt_always();
        assert_eq!(permissions.evaluate("ls"), prompt(&["ls"]));
        assert_eq!(permissions.evaluate("git status"), prompt(&["git status"]));
    }

    #[test]
    fn replace_is_visible_to_clones_and_wakes_subscribers() {
        let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
        let clone = permissions.clone();
        let mut changes = clone.subscribe();
        assert!(!permitted(&clone, "make build"));
        assert!(!changes.has_changed().unwrap());

        writer.replace(shell_rules(&["make *"]));
        assert!(permitted(&clone, "make build"));
        assert!(permitted(&permissions, "make build"));
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();

        writer.replace(ShellRules::default());
        assert!(!permitted(&clone, "make build"));
        assert!(changes.has_changed().unwrap());
    }

    #[test]
    fn an_identical_replace_wakes_nobody() {
        let (permissions, writer) = for_tests(ShellRules::default(), shell_rules(&["make *"]));
        let changes = permissions.subscribe();
        writer.replace(shell_rules(&["make *"]));
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn replace_touches_only_session_rules() {
        let (permissions, writer) =
            for_tests(shell_rules(&["cargo test *"]), shell_rules(&["make *"]));
        writer.replace(ShellRules::default());
        assert!(permitted(&permissions, "cargo test"));
        assert!(permitted(&permissions, "git status"));
        assert!(!permitted(&permissions, "make all"));
    }

    #[test]
    fn with_added_dedupes_and_is_bounded() {
        let added = ShellRules::default()
            .with_added(&[rule("make *"), rule("make  *"), rule("just *")])
            .expect("within bounds");
        assert_eq!(texts(&Vec::from(added.clone())), ["make *", "just *"]);
        assert_eq!(added.with_added(&[rule("make *")]).as_ref(), Ok(&added));

        let full = ShellRules::try_from(
            (0..MAX_SESSION_PERMISSION_RULES)
                .map(|n| rule(&format!("cmd{n}")))
                .collect::<Vec<_>>(),
        )
        .expect("at the limit");
        assert_eq!(
            full.with_added(&[rule("one-too-many")]),
            Err(ShellRulesError::TooMany {
                count: MAX_SESSION_PERMISSION_RULES + 1
            })
        );
        // A rule that is already present still fits.
        assert_eq!(full.with_added(&[rule("cmd0")]).as_ref(), Ok(&full));
    }

    #[test]
    fn without_removes_exactly_one_rule() {
        let rules = shell_rules(&["make *", "just *"]);
        // `make` is not `make *`.
        assert_eq!(rules.without(&rule("make")), None);
        assert_eq!(
            rules.without(&rule("make *")),
            Some(shell_rules(&["just *"]))
        );
    }

    #[tokio::test]
    async fn subscribers_are_woken_by_a_change() {
        let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
        let mut changes = permissions.subscribe();
        writer.replace(shell_rules(&["make *"]));
        changes.changed().await.expect("sender alive");
        assert_eq!(
            *changes.borrow_and_update(),
            Arc::new(shell_rules(&["make *"]))
        );
    }

    #[test]
    fn shell_rules_serde_round_trips() {
        let json = serde_json::to_string(&shell_rules(&["ls *", "pwd"])).expect("serializes");
        assert_eq!(json, "[\"ls *\",\"pwd\"]");
        assert_eq!(
            serde_json::from_str::<ShellRules>(&json).expect("round trips"),
            shell_rules(&["ls *", "pwd"])
        );
    }

    #[test]
    fn stored_rules_that_no_longer_parse_are_dropped_not_fatal() {
        let loaded: ShellRules =
            serde_json::from_str("[\"ls *\",\"\",\"a*b\",\"ls *\",\"pwd\"]").expect("lenient");
        assert_eq!(loaded, shell_rules(&["ls *", "pwd"]));
        assert!(serde_json::from_str::<ShellRules>("[1]").is_err());
    }

    #[test]
    fn stored_rules_past_the_bound_are_dropped_not_fatal() {
        let oversized = serde_json::to_string(
            &(0..=MAX_SESSION_PERMISSION_RULES)
                .map(|n| format!("cmd{n}"))
                .collect::<Vec<_>>(),
        )
        .expect("serializes");
        let loaded: ShellRules = serde_json::from_str(&oversized).expect("lenient");
        assert_eq!(loaded.iter().count(), MAX_SESSION_PERMISSION_RULES);
        assert!(
            loaded
                .iter()
                .all(|rule| rule.to_string() != format!("cmd{MAX_SESSION_PERMISSION_RULES}"))
        );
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
