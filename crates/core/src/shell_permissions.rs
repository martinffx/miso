//! Shell Permission Rules: which commands may skip the approval prompt.
//!
//! A [`PermissionRule`] is a whitespace-separated sequence of literal words with an optional final
//! standalone `*` meaning "any number of trailing words, including zero". A command is permitted
//! when every [`Segment`] of it matches some rule in the union of Default, Config and Session
//! rules. This is a convenience filter, not a security boundary.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::mcp_permissions::{McpRule, McpRules, ServerName};
use super::shell_segments::{self, ParseOutcome, Segment};
use super::types::Session;
use super::workspace_scope::WorkspaceScope;

/// Longest accepted rule, in bytes.
pub(crate) const MAX_PERMISSION_RULE_BYTES: usize = 512;
/// Most rules a [`ShellRules`] set may hold.
pub const MAX_SESSION_PERMISSION_RULES: usize = 256;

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
pub enum RuleSetError {
    #[error("{count} permission rules, over the {MAX_SESSION_PERMISSION_RULES}-rule limit")]
    TooMany { count: usize },
}

/// A bounded, de-duplicated set of rules from one source, in first-seen order. Shell Permission
/// Rules ([`ShellRules`]) and MCP Rules (`McpRules`) are both one.
///
/// Programmatic construction (`try_from`) is strict. Deserializing a stored Session or Config is
/// lenient: a rule that no longer parses, or one past the bound, is dropped with a warning rather
/// than making the whole file unreadable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSet<R: Clone>(imbl::Vector<R>);

/// The shell Permission Rules of one source.
pub type ShellRules = RuleSet<PermissionRule>;

impl<R: Clone> Default for RuleSet<R> {
    fn default() -> Self {
        Self(imbl::Vector::new())
    }
}

impl<R: Clone + Serialize> Serialize for RuleSet<R> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter())
    }
}

impl<'de, R> Deserialize<'de> for RuleSet<R>
where
    R: Clone + PartialEq + TryFrom<String>,
    R::Error: std::fmt::Display,
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<String>::deserialize(deserializer).map(Self::lenient)
    }
}

impl<R: Clone + PartialEq> TryFrom<Vec<R>> for RuleSet<R> {
    type Error = RuleSetError;

    fn try_from(rules: Vec<R>) -> Result<Self, Self::Error> {
        let mut unique: Vec<R> = Vec::with_capacity(rules.len());
        for rule in rules {
            if !unique.contains(&rule) {
                unique.push(rule);
            }
        }
        if unique.len() > MAX_SESSION_PERMISSION_RULES {
            return Err(RuleSetError::TooMany {
                count: unique.len(),
            });
        }
        Ok(Self(unique.into_iter().collect()))
    }
}

impl<R: Clone + PartialEq> RuleSet<R> {
    /// The valid, distinct rules among `stored`, up to the bound. Everything else is dropped with
    /// a warning naming the rule, so a typo narrows permissions visibly in `miso.log` instead of
    /// stopping miso. Callers run after tracing starts (the app wiring, not config parsing).
    pub fn lenient(stored: Vec<String>) -> Self
    where
        R: TryFrom<String>,
        R::Error: std::fmt::Display,
    {
        let mut rules: Vec<R> = Vec::new();
        for text in stored {
            let preview: String = text.chars().take(80).collect();
            match R::try_from(text) {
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

    pub fn iter(&self) -> imbl::vector::Iter<'_, R, imbl::shared_ptr::DefaultSharedPtr> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// This set plus `rules`, skipping ones already present; refused if the result would exceed
    /// the bound.
    pub(crate) fn with_added(&self, rules: &[R]) -> Result<Self, RuleSetError> {
        let mut combined: Vec<R> = self.0.iter().cloned().collect();
        combined.extend_from_slice(rules);
        Self::try_from(combined)
    }

    /// This set without exactly `rule`, or `None` if it was not present.
    pub(crate) fn without(&self, rule: &R) -> Option<Self> {
        let remaining: Vec<R> = self
            .0
            .iter()
            .filter(|kept| *kept != rule)
            .cloned()
            .collect();
        // A subset of a valid set is already unique and within the bound.
        (remaining.len() != self.0.len()).then_some(Self(remaining.into_iter().collect()))
    }
}

/// The Permission Rules the permissions panel shows read-only, and where the Config ones came
/// from. The live Session rules are not here: they come from the root Session, so the panel
/// always reflects what the Agent actually enforces. The Config MCP Rules are kept apart from the
/// Session's, so the panel can tell the two sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsOverview {
    pub defaults: Vec<PermissionRule>,
    pub config: Vec<PermissionRule>,
    /// `[permissions] mcp`. A peer that predates it sends none.
    #[serde(default)]
    pub config_mcp: Vec<McpRule>,
    pub config_path: std::path::PathBuf,
    pub read_roots: Vec<std::path::PathBuf>,
}

impl PermissionsOverview {
    /// The overview for the Config's shell rules (each leniently parsed, as the Agent reads them),
    /// the `miso.toml` they came from and the read roots in force.
    pub fn new(
        shell_rules: &[String],
        config_path: std::path::PathBuf,
        read_roots: Vec<std::path::PathBuf>,
    ) -> Self {
        Self {
            defaults: default_rules(),
            config: ShellRules::lenient(shell_rules.to_vec())
                .iter()
                .cloned()
                .collect(),
            config_mcp: Vec::new(),
            config_path,
            read_roots,
        }
    }

    /// This overview with `rules` as its Config MCP Rules.
    pub fn with_config_mcp(mut self, rules: &McpRules) -> Self {
        self.config_mcp = rules.iter().cloned().collect();
        self
    }
}

impl Default for PermissionsOverview {
    fn default() -> Self {
        Self::new(&[], std::path::PathBuf::new(), Vec::new())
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
pub struct ShellPermissions {
    read_defaults: Arc<[PermissionRule]>,
    repo_defaults: Arc<[PermissionRule]>,
    config_rules: Arc<ShellRules>,
    config_mcp: Arc<McpRules>,
    scope: Arc<WorkspaceScope>,
    /// Whether calls run in an active Sandbox, Unsandboxed Requests apart.
    sandboxed: bool,
    session: watch::Receiver<Arc<SessionPermissions>>,
}

/// What the root Session says about permissions: its Session Rules (shell and MCP) and whether
/// Yolo Mode is on. One value, so a toggle wakes the same watchers a rule change does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionPermissions {
    pub(crate) rules: ShellRules,
    pub(crate) mcp: McpRules,
    pub(crate) yolo: bool,
}

/// Why Yolo Mode refused a command instead of running it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    Unreadable,
    OutsideWorkspace,
}

impl RefusalReason {
    /// The model-facing text of the refusal.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unreadable => {
                "Yolo Mode refused this command: it could not be read. Rewrite it as plain commands, without reaching outside the workspace."
            }
            Self::OutsideWorkspace => {
                "Yolo Mode refused this command: it reaches outside the workspace. Work within the workspace; if the task needs something outside it, tell the user."
            }
        }
    }
}

/// Whether a shell command may skip the approval prompt, decided in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Permitted,
    /// Yolo Mode is on and the command cannot be read or has a path argument outside the
    /// workspace: it never runs and never prompts. (A program word outside the workspace is not
    /// a refusal; it goes through the rules and may prompt.)
    Refused(RefusalReason),
    /// The user must decide. `offer` holds the rules "don't ask again" would add; it is empty
    /// when no rule could help (the command could not be read, or it leaves the workspace).
    Prompt {
        offer: Vec<PermissionRule>,
    },
}

/// Whether the built-in Default rules may permit a call. They never clear a call that asks to run
/// unsandboxed: a planted repo's `core.fsmonitor` must not run unsandboxed unchecked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultRules {
    Apply,
    Ignore,
}

/// Whether an MCP call may skip the approval prompt. There is no refusal: Yolo Mode permits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpVerdict {
    Permitted,
    Prompt,
}

/// Write handle on the Session Rules and Yolo Mode. Root loop only; a child loop is handed a
/// [`ShellPermissions`] and no writer.
#[derive(Clone)]
pub struct SessionRuleWriter {
    session: watch::Sender<Arc<SessionPermissions>>,
}

impl ShellPermissions {
    pub fn new(
        config: ShellRules,
        session: ShellRules,
        scope: WorkspaceScope,
    ) -> (Self, SessionRuleWriter) {
        let (session_tx, session_rx) = watch::channel(Arc::new(SessionPermissions {
            rules: session,
            mcp: McpRules::default(),
            yolo: false,
        }));
        let permissions = Self {
            read_defaults: defaults(READ_DEFAULTS),
            repo_defaults: defaults(REPO_DEFAULTS),
            config_rules: Arc::new(config),
            config_mcp: Arc::default(),
            scope: Arc::new(scope),
            sandboxed: false,
            session: session_rx,
        };
        (
            permissions,
            SessionRuleWriter {
                session: session_tx,
            },
        )
    }

    /// No rules at all, not even Defaults: every command prompts. For tests and entry points
    /// that predate permission rules.
    pub fn prompt_always() -> Self {
        Self {
            read_defaults: Arc::from([]),
            repo_defaults: Arc::from([]),
            config_rules: Arc::default(),
            config_mcp: Arc::default(),
            scope: Arc::new(WorkspaceScope::new(std::path::PathBuf::from("/"))),
            sandboxed: false,
            session: watch::channel(Arc::default()).1,
        }
    }

    /// Decides whether `command` may skip approval. In order: a command that cannot be read
    /// fully always prompts; so does one with a path argument outside the workspace, whichever
    /// rule would match (ADR-0005); otherwise every segment must match a rule. With Yolo Mode on,
    /// the first two cases are refused instead of prompted, and anything else is permitted,
    /// except a command whose program word is a path outside the workspace: no rule vets it
    /// otherwise, so it goes through the rules exactly as with Yolo Mode off and may prompt. The
    /// Session is read once, so the verdict and its offer come from the same snapshot. With
    /// [`DefaultRules::Ignore`], which marks an Unsandboxed Request, only Config and Session rules
    /// permit, and shape the offer. A call Yolo Mode runs in an active Sandbox gets a little more:
    /// see [`Self::evaluate_contained`].
    pub fn evaluate(&self, command: &str, defaults: DefaultRules) -> Verdict {
        let session = self.session.borrow().clone();
        if session.yolo && self.sandboxed && defaults == DefaultRules::Apply {
            return self.evaluate_contained(command, &session);
        }
        let ParseOutcome::Segments(segments) = shell_segments::parse(command) else {
            return if session.yolo {
                Verdict::Refused(RefusalReason::Unreadable)
            } else {
                Verdict::Prompt { offer: Vec::new() }
            };
        };
        let reading_only = permits(self.read_defaults.iter(), &segments);
        if self.scope.leaves_workspace(&segments, reading_only) {
            return if session.yolo {
                Verdict::Refused(RefusalReason::OutsideWorkspace)
            } else {
                Verdict::Prompt { offer: Vec::new() }
            };
        }
        if session.yolo && !self.scope.program_leaves_workspace(&segments) {
            return Verdict::Permitted;
        }
        self.by_rules(&segments, &session, defaults)
    }

    /// [`Self::evaluate`] for a call that Yolo Mode runs in an active Sandbox. It may also name
    /// paths below the shared temp dir, and redirect to a file there or in the workspace: the
    /// Sandbox stops what the lexical guard cannot see, such as a planted symlink (ADR-0017).
    fn evaluate_contained(&self, command: &str, session: &SessionPermissions) -> Verdict {
        let Some((segments, files)) = shell_segments::parse_with_redirects(command) else {
            return Verdict::Refused(RefusalReason::Unreadable);
        };
        let reading_only = permits(self.read_defaults.iter(), &segments);
        if self
            .scope
            .contained_call_leaves_workspace(&segments, &files, reading_only)
        {
            return Verdict::Refused(RefusalReason::OutsideWorkspace);
        }
        if !self.scope.program_leaves_workspace(&segments) {
            return Verdict::Permitted;
        }
        self.by_rules(&segments, session, DefaultRules::Apply)
    }

    /// Permitted when every segment matches a rule, else a prompt that offers the missing ones.
    fn by_rules(
        &self,
        segments: &[Segment],
        session: &SessionPermissions,
        defaults: DefaultRules,
    ) -> Verdict {
        let rules = self.rules(&session.rules, defaults);
        if permits(rules.clone(), segments) {
            Verdict::Permitted
        } else {
            Verdict::Prompt {
                offer: propose_rules(rules, segments),
            }
        }
    }

    /// These permissions for calls that run in an active Sandbox, or not, Unsandboxed Requests
    /// apart. Only the Shell Tool, which holds that Sandbox, may say so.
    pub fn with_active_sandbox(mut self, active: bool) -> Self {
        self.sandboxed = active;
        self
    }

    /// These permissions with `config` as the Config MCP Rules (`[permissions] mcp`).
    pub fn with_config_mcp(mut self, config: McpRules) -> Self {
        self.config_mcp = Arc::new(config);
        self
    }

    /// Decides whether a call to `tool` of `server` may skip approval: Yolo Mode permits, then a
    /// Config or Session MCP Rule that matches; otherwise the user decides. `tool` is the name the
    /// server uses.
    pub fn evaluate_mcp(&self, server: &ServerName, tool: &str) -> McpVerdict {
        let session = self.session.borrow().clone();
        let allowed = session.yolo
            || self
                .config_mcp
                .iter()
                .chain(session.mcp.iter())
                .any(|rule| rule.matches(server, tool));
        if allowed {
            McpVerdict::Permitted
        } else {
            McpVerdict::Prompt
        }
    }

    fn rules<'a>(
        &'a self,
        session: &'a ShellRules,
        defaults: DefaultRules,
    ) -> impl Iterator<Item = &'a PermissionRule> + Clone {
        self.read_defaults
            .iter()
            .chain(self.repo_defaults.iter())
            .filter(move |_| defaults == DefaultRules::Apply)
            .chain(self.config_rules.iter())
            .chain(session.iter())
    }

    /// The permission rules in force for a call: Config and Session rules, and the Default rules
    /// where `defaults` lets them apply.
    pub fn all_rules(&self, defaults: DefaultRules) -> Vec<PermissionRule> {
        let session = self.session.borrow().clone();
        self.rules(&session.rules, defaults).cloned().collect()
    }

    /// All active MCP Rules (Config and Session).
    pub fn all_mcp_rules(&self) -> Vec<McpRule> {
        let session = self.session.borrow().clone();
        self.config_mcp
            .iter()
            .chain(session.mcp.iter())
            .cloned()
            .collect()
    }

    /// A receiver that is marked changed every time the Session Rules or Yolo Mode change.
    pub fn subscribe(&self) -> watch::Receiver<Arc<SessionPermissions>> {
        self.session.clone()
    }
}

fn defaults(texts: &[&str]) -> Arc<[PermissionRule]> {
    texts.iter().map(|text| default_rule(text)).collect()
}

impl SessionRuleWriter {
    /// Publishes `session`'s rules and yolo flag (loop start, new session, every rule or yolo
    /// change). Readers are only woken when any differs.
    pub fn sync(&self, session: &Session) {
        self.session.send_if_modified(|current| {
            if current.rules == *session.shell_rules()
                && current.mcp == *session.mcp_rules()
                && current.yolo == session.yolo()
            {
                return false;
            }
            *current = Arc::new(SessionPermissions {
                rules: session.shell_rules().clone(),
                mcp: session.mcp_rules().clone(),
                yolo: session.yolo(),
            });
            true
        });
    }
}

/// What a loop may do with shell Permission Rules. Every loop can read them; only the root loop
/// is given the writer, so "children never write" is a fact about the value passed in.
#[derive(Clone)]
pub enum LoopRules {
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
    pub fn reader(&self) -> Option<&ShellPermissions> {
        match self {
            Self::None => None,
            Self::Child(reader, _) | Self::Root { reader, .. } => Some(reader),
        }
    }

    pub fn writer(&self) -> Option<&SessionRuleWriter> {
        match self {
            Self::Root { writer, .. } => Some(writer),
            Self::None | Self::Child(..) => None,
        }
    }

    /// Where a child loop sends the rules the user chose to remember.
    pub fn remember_sink(&self) -> Option<&RememberSink> {
        match self {
            Self::Child(_, sink) => sink.as_ref(),
            Self::None | Self::Root { .. } => None,
        }
    }
}

/// The rules a user-approved call asked to remember: those of one kind, never mixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberedRules {
    Shell(Vec<PermissionRule>),
    Mcp(Vec<McpRule>),
}

/// A child loop's line to its coordinator for "always allow" rules. Internal: the UI never sees it.
pub type RememberSink = tokio::sync::mpsc::UnboundedSender<RememberedRules>;

#[cfg(test)]
mod tests;
