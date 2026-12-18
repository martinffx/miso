//! State that exists only while a Session is live. Never written to a Session Log.

use crate::agent::mcp_permissions::ServerName;
use crate::agent::protocol::{AgentError, PreparationFailure, SubmissionId};
use crate::agent::types::{DelegationMetadata, ItemId, RunOutcome, Session, TurnId, TurnOutput};
use crate::config::{ConfigState, McpProblem, ProjectServersSummary};
use crate::identity::{Same, same_map, same_vec, same_vec_by};
use crate::tool::context::ToolProgress;
use std::sync::Arc;
use uuid::Uuid;

/// A change to a Session's live state: emitted on a draft, applied by `Session::apply_live`,
/// never logged. Children join as their writer converts.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum LiveChange {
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
    /// What the root's MCP servers are doing, set whole. Root only; a new Session keeps it.
    Mcp(Arc<McpState>),
    /// What the user is to be asked about the root's `.mcp.json`. Root only. The Daemon sends it
    /// in the Snapshot's own field and never as an update, so an older Client reads both.
    ProjectServers(Arc<ProjectServersSummary>),
    /// A child started: its own feed follows. Sent again for each later Assignment of a Subagent.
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
    },
}

/// What a root's MCP servers are doing: a status per server, in the order their tools register,
/// and the faults that belong to no server. Live only. A text may name a server, a setting, or a
/// tool the server lists (cleaned and bounded), and none quotes a configured value.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpState {
    pub servers: Vec<McpServerState>,
    pub problems: Vec<McpProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpServerState {
    pub name: ServerName,
    pub status: McpStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpStatus {
    Connecting,
    Connected,
    /// Why the server is not used, in fixed words.
    Failed(String),
}

impl LiveState {
    pub(crate) fn apply(&mut self, change: &LiveChange) {
        match change {
            LiveChange::Mode(mode) => self.set_mode(mode),
            LiveChange::Config(config) => self.set_config(config.clone()),
            LiveChange::Error(error) => self.apply_error(error.as_ref()),
            LiveChange::PreparationFailed {
                submission_id,
                failures,
            } => self.set_preparation_failures(*submission_id, failures.clone()),
            LiveChange::TurnOutput(tally) => self.turn_output = *tally,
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
    /// The root's MCP servers; none until a root with servers or configuration problems publishes
    /// them, and a new Session keeps it.
    mcp: Option<Arc<McpState>>,
    /// What the user is to be asked about the root's `.mcp.json`; none when the question does not
    /// apply to the root.
    project_servers: Option<Arc<ProjectServersSummary>>,
}

/// Live state is the same when every field is. The destructuring is exhaustive, so a new field
/// must be handled.
impl Same for LiveState {
    fn same(&self, other: &Self) -> bool {
        let LiveState {
            mode,
            error,
            preparation,
            tool_progress,
            config,
            children,
            turn_output,
            mcp,
            project_servers,
        } = self;
        let LiveState {
            mode: other_mode,
            error: other_error,
            preparation: other_preparation,
            tool_progress: other_tool_progress,
            config: other_config,
            children: other_children,
            turn_output: other_turn_output,
            mcp: other_mcp,
            project_servers: other_project_servers,
        } = other;
        mode.same(other_mode)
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
            && same_vec_by(children, other_children, |(id, a), (other_id, b)| {
                id == other_id && a.same(b)
            })
    }
}

impl LiveState {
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

    pub fn turn_output(&self) -> &TurnOutput {
        &self.turn_output
    }

    pub(crate) fn start_turn_output(&mut self, turn_id: TurnId) {
        self.turn_output = TurnOutput::start(turn_id);
    }

    pub(crate) fn stream_output(&mut self, bytes: usize) {
        self.turn_output.stream(bytes);
    }

    pub(crate) fn record_output(&mut self, output: u64) {
        self.turn_output.record(output);
    }

    pub(crate) fn clear_turn_output(&mut self) {
        self.turn_output = TurnOutput::default();
    }

    pub(crate) fn set_mode(&mut self, mode: &str) {
        if *self.mode != *mode {
            self.mode = Arc::from(mode);
        }
    }

    pub(crate) fn set_config(&mut self, config: Arc<ConfigState>) {
        if !self
            .config
            .as_ref()
            .is_some_and(|known| known.same(&config))
        {
            self.config = Some(config);
        }
    }

    /// A state equal to the held one keeps the held pointer.
    pub(crate) fn set_mcp(&mut self, state: Arc<McpState>) {
        if self.mcp.as_deref() != Some(&*state) {
            self.mcp = Some(state);
        }
    }

    /// A summary equal to the held one keeps the held pointer.
    pub(crate) fn set_project_servers(&mut self, summary: Arc<ProjectServersSummary>) {
        if self.project_servers.as_deref() != Some(&*summary) {
            self.project_servers = Some(summary);
        }
    }

    pub(crate) fn set_tool_progress(&mut self, tool_item_id: ItemId, progress: ToolProgress) {
        self.tool_progress.insert(tool_item_id, Arc::new(progress));
    }

    pub(crate) fn prune_tool_progress(&mut self, tool_item_id: ItemId) {
        if self.tool_progress.contains_key(&tool_item_id) {
            self.tool_progress.remove(&tool_item_id);
        }
    }

    /// Drops the progress of every tool `keep` does not name.
    pub(crate) fn retain_tool_progress(&mut self, keep: impl Fn(ItemId) -> bool) {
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

    pub(crate) fn clear_tool_progress(&mut self) {
        if !self.tool_progress.is_empty() {
            self.tool_progress.clear();
        }
    }

    /// Records the latest Session of a child: appended on first sight, so the order is the launch
    /// order, and replaced after that. An Assignment never goes back to running once settled, so a
    /// late running version of that Assignment, or of an earlier one, is dropped. The Subagent's
    /// next Assignment is not: it replaces the settled copy.
    pub(crate) fn put_child(&mut self, child: Session) {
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

    /// Records an error against a child the root knows and settles the listed copy's delegation
    /// as Failed with it, so an unsettled child no longer holds the root live; an unknown child
    /// has nowhere to show it. A copy that already settled keeps its outcome.
    pub(crate) fn fail_child(&mut self, id: Uuid, error: AgentError) {
        let Some(index) = self.children.iter().position(|(known, _)| *known == id) else {
            return;
        };
        let child = &mut self.children[index].1;
        let outcome = RunOutcome::Failed {
            error: error.to_string(),
            incomplete_response: String::new(),
        };
        // A refusal means the copy is already settled, which is the state wanted.
        let _ = crate::agent::types::apply_decider(child, |s| s.settle_delegation(outcome));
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

    pub(crate) fn set_error(&mut self, error: AgentError) {
        self.error = Some(Arc::new(error));
    }

    pub(crate) fn set_preparation_failures(
        &mut self,
        submission_id: SubmissionId,
        failures: Vec<PreparationFailure>,
    ) {
        self.preparation =
            (!failures.is_empty()).then(|| (submission_id, failures.into_iter().collect()));
    }

    /// A fresh Session keeps the mode, the config and the MCP servers, which belong to the loop;
    /// everything else starts empty.
    pub(crate) fn reset_for_new_session(&mut self) {
        let mode = self.mode.clone();
        let config = self.config.take();
        let mcp = self.mcp.take();
        *self = Self {
            mode,
            config,
            mcp,
            ..Self::default()
        };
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
    use crate::agent::types::Session;
    use crate::agent::types::apply_decider;

    #[test]
    fn a_new_session_keeps_the_config() {
        let mut live = LiveState::default();
        let state = test_config_state();
        live.set_config(state.clone());

        live.reset_for_new_session();

        assert!(Arc::ptr_eq(live.config().unwrap(), &state));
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
        use crate::agent::protocol::PreparationFailureReason;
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
            outcome: RunOutcome::Completed {
                response: "done".into(),
            },
        };

        assert!(parent.apply_live(&started).same(&parent));
        assert!(parent.apply_live(&ended).same(&parent));
    }

    #[test]
    fn an_emitted_live_change_reaches_the_draft_session_and_logs_nothing() {
        let mut draft = crate::agent::types::event::SessionDraft::new(Session::default());

        draft.emit(LiveChange::Mode("plan".into()));

        assert_eq!(draft.session().live().mode(), "plan");
        assert!(draft.events().is_empty());
    }

    fn started(turn_id: Uuid) -> crate::agent::types::event::LiveDelta {
        crate::agent::types::event::LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: chrono::Utc::now(),
        }
    }

    fn text(text: &str) -> crate::agent::types::event::LiveDelta {
        crate::agent::types::event::LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: text.into(),
        }
    }

    fn reasoning(item_id: Uuid, text: &str) -> crate::agent::types::event::LiveDelta {
        crate::agent::types::event::LiveDelta::ReasoningChunk {
            item_id,
            provider_id: None,
            text: text.into(),
            started_at: std::time::SystemTime::now(),
        }
    }

    fn usage_of(output: u64) -> crate::agent::types::event::SessionEvent {
        use crate::agent::types::{CallCost, CallUsage, ContextFill};
        let tokens = crate::provider::types::TokenCounts {
            output,
            ..Default::default()
        };
        let context = ContextFill {
            used: 1,
            window: None,
        };
        crate::agent::types::event::SessionEvent::UsageRecorded {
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
    fn a_committed_reasoning_item_is_not_counted_and_the_tally_folds_deterministically() {
        use crate::agent::types::event::SessionEvent;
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
        use crate::agent::types::event::SessionDraft;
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
                reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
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

    #[test]
    fn a_new_session_keeps_the_mode_and_drops_the_rest() {
        let mut live = LiveState::default();
        live.set_mode("plan");
        live.set_error(AgentError::Other("boom".into()));

        live.reset_for_new_session();

        assert_eq!(live.mode(), "plan");
        assert!(live.error().is_none());
    }

    fn mcp_state(status: McpStatus) -> Arc<McpState> {
        Arc::new(McpState {
            servers: vec![McpServerState {
                name: ServerName::try_from("docs".to_owned()).unwrap(),
                status,
            }],
            problems: vec![McpProblem {
                label: "problem-label".into(),
                reason: "needs `command` (stdio) or `url` (HTTP)".into(),
            }],
        })
    }

    #[test]
    fn a_new_session_keeps_the_mcp_state() {
        let mut live = LiveState::default();
        let state = mcp_state(McpStatus::Connected);
        live.set_mcp(state.clone());

        live.reset_for_new_session();

        assert!(Arc::ptr_eq(live.mcp().unwrap(), &state));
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
    fn a_live_change_sets_the_project_servers_and_an_equal_one_keeps_the_pointer() {
        let summary = || {
            Arc::new(ProjectServersSummary {
                hash: crate::config::FileHash::of(b"{}"),
                servers: Vec::new(),
            })
        };
        let session = Session::default().apply_live(&LiveChange::ProjectServers(summary()));
        let equal = session.apply_live(&LiveChange::ProjectServers(summary()));

        assert!(session.live().project_servers().is_some());
        assert!(session.same(&equal));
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
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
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
        use crate::agent::types::RunOutcome;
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
        use crate::agent::types::RunOutcome;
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

        live.put_child(child.clone());
        live.fail_child(child.id(), AgentError::Other("boom".into()));
        let (_, listed) = &live.children()[0];
        assert_eq!(listed.live().error().unwrap().to_string(), "boom");
        assert!(!listed.same(&child));
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::agent::protocol::PreparationFailureReason;

    /// `LiveChange` is not comparable, so compare what it writes.
    fn assert_round_trips(change: LiveChange) {
        let wire = serde_json::to_value(&change).unwrap();
        let back: LiveChange = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), wire);
    }

    #[test]
    fn live_changes_round_trip() {
        assert_round_trips(LiveChange::Mode("plan".into()));
        assert_round_trips(LiveChange::Config(test_config_state()));
        assert_round_trips(LiveChange::Error(None));
        assert_round_trips(LiveChange::Error(Some(AgentError::Other("oops".into()))));
        for status in [
            McpStatus::Connecting,
            McpStatus::Connected,
            McpStatus::Failed("could not be started".into()),
        ] {
            assert_round_trips(LiveChange::Mcp(Arc::new(McpState {
                servers: vec![McpServerState {
                    name: ServerName::try_from("docs".to_owned()).unwrap(),
                    status,
                }],
                problems: vec![McpProblem {
                    label: "bad".into(),
                    reason: "why".into(),
                }],
            })));
        }
        assert_round_trips(LiveChange::PreparationFailed {
            submission_id: Uuid::new_v4(),
            failures: vec![PreparationFailure {
                token: "@gone.md".into(),
                reason: PreparationFailureReason::MissingFile,
            }],
        });
        let child = Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn".into(),
                "general".into(),
                None,
                crate::agent::types::DelegatedAssignment {
                    provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                "label".into(),
            ),
        );
        assert_round_trips(LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: child.delegation().unwrap().clone(),
        });
        for outcome in [
            RunOutcome::Completed {
                response: "ok".into(),
            },
            RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: "half".into(),
            },
            RunOutcome::Cancelled {
                incomplete_response: String::new(),
            },
        ] {
            assert_round_trips(LiveChange::ChildEnded {
                session_id: child.id(),
                outcome,
            });
        }
    }

    #[test]
    fn a_turn_output_live_change_round_trips_and_sets_the_tally() {
        let tally = TurnOutput::start(Uuid::new_v4());
        assert_round_trips(LiveChange::TurnOutput(tally));

        let session = Session::default().apply_live(&LiveChange::TurnOutput(tally));

        assert_eq!(*session.live().turn_output(), tally);
        assert!(!session.same(&Session::default()));
    }

    #[test]
    fn an_unknown_live_change_is_rejected() {
        assert!(serde_json::from_str::<LiveChange>(r#"{"Teleport":"x"}"#).is_err());
    }

    #[test]
    fn a_config_change_keeps_its_value() {
        let state = test_config_state();
        let wire = serde_json::to_string(&LiveChange::Config(state.clone())).unwrap();
        let LiveChange::Config(back) = serde_json::from_str(&wire).unwrap() else {
            panic!("expected a config change");
        };
        assert_eq!(*back, *state);
    }
}
