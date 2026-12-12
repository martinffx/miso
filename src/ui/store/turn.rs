//! The turn summary, derived. What the Activity Row and the git probe call "the turn" is read
//! from the Session and the UI's own history, never stored: [`shown_turn`] derives it from the
//! Agent Store's root, the failure on show, the Interrupted hold and the override the UI wrote.
//!
//! History-dependent state lives in [`TurnState`], a reducer slice of the UI Store: the override,
//! the failure notice, the hold ordinal and the cursors the steps keep (`handled_error`,
//! `last_shown`, `shown_prompt` and the reported `preparation` submissions).

use crate::agent::protocol::{AgentError, SubmissionId};
use crate::agent::types::{Session, Turn, TurnId, TurnStatus, UserTurnStatus};
use crate::identity::{Same, same_vec_by};
use crate::ui::store::agent::{WaitingKind, replies_settled};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{AgentStore, Shared, UiStore};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The turns of a Session as a [`Memo`] key. Turns change only by copy-on-write, so the same
/// vector with the same turn pointers holds the same turns; anything else counts as changed.
pub(crate) struct SessionTurns(imbl::Vector<Arc<Turn>>);

impl SessionTurns {
    pub(crate) fn of(session: &Session) -> Self {
        Self(session.turns().clone())
    }

    pub(crate) fn turns(&self) -> &imbl::Vector<Arc<Turn>> {
        &self.0
    }

    /// `session_needs_tick_reprojection` for these turns, which are all it reads.
    pub(crate) fn need_tick_reprojection(&self) -> bool {
        crate::ui::views::agent_header::turns_need_tick_reprojection(&self.0)
    }
}

impl Same for SessionTurns {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.0, &other.0, Arc::ptr_eq)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TurnSummary {
    #[default]
    Idle,
    Streaming,
    AwaitingToolResponse,
    Interrupted,
    Error(String),
}

impl TurnSummary {
    /// The agent is working: a user turn is in flight or a tool response is awaited.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Streaming | Self::AwaitingToolResponse)
    }

    /// Replacing `self` with `next` ends active work, which is when files may have changed.
    /// A local error on an idle turn, or an error replacing an error, never started any work.
    pub fn ends_work_when_replaced_by(&self, next: &TurnSummary) -> bool {
        self.is_active() && !next.is_active()
    }
}

/// The slices of a Session the turn summary is derived from. A child's progress is none of them,
/// so it does not lapse an override. The Interrupted hold's release reads the same slices through
/// the error and hold-release steps' predicate (`steps::turn_inputs`).
#[derive(Debug, Clone)]
pub(crate) struct TurnInputs {
    id: uuid::Uuid,
    turns: imbl::Vector<Arc<Turn>>,
    error: Option<Arc<AgentError>>,
    preparation: Option<SubmissionId>,
}

impl TurnInputs {
    pub(crate) fn of(session: &Session) -> Self {
        let live = session.live();
        Self {
            id: session.id(),
            turns: session.turns().clone(),
            error: live.error().cloned(),
            preparation: live.preparation_submission(),
        }
    }

    /// Whether `session` is the inputs captured.
    pub(crate) fn holds_for(&self, session: &Session) -> bool {
        let live = session.live();
        self.id == session.id()
            && same_vec_by(&self.turns, session.turns(), Arc::ptr_eq)
            && self.error.same(&live.error().cloned())
            && self.preparation == live.preparation_submission()
    }
}

/// A summary the UI wrote (Interrupted on Ctrl-C, Idle on a submit, a failure notice, a closed
/// channel), the turn inputs it was written over and how many outcome-bearing replies had settled
/// in the Agent Store. It applies while those are unchanged, so the last writer wins until they
/// change. No Session yet is `None`.
#[derive(Debug, Clone)]
pub(crate) struct TurnOverride {
    pub summary: TurnSummary,
    pub inputs: Option<TurnInputs>,
    pub replies_settled: u64,
}

impl TurnOverride {
    fn applies_to(&self, session: Option<&Session>, replies_settled: u64) -> bool {
        match (&self.inputs, session) {
            (Some(inputs), Some(session)) => {
                inputs.holds_for(session) && self.replies_settled == replies_settled
            }
            (None, None) => true,
            _ => false,
        }
    }
}

/// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
/// until the Session moves on. A free function over the two handles, so no store calls another.
pub(crate) fn write_turn(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, summary: TurnSummary) {
    let replies_settled = replies_settled(agent.borrow().state());
    let inputs = agent.borrow().select(TurnInputs::of);
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Override(TurnOverride {
            summary,
            inputs,
            replies_settled,
        })));
}

/// The History-dependent state of the turn summary.
#[derive(Debug, Clone, Default)]
pub(crate) struct TurnState {
    pub turn_override: Option<TurnOverride>,
    /// The failure message on show, kept across Session versions until the next submit.
    pub notice: Option<String>,
    /// The Interrupted hold: the ordinal, among assistant turns, of the cancelled turn. Held
    /// until that turn settles; `None` when no interruption is being held, and for good once
    /// released.
    pub hold: Option<usize>,
    /// The Agent error already acted on, so a later frame that still carries it does not clear a
    /// newer `pending_model` again.
    pub handled_error: Option<Arc<AgentError>>,
    /// The Agent error the user dismissed by running a built-in that opens UI: not shown again
    /// while the Session still carries it, though a new error is.
    pub dismissed_error: Option<Arc<AgentError>>,
    /// The summary shown when the git probe last looked.
    pub last_shown: TurnSummary,
    /// What the Session said on its own when the git probe last looked, so work that ends under
    /// an error shown over it still probes.
    pub last_own: TurnSummary,
    /// The approval or question the shown-prompt step last acted on.
    pub shown_prompt: Option<WaitingKind>,
    /// The submission whose preparation failures were last reported, by owning Session. A batch
    /// is tagged by its submission, so an identical batch for a new submission is reported again
    /// and a skipped version loses nothing.
    pub preparation: HashMap<Uuid, SubmissionId>,
}

#[derive(Debug, Clone)]
pub(crate) enum TurnAction {
    /// The UI wrote a summary over the current turn inputs.
    Override(TurnOverride),
    /// A failure to keep on show until the next submit, or none.
    Notice(Option<String>),
    /// An interruption to hold, or none.
    Hold(Option<usize>),
    /// This Agent error was acted on.
    ErrorHandled(Arc<AgentError>),
    /// The user dismissed this Agent error.
    ErrorDismissed(Arc<AgentError>),
    /// The git probe saw this shown summary and this Session summary.
    Seen {
        shown: TurnSummary,
        own: TurnSummary,
    },
    /// The shown-prompt step acted on this approval or question, or on none.
    PromptShown(Option<WaitingKind>),
    /// The preparation failures of `owner` were reported for this submission.
    PreparationReported {
        owner: Uuid,
        submission_id: SubmissionId,
    },
}

impl TurnState {
    /// Whether the cancelled turn at `ordinal` is still unsettled: absent from the Session or still open.
    pub(crate) fn holds_interrupted(session: &Session, ordinal: usize) -> bool {
        session
            .turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
            .nth(ordinal)
            .is_none_or(|turn| Self::is_open(turn.status()))
    }

    fn is_open(status: TurnStatus) -> bool {
        matches!(
            status,
            TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
        )
    }

    /// The hold ordinal for a Ctrl-C: the open assistant turn, else the next one to start.
    pub(crate) fn hold_ordinal(session: Option<&Session>) -> usize {
        let Some(session) = session else {
            return 0;
        };
        let (mut count, mut open) = (0, None);
        for turn in session
            .turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
        {
            if Self::is_open(turn.status()) {
                open = Some(count);
            }
            count += 1;
        }
        open.unwrap_or(count)
    }

    pub(crate) fn reduce(mut self, action: TurnAction) -> Self {
        match action {
            TurnAction::Override(turn_override) => self.turn_override = Some(turn_override),
            TurnAction::Notice(notice) => self.notice = notice,
            TurnAction::Hold(hold) => self.hold = hold,
            TurnAction::ErrorHandled(error) => self.handled_error = Some(error),
            TurnAction::ErrorDismissed(error) => self.dismissed_error = Some(error),
            TurnAction::Seen { shown, own } => {
                self.last_shown = shown;
                self.last_own = own;
            }
            TurnAction::PromptShown(kind) => self.shown_prompt = kind,
            TurnAction::PreparationReported {
                owner,
                submission_id,
            } => {
                self.preparation.insert(owner, submission_id);
            }
        }
        self
    }
}

/// What a Session says about the turn on its own.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SessionTurn {
    pub summary: TurnSummary,
    /// A user turn is still reading its referenced files.
    pub materializing: bool,
    /// The Current Run, if there is one.
    pub current: Option<CurrentRun>,
}

/// The turns after the last Finalized or Interrupted Assistant Turn. `first` and `started_at` are
/// the run's first User or Assistant Turn (an Assistant Turn when subagent results woke an idle
/// Session), so steering, which appends to the run, moves neither. A Delegated Result or Summary
/// Turn neither starts, ends nor joins a run. `assistant` is the run's open Assistant Turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CurrentRun {
    pub first: TurnId,
    pub started_at: DateTime<Utc>,
    pub assistant: Option<TurnId>,
}

impl CurrentRun {
    fn of(turns: &imbl::Vector<Arc<Turn>>) -> Option<Self> {
        let mut run: Option<Self> = None;
        for turn in turns {
            let (started_at, open) = match &**turn {
                Turn::Assistant(assistant) => match assistant.status() {
                    TurnStatus::Finalized | TurnStatus::Interrupted => {
                        run = None;
                        continue;
                    }
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => {
                        (assistant.started_at(), true)
                    }
                },
                Turn::User(user) => (user.started_at(), false),
                Turn::DelegatedResult(_) | Turn::Summary(_) => continue,
            };
            let run = run.get_or_insert(Self {
                first: turn.id(),
                started_at,
                assistant: None,
            });
            if open {
                run.assistant = Some(turn.id());
            }
        }
        run
    }
}

impl SessionTurn {
    pub(crate) fn of(session: &Session) -> Self {
        let materializing = session.turns().iter().any(|turn| {
            matches!(&**turn, Turn::User(user) if user.status() == UserTurnStatus::Materializing)
        });
        let summary = if session.is_in_flight()
            || session.has_pending_user_turn()
            || session.has_submitting_user_turn()
            || materializing
        {
            TurnSummary::Streaming
        } else if session.has_active_assistant_turn() {
            TurnSummary::AwaitingToolResponse
        } else if session.last_turn_interrupted() {
            TurnSummary::Interrupted
        } else {
            TurnSummary::Idle
        };
        Self {
            summary,
            materializing,
            current: CurrentRun::of(session.turns()),
        }
    }
}

/// What the Session says about the turn, scanned once per version of its turns and shared by the
/// selectors, so a frame neither repeats the scan nor clones the Session.
#[derive(Debug, Default)]
pub(crate) struct SessionTurnMemo {
    cached: Option<(imbl::Vector<Arc<Turn>>, SessionTurn)>,
}

impl SessionTurnMemo {
    fn of(&mut self, session: &Session) -> SessionTurn {
        let fresh = matches!(&self.cached,
            Some((turns, _)) if same_vec_by(turns, session.turns(), Arc::ptr_eq));
        if !fresh {
            self.cached = Some((session.turns().clone(), SessionTurn::of(session)));
        }
        match &self.cached {
            Some((_, from_session)) => from_session.clone(),
            None => unreachable!("cached was just filled"),
        }
    }
}

/// The summary and whether a user turn is materializing, as shown, and what the Session says on
/// its own.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShownTurn {
    pub summary: TurnSummary,
    pub materializing: bool,
    /// The Session's own summary, before the UI's override, the error and the hold.
    pub own: TurnSummary,
    /// The Current Run, if there is one.
    pub current: Option<CurrentRun>,
}

/// Selector: the turn summary, from the Agent Store's root, the failure on show, the hold and
/// the UI's override. A summary the UI wrote wins while the turn inputs are unchanged. Otherwise
/// the Agent's live error wins over the failure on show, which wins over an interruption that is
/// held while the Session still says work is active, which wins over the Session.
pub(crate) fn shown_turn(
    agent: &AgentStore,
    state: &TurnState,
    memo: &mut SessionTurnMemo,
) -> ShownTurn {
    let settled = replies_settled(agent.state());
    let shown = |session: Option<&Session>, from_session: SessionTurn| ShownTurn {
        summary: shown_summary(state, session, settled, from_session.summary.clone()),
        materializing: from_session.materializing,
        current: from_session.current,
        own: from_session.summary,
    };
    agent
        .select(|session| shown(Some(session), memo.of(session)))
        .unwrap_or_else(|| shown(None, SessionTurn::default()))
}

/// [`shown_turn`] over the store handles, for a component or step that holds them.
pub(crate) fn selected_turn(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    memo: &Shared<SessionTurnMemo>,
) -> ShownTurn {
    ui.borrow()
        .select(|state| shown_turn(&agent.borrow(), &state.turn, &mut memo.borrow_mut()))
}

fn shown_summary(
    state: &TurnState,
    session: Option<&Session>,
    replies_settled: u64,
    from_session: TurnSummary,
) -> TurnSummary {
    if let Some(turn_override) = &state.turn_override
        && turn_override.applies_to(session, replies_settled)
    {
        return turn_override.summary.clone();
    }
    if let Some(error) = session
        .and_then(|session| session.live().error())
        .filter(|error| {
            !state
                .dismissed_error
                .as_ref()
                .is_some_and(|d| Arc::ptr_eq(d, error))
        })
    {
        return TurnSummary::Error(error.to_string());
    }
    if let Some(notice) = &state.notice {
        return TurnSummary::Error(notice.clone());
    }
    if state.hold.is_some() && from_session.is_active() {
        return TurnSummary::Interrupted;
    }
    from_session
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::apply_decider;
    use crate::agent::types::apply_model;
    use crate::agent::types::apply_start_assistant_turn;

    #[test]
    fn only_streaming_and_awaiting_are_active() {
        assert!(TurnSummary::Streaming.is_active());
        assert!(TurnSummary::AwaitingToolResponse.is_active());
        assert!(!TurnSummary::Idle.is_active());
        assert!(!TurnSummary::Interrupted.is_active());
        assert!(!TurnSummary::Error("boom".into()).is_active());
    }

    #[test]
    fn replacing_active_work_with_anything_else_ends_it() {
        for active in [TurnSummary::Streaming, TurnSummary::AwaitingToolResponse] {
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Idle));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Interrupted));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Error("boom".into())));
        }
    }

    #[test]
    fn nothing_ends_unless_work_was_active_and_stops() {
        let streaming = TurnSummary::Streaming;
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::AwaitingToolResponse));
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::Streaming));
        // A local validation error on an idle turn never started any work.
        let idle = TurnSummary::Idle;
        assert!(!idle.ends_work_when_replaced_by(&TurnSummary::Error("too long".into())));
        let error = TurnSummary::Error("a".into());
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Error("b".into())));
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Idle));
        assert!(!TurnSummary::Interrupted.ends_work_when_replaced_by(&TurnSummary::Idle));
    }
    use crate::agent::protocol::AgentError;

    fn written(summary: TurnSummary, over: &Session) -> TurnState {
        TurnState::default().reduce(TurnAction::Override(TurnOverride {
            summary,
            inputs: Some(TurnInputs::of(over)),
            replies_settled: 0,
        }))
    }

    /// An Agent Store over a live root Session, read through the `shown_turn` selector.
    struct Rooted {
        fixture: crate::ui::store::test_support::LiveFixture,
        store: AgentStore,
        memo: SessionTurnMemo,
        _rx: crate::ui::store::test_support::ActionReceiver,
    }

    impl Rooted {
        fn new() -> Self {
            let fixture = crate::ui::store::test_support::LiveFixture::new();
            let rx = fixture.receiver();
            let mut store = fixture.store();
            store.pin_root();
            Self {
                fixture,
                store,
                memo: SessionTurnMemo::default(),
                _rx: rx,
            }
        }

        /// The Agent publishes the root after `change`.
        fn publish(&mut self, change: impl FnOnce(&mut Session)) -> Session {
            self.fixture.edit(change);
            self.store.drain_inbound();
            self.store.pin_root();
            self.store.root().unwrap().clone()
        }

        fn shown(&mut self, state: &TurnState) -> TurnSummary {
            shown_turn(&self.store, state, &mut self.memo).summary
        }
    }

    #[test]
    fn an_override_wins_over_a_live_error_while_the_inputs_are_unchanged() {
        let mut agent = Rooted::new();
        let session = agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        let state = written(TurnSummary::Interrupted, &session);

        assert_eq!(agent.shown(&state), TurnSummary::Interrupted);
    }

    #[test]
    fn an_override_lapses_when_a_turn_input_changes() {
        let mut agent = Rooted::new();
        let session = agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        let state = written(TurnSummary::Interrupted, &session);

        agent.publish(|s| s.live_mut().set_error(AgentError::Other("again".into())));

        assert_eq!(agent.shown(&state), TurnSummary::Error("again".into()));
    }

    #[test]
    fn an_override_over_no_session_lapses_when_one_arrives() {
        let state = TurnState::default().reduce(TurnAction::Override(TurnOverride {
            summary: TurnSummary::Interrupted,
            inputs: None,
            replies_settled: 0,
        }));
        let mut memo = SessionTurnMemo::default();

        // A Client always attaches to a Session, so an override over none lapses at once.
        let wire = crate::ui::store::agent::remote::fake::FakeConnection::default();
        assert_eq!(
            shown_turn(
                &crate::ui::store::test_support::detached_over(&wire),
                &state,
                &mut memo
            )
            .summary,
            TurnSummary::Idle
        );
        assert_eq!(Rooted::new().shown(&state), TurnSummary::Idle);
    }

    #[test]
    fn a_live_error_stops_showing_once_the_agent_clears_it() {
        let state = TurnState::default();
        let mut agent = Rooted::new();
        agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        assert_eq!(agent.shown(&state), TurnSummary::Error("boom".into()));

        agent.publish(|s| *s = s.apply_live(&crate::agent::types::LiveChange::Error(None)));

        assert_eq!(agent.shown(&state), TurnSummary::Idle);
    }

    #[test]
    fn an_error_beats_the_notice_which_beats_the_hold_which_beats_the_session() {
        let mut agent = Rooted::new();
        agent.publish(|s| apply_start_assistant_turn(s).unwrap());
        let state = TurnState::default()
            .reduce(TurnAction::Hold(Some(0)))
            .reduce(TurnAction::Notice(Some("notice".into())));

        assert_eq!(agent.shown(&state), TurnSummary::Error("notice".into()));
        agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        assert_eq!(agent.shown(&state), TurnSummary::Error("boom".into()));

        let held = TurnState::default().reduce(TurnAction::Hold(Some(0)));
        let mut streaming = Rooted::new();
        streaming.publish(|s| apply_start_assistant_turn(s).unwrap());
        assert_eq!(streaming.shown(&held), TurnSummary::Interrupted);
        assert_eq!(Rooted::new().shown(&held), TurnSummary::Idle);
    }

    #[test]
    fn a_turn_override_lapses_when_a_request_reply_settles() {
        use crate::agent::protocol::Reply;
        use crate::ui::store::test_support::LiveFixture;
        let fixture = LiveFixture::new();
        let mut rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        let replies_settled = replies_settled(store.state());
        let inputs = store.select(TurnInputs::of);
        let state = TurnState::default().reduce(TurnAction::Override(TurnOverride {
            summary: TurnSummary::Interrupted,
            inputs,
            replies_settled,
        }));
        let mut memo = SessionTurnMemo::default();
        assert!(store.cancel(None));
        rx.try_recv().unwrap();
        let id = rx.last_request_id().unwrap();

        assert_eq!(
            shown_turn(&store, &state, &mut memo).summary,
            TurnSummary::Interrupted
        );
        rx.reply_to(
            id,
            Reply::Failed {
                message: "no".into(),
            },
        );
        store.drain_inbound();
        assert!(store.drain_replies().moved);

        assert_eq!(
            shown_turn(&store, &state, &mut memo).summary,
            TurnSummary::Idle
        );
    }

    fn moved(session: &Session, change: impl FnOnce(&mut Session)) -> Session {
        let mut next = session.clone();
        change(&mut next);
        next
    }

    #[test]
    fn each_turn_input_slice_lapses_an_override_and_nothing_else_does() {
        use crate::agent::protocol::PreparationFailure;
        use crate::agent::types::UserMessage;
        let base = Session::default();
        let inputs = TurnInputs::of(&base);
        assert!(inputs.holds_for(&base.clone()));

        let changes: Vec<(&str, Session)> = vec![
            ("id", Session::default()),
            (
                "turns",
                moved(&base, |s| {
                    apply_decider(s, |s| s.create_pending_user_turn(UserMessage::new("x")))
                        .unwrap();
                }),
            ),
            (
                "error",
                moved(&base, |s| {
                    s.live_mut().set_error(AgentError::Other("e".into()))
                }),
            ),
            (
                "preparation submission",
                moved(&base, |s| {
                    s.live_mut().set_preparation_failures(
                        Uuid::new_v4(),
                        vec![PreparationFailure {
                            token: "@x".into(),
                            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
                        }],
                    )
                }),
            ),
        ];
        for (slice, changed) in &changes {
            assert!(
                !inputs.holds_for(changed),
                "{slice} should lapse the override"
            );
        }

        // A settled outcome-bearing reply (a rejected decision or answer among them) lapses it.
        let written = TurnOverride {
            summary: TurnSummary::Interrupted,
            inputs: Some(inputs.clone()),
            replies_settled: 0,
        };
        assert!(written.applies_to(Some(&base), 0));
        assert!(
            !written.applies_to(Some(&base), 1),
            "a settled reply should lapse the override"
        );

        let unrelated = moved(&base, |s| apply_model(s, "openai/other".parse().unwrap()));
        assert!(inputs.holds_for(&unrelated));
    }

    fn session_with_last_turn(status: crate::agent::types::TurnStatus) -> Session {
        let mut session = Session::default();
        session.turns_mut_for_test().push(Turn::Assistant(
            crate::agent::types::AssistantTurn::for_test(status, chrono::Utc::now(), vec![]),
        ));
        session
    }

    fn pending_user_session() -> (Session, uuid::Uuid) {
        let mut session = Session::default();
        let id = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(crate::agent::types::UserMessage::new("hello"))
        })
        .unwrap();
        (session, id)
    }

    #[test]
    fn a_session_says_what_its_own_turn_is_doing() {
        use crate::agent::types::TurnStatus;
        assert_eq!(
            SessionTurn::of(&Session::default()).summary,
            TurnSummary::Idle
        );
        assert_eq!(
            SessionTurn::of(&session_with_last_turn(TurnStatus::Interrupted)).summary,
            TurnSummary::Interrupted
        );
        assert_eq!(
            SessionTurn::of(&session_with_last_turn(TurnStatus::AwaitingToolResponse)).summary,
            TurnSummary::AwaitingToolResponse
        );
    }

    #[test]
    fn a_user_turn_the_agent_has_not_started_on_is_already_work() {
        // Before the provider starts, the loader must already show.
        let (pending, id) = pending_user_session();
        assert_eq!(SessionTurn::of(&pending).summary, TurnSummary::Streaming);

        let mut submitting = pending;
        apply_decider(&mut submitting, |s| s.mark_user_turn_ready(id)).unwrap();
        crate::agent::types::apply_certain_decider(&mut submitting, |s| {
            s.select_ready_user_turns()
        });
        assert_eq!(SessionTurn::of(&submitting).summary, TurnSummary::Streaming);
    }

    /// A Session whose turns are `turns`, oldest first.
    fn session_of(turns: Vec<Turn>) -> Session {
        let mut session = Session::default();
        for turn in turns {
            session.turns_mut_for_test().push(turn);
        }
        session
    }

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
    }

    fn user(at: chrono::DateTime<chrono::Utc>, status: UserTurnStatus) -> (Turn, uuid::Uuid) {
        let id = Uuid::new_v4();
        let turn = crate::agent::types::UserTurn::for_test(id, at, &["hi"], status);
        (Turn::User(turn), id)
    }

    fn assistant(status: TurnStatus, at: chrono::DateTime<chrono::Utc>) -> (Turn, uuid::Uuid) {
        let turn = crate::agent::types::AssistantTurn::for_test(status, at, vec![]);
        let id = Turn::Assistant(turn.clone()).id();
        (Turn::Assistant(turn), id)
    }

    #[test]
    fn no_turns_and_a_finished_or_interrupted_run_have_no_current_run() {
        assert_eq!(SessionTurn::of(&Session::default()).current, None);
        for status in [TurnStatus::Finalized, TurnStatus::Interrupted] {
            let session = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(status, at(1)).0,
            ]);
            assert_eq!(SessionTurn::of(&session).current, None, "{status:?}");
        }
    }

    #[test]
    fn a_submission_after_a_finished_run_starts_the_current_run() {
        for status in [UserTurnStatus::Pending, UserTurnStatus::Submitting] {
            let (new_user, id) = user(at(10), status);
            let session = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(TurnStatus::Finalized, at(1)).0,
                new_user,
            ]);
            assert_eq!(
                SessionTurn::of(&session).current,
                Some(CurrentRun {
                    first: id,
                    started_at: at(10),
                    assistant: None
                })
            );
        }
    }

    #[test]
    fn streaming_after_the_user_turn_is_done_keeps_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            first,
            streaming,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
    }

    #[test]
    fn steering_mid_stream_does_not_move_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (awaiting, awaiting_id) = assistant(TurnStatus::AwaitingToolResponse, at(11));
        let session = session_of(vec![
            first,
            awaiting,
            user(at(20), UserTurnStatus::Pending).0,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(awaiting_id)
            })
        );
    }

    #[test]
    fn a_subagent_wake_starts_the_run_at_its_assistant_turn() {
        let (wake, wake_id) = assistant(TurnStatus::Streaming, at(30));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            wake,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: wake_id,
                started_at: at(30),
                assistant: Some(wake_id)
            })
        );
    }

    fn delegated_result(at: chrono::DateTime<chrono::Utc>) -> Turn {
        use crate::agent::types::{
            DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome,
        };
        Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            at,
            ResultAttribution {
                child_session_id: Uuid::new_v4(),
                definition: "general".into(),
                color: None,
                label: "Inspector".into(),
                outcome: RunOutcome::Completed {
                    response: "done".into(),
                },
                delivery: ResultDeliveryState::Pending,
            },
        ))
    }

    fn summary(at: chrono::DateTime<chrono::Utc>) -> Turn {
        Turn::Summary(crate::agent::types::SummaryTurn::for_test(at, "earlier"))
    }

    #[test]
    fn a_pending_delegated_result_after_a_finished_turn_is_not_a_run() {
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            delegated_result(at(2)),
        ]);
        assert_eq!(SessionTurn::of(&session).current, None);
    }

    #[test]
    fn a_delegated_result_before_the_waking_assistant_turn_does_not_start_the_run() {
        let (wake, wake_id) = assistant(TurnStatus::Streaming, at(30));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            delegated_result(at(2)),
            wake,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: wake_id,
                started_at: at(30),
                assistant: Some(wake_id)
            })
        );
    }

    #[test]
    fn a_summary_turn_mid_run_changes_nothing() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![first, summary(at(5)), streaming, summary(at(12))]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
        let finished = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            summary(at(2)),
        ]);
        assert_eq!(SessionTurn::of(&finished).current, None);
    }

    #[test]
    fn steering_a_streaming_assistant_turn_does_not_move_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![
            first,
            streaming,
            user(at(20), UserTurnStatus::Pending).0,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
    }
}
