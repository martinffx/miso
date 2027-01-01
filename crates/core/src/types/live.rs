//! State that exists only while a Session is live. Never written to a Session Log.

use crate::config::mcp::ServerSource;
use crate::config::{ConfigState, McpProblem, ProjectServerSummary, ProjectServersSummary};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::mcp_permissions::ServerName;
use crate::protocol::{AgentError, PreparationFailure, SubmissionId};
use crate::provider::types::ProviderPause;
use crate::tool::context::ToolProgress;
use crate::types::{
    ContextBreakdown, DelegationMetadata, ItemId, RunOutcome, Session, TurnId, TurnOutput,
};
use std::sync::Arc;
use uuid::Uuid;

/// A change to a Session's live state: emitted on a draft, applied by `Session::apply_live`,
/// never logged. Children join as their writer converts.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum LiveChange {
    /// Only while the original ACP prompt can still take an answer.
    ExternalPermissions(Arc<Vec<super::ExternalPermission>>),
    /// Negotiated on connection, cleared on disconnect.
    RuntimeCapabilities(Option<Arc<super::RuntimeCapabilities>>),
    /// The loop's active mode id.
    Mode(String),
    /// The saved config and its overrides.
    Config(Arc<ConfigState>),
    /// The last error; `None` clears it.
    Error(Option<AgentError>),
    /// Why a submission's context could not be prepared. Tagged by the submission, so a repeated
    /// identical batch for a new submission is still a new one to the UI. An empty batch clears
    /// the last one.
    PreparationFailed {
        submission_id: SubmissionId,
        failures: Vec<PreparationFailure>,
    },
    /// The Turn Output tally, set whole. The Agent never emits it during a turn (every Replica
    /// folds the tally itself); a Snapshot carries it so a late follower starts from the tally.
    TurnOutput(TurnOutput),
    /// The Provider Pause the call in progress is waiting out; `None` once it is over. A
    /// Snapshot's `live` never holds it, since an older Client could not read that.
    ProviderPause(Option<ProviderPause>),
    /// Estimates for the most recently reported usage of this Session.
    ContextBreakdown(Option<Arc<ContextBreakdown>>),
    /// What the root's MCP servers are doing, set whole. Root only; a new Session keeps it.
    Mcp(Arc<McpState>),
    /// The root's `.mcp.json` and the answer for it; `None` when it has none to show, such as a
    /// file that is gone or a root the user marked untrusted. Root only. A Snapshot carries it in
    /// a field of its own, so an older Client reads the Snapshot.
    ProjectServers(Option<Arc<ProjectServersSummary>>),
    /// A child started: its own feed follows. Sent again for each later Assignment of a Subagent,
    /// and can repeat for one already announced.
    /// Root only. A follower learns of the child from this; the Live Session lists it through the
    /// root's `children`, so applying it changes nothing.
    ChildStarted {
        session_id: Uuid,
        delegation: DelegationMetadata,
    },
    /// A child's loop has finished, with how it ended (a loop that ended with an error is
    /// `Failed`). Distinct from the feed closing: the root's feed stays open and the settled
    /// child stays listed. Applying it changes nothing.
    ChildEnded {
        session_id: Uuid,
        outcome: RunOutcome,
        /// A follower can replay a later Assignment's log before this end arrives.
        /// Pair the final report with the number of the Assignment that ended.
        #[serde(
            rename = "assignment_context",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        context_breakdown: Option<(u32, Arc<ContextBreakdown>)>,
    },
}

impl Session {
    /// The report a child can send with its Assignment's end after its feed closes.
    pub fn assignment_breakdown(&self) -> Option<(u32, Arc<ContextBreakdown>)> {
        Some((
            self.delegation()?.assignment_number(),
            self.live().context_breakdown()?.clone(),
        ))
    }
}

/// What a root's MCP servers are doing: a status per server, in the order their tools register,
/// and the faults that belong to no server. Live only. A failure reason or a problem may name a
/// server, a setting, or a tool the server lists (cleaned and bounded), and quotes no configured
/// value. A `summary` holds the command, arguments and URL as written, but no value of `env` or
/// `headers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpState {
    pub servers: Vec<McpServerState>,
    pub problems: Vec<McpProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpServerState {
    pub name: ServerName,
    pub status: McpStatus,
    /// Absent in an older Daemon's state.
    #[serde(default)]
    pub source: ServerSource,
    /// The target as written, the variables it reads and the names of its `env` or `headers`
    /// entries, never a value.
    #[serde(default)]
    pub summary: Option<ProjectServerSummary>,
    /// The tools the model is offered, by the server's own names. A long name is cut.
    #[serde(default)]
    pub tools: Vec<String>,
    /// A change to the server waits for the turn to end.
    #[serde(default)]
    pub pending: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl McpServerState {
    pub fn new(name: &str, status: McpStatus) -> Self {
        Self {
            name: ServerName::try_from(name.to_owned()).unwrap(),
            status,
            source: ServerSource::default(),
            summary: None,
            tools: Vec::new(),
            pending: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpStatus {
    Connecting,
    Connected,
    /// Turned off in `miso.toml`: listed, never started.
    Disabled,
    /// Why the server is not used, in fixed words.
    Failed(String),
}

impl LiveState {
    pub(crate) fn apply(&mut self, change: &LiveChange) {
        match change {
            LiveChange::ExternalPermissions(pending) => self.external_permissions = pending.clone(),
            LiveChange::RuntimeCapabilities(caps) => {
                if self.runtime_capabilities != *caps {
                    self.runtime_capabilities = caps.clone();
                }
            }
            LiveChange::Mode(mode) => self.set_mode(mode),
            LiveChange::Config(config) => self.set_config(config.clone()),
            LiveChange::Error(error) => self.apply_error(error.as_ref()),
            LiveChange::PreparationFailed {
                submission_id,
                failures,
            } => self.set_preparation_failures(*submission_id, failures.clone()),
            LiveChange::TurnOutput(tally) => self.turn_output = *tally,
            LiveChange::ProviderPause(pause) => self.provider_pause = *pause,
            LiveChange::ContextBreakdown(details) => self.set_context_breakdown(details.clone()),
            LiveChange::Mcp(state) => self.set_mcp(state.clone()),
            LiveChange::ProjectServers(summary) => self.set_project_servers(summary.clone()),
            // The child's own feed and the root's `children` carry these; see the variants.
            LiveChange::ChildStarted { .. } | LiveChange::ChildEnded { .. } => {}
        }
    }
}

/// Live-only state carried by a Session in a `#[serde(skip)]` field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    external_permissions: Arc<Vec<super::ExternalPermission>>,
    runtime_capabilities: Option<Arc<super::RuntimeCapabilities>>,
    /// A copy of the loop's active mode id, set by the loop. Empty until the loop first publishes.
    mode: Arc<str>,
    /// The last error, replaced whole and cleared on the next submit.
    error: Option<Arc<AgentError>>,
    /// Why the last user turn's context could not be prepared, and the submission it was for;
    /// goes with `pending_restorations`.
    preparation: Option<(SubmissionId, imbl::Vector<PreparationFailure>)>,
    /// The latest progress of each running tool, pruned when the tool settles.
    tool_progress: imbl::HashMap<ItemId, Arc<ToolProgress>>,
    /// The saved config and its overrides, root only; the loop sets it and a new Session keeps it.
    config: Option<Arc<ConfigState>>,
    /// The latest Session of each child, root only, in launch order (a map keyed by the random
    /// session id would sort them arbitrarily).
    children: imbl::Vector<(Uuid, Session)>,
    /// The streaming turn's output tally, folded from deltas and usage events on every Replica.
    turn_output: TurnOutput,
    /// The wait of the call in progress, if a Provider Pause holds it.
    provider_pause: Option<ProviderPause>,
    context_breakdown: Option<Arc<ContextBreakdown>>,
    /// The root's MCP servers; none until a root with servers or configuration problems publishes
    /// them, and a new Session keeps it.
    mcp: Option<Arc<McpState>>,
    /// The root's `.mcp.json` and the answer for it; none when there is nothing to answer.
    project_servers: Option<Arc<ProjectServersSummary>>,
}

/// Live state is the same when every field is. The destructuring is exhaustive, so a new field
/// must be handled.
impl Same for LiveState {
    fn same(&self, other: &Self) -> bool {
        let LiveState {
            external_permissions,
            runtime_capabilities,
            mode,
            error,
            preparation,
            tool_progress,
            config,
            children,
            turn_output,
            provider_pause,
            context_breakdown,
            mcp,
            project_servers,
        } = self;
        let LiveState {
            external_permissions: other_external_permissions,
            runtime_capabilities: other_runtime_capabilities,
            mode: other_mode,
            error: other_error,
            preparation: other_preparation,
            tool_progress: other_tool_progress,
            config: other_config,
            children: other_children,
            turn_output: other_turn_output,
            provider_pause: other_provider_pause,
            context_breakdown: other_context_breakdown,
            mcp: other_mcp,
            project_servers: other_project_servers,
        } = other;
        mode.same(other_mode)
            && external_permissions.same(other_external_permissions)
            && runtime_capabilities.same(other_runtime_capabilities)
            && error.same(other_error)
            && match (preparation, other_preparation) {
                (None, None) => true,
                (Some((id, failures)), Some((other_id, other_failures))) => {
                    id == other_id && same_vec(failures, other_failures)
                }
                _ => false,
            }
            && same_map(tool_progress, other_tool_progress)
            && config.same(other_config)
            && mcp.same(other_mcp)
            && project_servers == other_project_servers
            && turn_output == other_turn_output
            && provider_pause == other_provider_pause
            && context_breakdown.same(other_context_breakdown)
            && same_vec_by(children, other_children, |(id, a), (other_id, b)| {
                id == other_id && a.same(b)
            })
    }
}

impl LiveState {
    pub fn external_permissions(&self) -> &Arc<Vec<super::ExternalPermission>> {
        &self.external_permissions
    }

    pub fn runtime_capabilities(&self) -> Option<&Arc<super::RuntimeCapabilities>> {
        self.runtime_capabilities.as_ref()
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn error(&self) -> Option<&Arc<AgentError>> {
        self.error.as_ref()
    }

    /// The failures of the last batch, empty when none.
    pub fn preparation_failures(&self) -> imbl::Vector<PreparationFailure> {
        self.preparation
            .as_ref()
            .map(|(_, failures)| failures.clone())
            .unwrap_or_default()
    }

    /// The submission the last batch of preparation failures was for.
    pub fn preparation_submission(&self) -> Option<SubmissionId> {
        self.preparation.as_ref().map(|(id, _)| *id)
    }

    pub fn tool_progress(&self) -> &imbl::HashMap<ItemId, Arc<ToolProgress>> {
        &self.tool_progress
    }

    pub fn config(&self) -> Option<&Arc<ConfigState>> {
        self.config.as_ref()
    }

    pub fn children(&self) -> &imbl::Vector<(Uuid, Session)> {
        &self.children
    }

    pub fn child(&self, id: Uuid) -> Option<&Session> {
        self.children
            .iter()
            .find_map(|(child, session)| (*child == id).then_some(session))
    }

    pub fn mcp(&self) -> Option<&Arc<McpState>> {
        self.mcp.as_ref()
    }

    pub fn project_servers(&self) -> Option<&Arc<ProjectServersSummary>> {
        self.project_servers.as_ref()
    }

    pub fn context_breakdown(&self) -> Option<&Arc<ContextBreakdown>> {
        self.context_breakdown.as_ref()
    }

    pub fn set_context_breakdown(&mut self, breakdown: impl Into<Option<Arc<ContextBreakdown>>>) {
        let breakdown = breakdown.into();
        if self.context_breakdown != breakdown {
            self.context_breakdown = breakdown;
        }
    }

    pub fn turn_output(&self) -> &TurnOutput {
        &self.turn_output
    }

    pub fn provider_pause(&self) -> Option<ProviderPause> {
        self.provider_pause
    }

    pub fn start_turn_output(&mut self, turn_id: TurnId) {
        self.turn_output = TurnOutput::start(turn_id);
    }

    pub(crate) fn stream_output(&mut self, bytes: usize) {
        self.turn_output.stream(bytes);
    }

    pub fn record_output(&mut self, output: u64) {
        self.turn_output.record(output);
    }

    pub(crate) fn clear_turn_output(&mut self) {
        self.turn_output = TurnOutput::default();
    }

    pub fn set_mode(&mut self, mode: &str) {
        if *self.mode != *mode {
            self.mode = Arc::from(mode);
        }
    }

    pub fn set_config(&mut self, config: Arc<ConfigState>) {
        if !self
            .config
            .as_ref()
            .is_some_and(|known| known.same(&config))
        {
            self.config = Some(config);
        }
    }

    /// A state equal to the held one keeps the held pointer.
    pub fn set_mcp(&mut self, state: Arc<McpState>) {
        if self.mcp.as_deref() != Some(&*state) {
            self.mcp = Some(state);
        }
    }

    /// A summary equal to the held one keeps the held pointer.
    pub fn set_project_servers(&mut self, summary: impl Into<Option<Arc<ProjectServersSummary>>>) {
        let summary = summary.into();
        if self.project_servers != summary {
            self.project_servers = summary;
        }
    }

    pub fn set_tool_progress(&mut self, tool_item_id: ItemId, progress: ToolProgress) {
        self.tool_progress.insert(tool_item_id, Arc::new(progress));
    }

    pub fn prune_tool_progress(&mut self, tool_item_id: ItemId) {
        if self.tool_progress.contains_key(&tool_item_id) {
            self.tool_progress.remove(&tool_item_id);
        }
    }

    /// Drops the progress of every tool `keep` does not name.
    pub fn retain_tool_progress(&mut self, keep: impl Fn(ItemId) -> bool) {
        let dropped: Vec<ItemId> = self
            .tool_progress
            .keys()
            .copied()
            .filter(|id| !keep(*id))
            .collect();
        for id in dropped {
            self.tool_progress.remove(&id);
        }
    }

    pub fn clear_tool_progress(&mut self) {
        if !self.tool_progress.is_empty() {
            self.tool_progress.clear();
        }
    }

    /// Records the latest Session of a child: appended on first sight, so the order is the launch
    /// order, and replaced after that. An Assignment never goes back to running once settled, so a
    /// late running version of that Assignment, or of an earlier one, is dropped. The Subagent's
    /// next Assignment is not: it replaces the settled copy.
    pub fn put_child(&mut self, child: Session) {
        let id = child.id();
        let settled = |session: &Session| session.delegation().is_some_and(|d| d.is_settled());
        let number = |session: &Session| session.delegation().map_or(0, |d| d.assignment_number());
        match self.children.iter().position(|(known, _)| *known == id) {
            Some(index) => {
                let listed = &self.children[index].1;
                if settled(listed) && !settled(&child) && number(&child) <= number(listed) {
                    return;
                }
                // A child that is the same as the stored one keeps the stored pointer.
                if !self.children[index].1.same(&child) {
                    self.children[index].1 = child;
                }
            }
            None => self.children.push_back((id, child)),
        }
    }

    /// Forgets the copy of child `id`, which nothing follows any more.
    pub fn remove_child(&mut self, id: Uuid) {
        if let Some(index) = self.children.iter().position(|(known, _)| *known == id) {
            self.children.remove(index);
        }
    }

    /// Records an error against a child the root knows and settles the listed copy's delegation
    /// as Failed with it, so an unsettled child no longer holds the root live; an unknown child
    /// has nowhere to show it. A copy that already settled keeps its outcome.
    pub fn fail_child(&mut self, id: Uuid, error: AgentError) {
        let Some(index) = self.children.iter().position(|(known, _)| *known == id) else {
            return;
        };
        let child = &mut self.children[index].1;
        let outcome = RunOutcome::Failed {
            error: error.to_string(),
            incomplete_response: String::new(),
        };
        // A refusal means the copy is already settled, which is the state wanted.
        let _ = crate::types::apply_decider(child, |s| s.settle_delegation(outcome));
        child.live_mut().provider_pause = None;
        child.live_mut().set_error(error);
    }

    /// Installs a fresh error pointer every time, because the UI detects a new error by pointer
    /// and a repeated identical one is still new; clearing no error is a no-op.
    fn apply_error(&mut self, error: Option<&AgentError>) {
        match error {
            Some(error) => self.error = Some(Arc::new(error.clone())),
            None if self.error.is_some() => self.error = None,
            None => {}
        }
    }

    pub fn set_error(&mut self, error: AgentError) {
        self.error = Some(Arc::new(error));
    }

    pub fn set_preparation_failures(
        &mut self,
        submission_id: SubmissionId,
        failures: Vec<PreparationFailure>,
    ) {
        self.preparation =
            (!failures.is_empty()).then(|| (submission_id, failures.into_iter().collect()));
    }
}

#[cfg(test)]
pub(crate) fn test_config_state() -> Arc<crate::config::ConfigState> {
    Arc::new(crate::config::ConfigState::for_test(
        Default::default(),
        std::path::Path::new("/unused/miso.toml"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Session;
    use crate::types::{apply_certain_decider, apply_decider};

    #[test]
    fn equal_runtime_capabilities_leave_the_session_and_feed_untouched() {
        let change = || {
            LiveChange::RuntimeCapabilities(Some(Arc::new(super::super::RuntimeCapabilities {
                models: vec!["agent/model".into()],
                ..Default::default()
            })))
        };
        let session = Session::default().apply_live(&change());
        let mut draft = crate::types::event::SessionDraft::new(session.clone());
        draft.emit(change());
        assert!(session.same(draft.session()));
        let (_, events, updates) = draft.into_parts();
        assert!(events.is_empty() && updates.is_empty());
    }

    #[test]
    fn setting_a_same_config_changes_nothing() {
        let mut live = LiveState::default();
        let state = test_config_state();
        live.set_config(state.clone());
        let before = live.clone();

        live.set_config(state);

        assert!(live.same(&before));
        let mut other = before.clone();
        other.set_config(test_config_state());
        assert!(!other.same(&before));
    }

    #[test]
    fn a_live_change_sets_the_mode_and_the_config() {
        let state = test_config_state();
        let session = Session::default()
            .apply_live(&LiveChange::Mode("plan".into()))
            .apply_live(&LiveChange::Config(state.clone()));

        assert_eq!(session.live().mode(), "plan");
        assert!(Arc::ptr_eq(session.live().config().unwrap(), &state));
    }

    #[test]
    fn a_live_change_the_session_already_holds_leaves_it_the_same() {
        let state = test_config_state();
        let session = Session::default()
            .apply_live(&LiveChange::Mode("plan".into()))
            .apply_live(&LiveChange::Config(state.clone()));

        assert!(
            session
                .apply_live(&LiveChange::Mode("plan".into()))
                .same(&session)
        );
        assert!(
            session
                .apply_live(&LiveChange::Config(state))
                .same(&session)
        );
        assert!(
            !session
                .apply_live(&LiveChange::Mode("build".into()))
                .same(&session)
        );
    }

    #[test]
    fn an_error_live_change_sets_and_clears_the_error_and_a_repeat_is_a_new_error() {
        let boom = || LiveChange::Error(Some(AgentError::Other("boom".into())));
        let session = Session::default().apply_live(&boom());

        assert_eq!(session.live().error().unwrap().to_string(), "boom");
        assert!(!session.apply_live(&boom()).same(&session));
        let other = LiveChange::Error(Some(AgentError::Other("other".into())));
        assert!(!session.apply_live(&other).same(&session));
        let cleared = session.apply_live(&LiveChange::Error(None));
        assert!(cleared.live().error().is_none());
        let empty = Session::default();
        assert!(empty.apply_live(&LiveChange::Error(None)).same(&empty));
    }

    #[test]
    fn a_preparation_failed_live_change_tags_the_batch_and_an_empty_batch_clears_it() {
        use crate::protocol::PreparationFailureReason;
        let id = SubmissionId::new_v4();
        let failed = |submission_id, failures| LiveChange::PreparationFailed {
            submission_id,
            failures,
        };
        let failure = || PreparationFailure {
            token: "@missing".into(),
            reason: PreparationFailureReason::UnknownSkill,
        };
        let session = Session::default().apply_live(&failed(id, vec![failure()]));

        assert_eq!(session.live().preparation_submission(), Some(id));
        assert_eq!(session.live().preparation_failures().len(), 1);
        let next = session.apply_live(&failed(SubmissionId::new_v4(), vec![failure()]));
        assert_ne!(next.live().preparation_submission(), Some(id));
        let cleared = session.apply_live(&failed(id, Vec::new()));
        assert_eq!(cleared.live().preparation_submission(), None);
        assert!(cleared.live().preparation_failures().is_empty());
    }

    #[test]
    fn a_child_start_and_end_change_nothing_in_the_live_state() {
        let parent = Session::default();
        let child = child_session(&parent);
        let started = LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        };
        let ended = LiveChange::ChildEnded {
            session_id: child.id(),
            context_breakdown: None,
            outcome: RunOutcome::Completed {
                response: "done".into(),
            },
        };

        assert!(parent.apply_live(&started).same(&parent));
        assert!(parent.apply_live(&ended).same(&parent));
    }

    #[test]
    fn an_emitted_live_change_reaches_the_draft_session_and_logs_nothing() {
        let mut draft = crate::types::event::SessionDraft::new(Session::default());

        draft.emit(LiveChange::Mode("plan".into()));

        assert_eq!(draft.session().live().mode(), "plan");
        assert!(draft.events().is_empty());
    }

    fn started(turn_id: Uuid) -> crate::types::event::LiveDelta {
        crate::types::event::LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: chrono::Utc::now(),
        }
    }

    fn text(text: &str) -> crate::types::event::LiveDelta {
        crate::types::event::LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: text.into(),
        }
    }

    fn reasoning(item_id: Uuid, text: &str) -> crate::types::event::LiveDelta {
        crate::types::event::LiveDelta::ReasoningChunk {
            item_id,
            provider_id: None,
            text: text.into(),
            started_at: std::time::SystemTime::now(),
        }
    }

    fn usage_of(output: u64) -> crate::types::event::SessionEvent {
        use crate::types::{CallCost, CallUsage, ContextFill};
        let tokens = crate::provider::types::TokenCounts {
            output,
            ..Default::default()
        };
        let context = ContextFill {
            used: 1,
            window: None,
        };
        crate::types::event::SessionEvent::UsageRecorded {
            model: None,
            usage: CallUsage {
                tokens,
                cost: CallCost::Unknown,
                context,
            },
        }
    }

    #[test]
    fn the_turn_output_tally_follows_streamed_text_usage_and_a_new_turn() {
        let (turn_id, next) = (Uuid::new_v4(), Uuid::new_v4());
        let tokens = |session: &Session, id| session.live().turn_output().tokens_for(id);
        let session = Session::default().stream(&started(turn_id)).unwrap();
        assert_eq!(tokens(&session, turn_id), Some(0));
        let session = session.stream(&text("12345")).unwrap();
        let session = session.stream(&reasoning(Uuid::new_v4(), "123")).unwrap();
        assert_eq!(tokens(&session, turn_id), Some(2));

        let session = session.update(&usage_of(10)).unwrap();
        assert_eq!(tokens(&session, turn_id), Some(10));
        let session = session.stream(&text("1234")).unwrap();
        assert_eq!(tokens(&session, turn_id), Some(11));

        let mut session = session;
        apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
        let session = session.stream(&started(next)).unwrap();
        assert_eq!(tokens(&session, next), Some(0));
        assert_eq!(tokens(&session, turn_id), None);
    }

    #[test]
    fn the_turn_output_tally_spans_the_calls_of_a_turn_that_ran_a_tool() {
        let turn_id = Uuid::new_v4();
        let mut session = Session::default().stream(&started(turn_id)).unwrap();
        session = session.stream(&text("12345")).unwrap();
        apply_decider(&mut session, |s| {
            s.append_provider_tool_call("fc_1", "call_1", "read", "{}")
        })
        .unwrap();
        assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
        session = session.update(&usage_of(10)).unwrap();
        assert!(apply_certain_decider(&mut session, |s| s.resume_assistant_continuation()));
        session = session.stream(&text("12345")).unwrap();

        assert_eq!(session.live().turn_output().tokens_for(turn_id), Some(12));
    }

    #[test]
    fn a_committed_reasoning_item_is_not_counted_and_the_tally_folds_deterministically() {
        use crate::types::event::SessionEvent;
        let turn_id = Uuid::new_v4();
        let session = Session::default().stream(&started(turn_id)).unwrap();
        let session = session
            .stream(&reasoning(Uuid::new_v4(), "12345678"))
            .unwrap();
        let item = (*session.streaming_assistant_turn().unwrap().items[0]).clone();
        let commit = SessionEvent::ItemUpserted {
            turn_id,
            after: None,
            item: Box::new(item),
        };

        let after = session.update(&commit).unwrap();

        assert_eq!(after.live().turn_output(), session.live().turn_output());
        let fold = |held: Session| {
            let held = held.stream(&started(turn_id)).unwrap();
            let held = held.stream(&text("abcd")).unwrap();
            held.update(&usage_of(3)).unwrap()
        };
        let (agent, replica) = (fold(Session::default()), fold(Session::default()));
        assert_eq!(agent.live().turn_output(), replica.live().turn_output());
        assert_eq!(agent.live().turn_output().tokens_for(turn_id), Some(3));
    }

    #[test]
    fn the_tally_is_dropped_when_the_turn_ends_and_a_replay_agrees() {
        use crate::types::event::SessionDraft;
        type End = fn(&mut SessionDraft);
        let finalize: End = |d| d.apply_decider(|s| s.finalize_assistant_turn()).unwrap();
        let interrupt: End = |d| {
            d.apply_decider(|s| Ok::<_, ()>(s.interrupt_assistant_turn(Default::default())))
                .unwrap()
        };

        for end in [finalize, interrupt] {
            let mut draft = SessionDraft::new(Session::default());
            draft.stream(&started(Uuid::new_v4())).unwrap();
            draft.stream(&text("12345678")).unwrap();
            draft.apply([usage_of(5)]).unwrap();
            end(&mut draft);
            let (session, events, _) = draft.into_parts();

            // A replay folds only the logged events, with no deltas.
            let replay = events
                .iter()
                .fold(Session::default(), |held, event| held.fold(event).unwrap());

            assert_eq!(*session.live().turn_output(), TurnOutput::default());
            assert_eq!(replay.live(), session.live());
        }
    }

    #[test]
    fn serializing_a_session_never_writes_live_state() {
        let mut session = Session::default();
        let live = session.live_mut();
        live.set_mode("plan-mode-marker");
        live.set_error(AgentError::Other("error-marker".into()));
        live.set_preparation_failures(
            Uuid::new_v4(),
            vec![PreparationFailure {
                token: "token-marker".into(),
                reason: crate::protocol::PreparationFailureReason::MissingFile,
            }],
        );

        let json = serde_json::to_string(&session).unwrap();

        for marker in ["live", "marker", "revision", "preparation"] {
            assert!(!json.contains(marker), "{marker} leaked into {json}");
        }
    }

    #[test]
    fn tool_progress_is_replaced_per_tool_and_pruned() {
        let mut live = LiveState::default();
        let (a, b) = (ItemId::new_v4(), ItemId::new_v4());
        let progress = |text: &str| ToolProgress {
            started_at: None,
            text: text.into(),
            data: None,
        };
        live.set_tool_progress(a, progress("one"));
        live.set_tool_progress(a, progress("two"));
        live.set_tool_progress(b, progress("other"));

        assert_eq!(live.tool_progress()[&a].text, "two");
        live.prune_tool_progress(a);
        assert!(!live.tool_progress().contains_key(&a));
        assert!(live.tool_progress().contains_key(&b));
    }

    fn mcp_state(status: McpStatus) -> Arc<McpState> {
        Arc::new(McpState {
            servers: vec![McpServerState::new("docs", status)],
            problems: vec![McpProblem {
                label: "problem-label".into(),
                reason: "needs `command` (stdio) or `url` (HTTP)".into(),
            }],
        })
    }

    #[test]
    fn a_live_change_sets_the_mcp_state_and_an_equal_one_keeps_the_pointer() {
        let session =
            Session::default().apply_live(&LiveChange::Mcp(mcp_state(McpStatus::Connecting)));

        let equal = session.apply_live(&LiveChange::Mcp(mcp_state(McpStatus::Connecting)));
        let moved = session.apply_live(&LiveChange::Mcp(mcp_state(McpStatus::Connected)));

        assert_eq!(
            session.live().mcp().unwrap().servers[0].status,
            McpStatus::Connecting
        );
        assert!(equal.same(&session));
        assert!(!moved.same(&session));
    }

    #[test]
    fn a_live_change_sets_or_clears_the_project_servers_and_an_equal_one_keeps_the_pointer() {
        let summary = || {
            Arc::new(ProjectServersSummary {
                hash: crate::config::FileHash::of(b"{}"),
                answer: None,
                servers: Vec::new(),
            })
        };
        let session = Session::default().apply_live(&LiveChange::ProjectServers(Some(summary())));
        let equal = session.apply_live(&LiveChange::ProjectServers(Some(summary())));
        let none = session.apply_live(&LiveChange::ProjectServers(None));

        assert!(session.live().project_servers().is_some());
        assert!(Arc::ptr_eq(
            session.live().project_servers().unwrap(),
            equal.live().project_servers().unwrap()
        ));
        assert!(none.live().project_servers().is_none());
    }

    #[test]
    fn serializing_a_session_never_writes_the_mcp_state() {
        let mut session = Session::default();
        session
            .live_mut()
            .set_mcp(mcp_state(McpStatus::Failed("reason-marker".into())));

        let json = serde_json::to_string(&session).unwrap();

        for marker in ["docs", "mcp", "reason-marker", "problem-label"] {
            assert!(!json.contains(marker), "{marker} leaked into {json}");
        }
    }

    #[test]
    fn a_child_session_has_no_config() {
        let mut parent = Session::default();
        parent.live_mut().set_config(test_config_state());
        assert!(parent.live().config().is_some());
        assert!(child_session(&parent).live().config().is_none());
    }

    fn child_session(parent: &Session) -> Session {
        use crate::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                parent.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                "label".into(),
            ),
        )
    }

    #[test]
    fn children_are_listed_in_launch_order_and_replaced_in_place() {
        let parent = Session::default();
        let mut live = LiveState::default();
        let [mut first, second, third] = std::array::from_fn(|_| child_session(&parent));
        live.put_child(first.clone());
        live.put_child(second.clone());
        live.put_child(third.clone());

        first.live_mut().set_error(AgentError::Other("boom".into()));
        live.put_child(first.clone());

        let order: Vec<Uuid> = live.children().iter().map(|(id, _)| *id).collect();
        assert_eq!(order, [first.id(), second.id(), third.id()]);
        assert!(live.children()[0].1.live().error().is_some());
    }

    #[test]
    fn a_settled_child_is_never_replaced_by_an_unsettled_version_of_itself() {
        use crate::types::RunOutcome;
        let parent = Session::default();
        let running = child_session(&parent);
        let mut settled = running.clone();
        apply_decider(&mut settled, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
        let mut live = LiveState::default();
        live.put_child(running.clone());
        live.put_child(settled.clone());

        live.put_child(running);

        assert_eq!(live.children()[0].1, settled);
    }

    #[test]
    fn a_settled_child_is_replaced_by_its_next_assignment_but_not_by_a_late_copy_of_its_last() {
        use crate::types::RunOutcome;
        let parent = Session::default();
        let running_first = child_session(&parent);
        let mut first = running_first.clone();
        apply_decider(&mut first, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
        let mut second = first.clone();
        apply_decider(&mut second, |s| s.open_assignment()).unwrap();
        let mut live = LiveState::default();
        live.put_child(first.clone());

        live.put_child(running_first);
        assert_eq!(
            live.children()[0].1,
            first,
            "a late Assignment 0 is dropped"
        );

        live.put_child(second.clone());
        assert_eq!(
            live.children()[0].1,
            second,
            "Assignment 1 is listed running"
        );
    }

    #[test]
    fn an_error_for_an_unknown_child_is_dropped_and_for_a_known_one_is_recorded() {
        let parent = Session::default();
        let child = child_session(&parent);
        let mut live = LiveState::default();

        live.fail_child(child.id(), AgentError::Other("early".into()));
        assert!(live.children().is_empty());

        let mut waiting = child.clone();
        waiting.live_mut().provider_pause = Some(ProviderPause {
            reason: crate::provider::types::PauseReason::RateLimited,
            retry_at: chrono::Utc::now(),
        });
        live.put_child(waiting);
        live.fail_child(child.id(), AgentError::Other("boom".into()));
        let (_, listed) = &live.children()[0];
        assert_eq!(listed.live().provider_pause(), None);
        assert_eq!(listed.live().error().unwrap().to_string(), "boom");
        assert!(!listed.same(&child));
    }
}

#[cfg(test)]
mod wire_tests;
