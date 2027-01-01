//! The turn summary, derived. What the Activity Row and the git probe call "the turn" is read
//! from the Session and the UI's own history, never stored: [`shown_turn`] derives it from the
//! Agent Store's root, the failure on show, the Interrupted hold and the override the UI wrote.
//!
//! History-dependent state lives in [`TurnState`], a reducer slice of the UI Store: the override,
//! the failure notice, the held turn and the cursors the steps keep (`handled_error`,
//! `last_shown`, `shown_prompt` and the reported `preparation` submissions).

use crate::agent::{WaitingKind, replies_settled};
use crate::ui::UiAction;
use crate::{AgentStore, Shared, UiStore};
use miso_core::identity::{Same, same_vec_by};
use miso_core::protocol::{AgentError, SubmissionId};
use miso_core::turn::LiveEnd;
use miso_core::types::{Excerpt, ItemId, Turn, TurnId, TurnStatus};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

pub use miso_core::turn::TurnSummary;
pub use miso_core::turn::{CurrentRun, SessionTurn, SessionTurns};

/// The slices of a Session the turn summary is derived from; of its turns, the live end. A child's progress is none of them,
/// so it does not lapse an override. The Interrupted hold's release reads the same slices through
/// the error and hold-release steps' predicate (`steps::turn_inputs`).
#[derive(Debug, Clone)]
pub struct TurnInputs {
    id: uuid::Uuid,
    turns: LiveEnd,
    error: Option<Arc<AgentError>>,
    preparation: Option<SubmissionId>,
}

impl TurnInputs {
    pub fn of(session: &Excerpt) -> Self {
        let live = session.live();
        Self {
            id: session.id(),
            turns: LiveEnd::of(session.turns()),
            error: live.error().cloned(),
            preparation: live.preparation_submission(),
        }
    }

    /// Whether `session` is the inputs captured.
    pub fn holds_for(&self, session: &Excerpt) -> bool {
        let live = session.live();
        self.id == session.id()
            && self.turns.unchanged_in(session.turns())
            && self.error.same(&live.error().cloned())
            && self.preparation == live.preparation_submission()
    }
}

/// A summary the UI wrote (Interrupted on Ctrl-C, Idle on a submit, a failure notice, a closed
/// channel), the turn inputs it was written over and how many outcome-bearing replies had settled
/// in the Agent Store. It applies while those are unchanged, so the last writer wins until they
/// change. No Session yet is `None`.
#[derive(Debug, Clone)]
pub struct TurnOverride {
    pub summary: TurnSummary,
    pub inputs: Option<TurnInputs>,
    pub replies_settled: u64,
}

impl TurnOverride {
    fn applies_to(&self, session: Option<&Excerpt>, replies_settled: u64) -> bool {
        match (&self.inputs, session) {
            (Some(inputs), Some(session)) => {
                inputs.holds_for(session) && self.replies_settled == replies_settled
            }
            (None, None) => true,
            _ => false,
        }
    }
}

/// Keeps `summary` as the UI notice until the next submit and shows it now, over any stale
/// override, while the turn inputs stay as they are.
pub fn write_notice(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, summary: TurnSummary) {
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(Some(summary.clone()))));
    write_turn(agent, ui, summary);
}

/// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
/// until the Session moves on. A free function over the two handles, so no store calls another.
pub fn write_turn(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, summary: TurnSummary) {
    let replies_settled = replies_settled(agent.borrow().state());
    let inputs = agent.borrow().select(TurnInputs::of);
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Override(TurnOverride {
            summary,
            inputs,
            replies_settled,
        })));
}

#[derive(Debug, Clone)]
enum Notice {
    UntilSubmit(TurnSummary),
    /// Why a plan decision failed, and the `plan` call it was for.
    PlanReview {
        request: ItemId,
        reason: String,
    },
}

/// The Assistant Turn an interruption is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldTurn {
    Turn(TurnId),
    /// The next to start after this turn, the last one a call had taken at the Ctrl-C. `None`
    /// when there was none.
    NextAfter(Option<TurnId>),
}

impl HeldTurn {
    /// The turn held for, once `session` has it. Searched from the end, which is always held.
    fn in_session(self, session: &Excerpt) -> Option<&Arc<Turn>> {
        let turns = session.turns();
        match self {
            Self::Turn(id) => turns.iter().rev().find(|turn| turn.id() == id),
            Self::NextAfter(after) => {
                let newer = match after {
                    Some(after) => match turns.iter().rev().position(|turn| turn.id() == after) {
                        Some(newer) => newer,
                        // Older than every turn held, so all of them are newer.
                        None if session.missing_before() => turns.len(),
                        None => return None,
                    },
                    None => turns.len(),
                };
                turns
                    .iter()
                    .rev()
                    .take(newer)
                    .filter(|turn| turn.as_assistant().is_some())
                    .last()
            }
        }
    }
}

/// The History-dependent state of the turn summary.
#[derive(Debug, Clone, Default)]
pub struct TurnState {
    pub turn_override: Option<TurnOverride>,
    notice: Option<Notice>,
    /// The Interrupted hold: the cancelled turn. Held
    /// until that turn settles; `None` when no interruption is being held, and for good once
    /// released.
    pub hold: Option<HeldTurn>,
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
pub enum TurnAction {
    /// The UI wrote a summary over the current turn inputs.
    Override(TurnOverride),
    /// An error or info notice to keep on show until the next submit, or none.
    Notice(Option<TurnSummary>),
    /// A plan decision for this `plan` call failed, for this reason.
    ReviewFailed { request: ItemId, reason: String },
    /// A plan decision was accepted. There is one root review at a time, so this settles any
    /// review error.
    ReviewAccepted,
    /// An interruption to hold, or none.
    Hold(Option<HeldTurn>),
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
    /// Whether the cancelled turn is still unsettled: absent from the Session or still open.
    pub fn holds_interrupted(session: &Excerpt, held: HeldTurn) -> bool {
        held.in_session(session)
            .and_then(|turn| turn.as_assistant())
            .is_none_or(|turn| Self::is_open(turn.status()))
    }

    fn is_open(status: TurnStatus) -> bool {
        matches!(
            status,
            TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
        )
    }

    fn open_turn(session: &Excerpt) -> Option<TurnId> {
        session.turns().iter().rev().find_map(|turn| {
            turn.as_assistant()
                .is_some_and(|assistant| Self::is_open(assistant.status()))
                .then(|| turn.id())
        })
    }

    /// What a Ctrl-C holds for: the open assistant turn, else the next one to start.
    pub fn turn_to_hold(session: Option<&Excerpt>) -> HeldTurn {
        match session.and_then(Self::open_turn) {
            Some(id) => HeldTurn::Turn(id),
            None => HeldTurn::NextAfter(session.and_then(Excerpt::last_taken_turn)),
        }
    }

    /// Whether `held` is still what a Ctrl-C would cancel: its turn is the open one, or it has
    /// not started and none is open.
    pub fn is_current(session: Option<&Excerpt>, held: HeldTurn) -> bool {
        let open = session.and_then(Self::open_turn);
        match session.and_then(|session| held.in_session(session)) {
            Some(turn) => open == Some(turn.id()),
            None => open.is_none(),
        }
    }

    /// The notice to show wherever the turn is. A plan decision's reason is not one: it belongs
    /// to its review.
    pub fn notice(&self) -> Option<TurnSummary> {
        match self.notice.as_ref()? {
            Notice::UntilSubmit(summary) => Some(summary.clone()),
            Notice::PlanReview { .. } => None,
        }
    }

    /// Why the last plan decision for `request` failed, until one is accepted or a notice
    /// replaces it.
    pub fn review_failure(&self, request: ItemId) -> Option<&str> {
        match self.notice.as_ref()? {
            Notice::PlanReview {
                request: failed,
                reason,
            } => (*failed == request).then_some(reason),
            Notice::UntilSubmit(_) => None,
        }
    }

    pub(crate) fn reduce(mut self, action: TurnAction) -> Self {
        match action {
            TurnAction::Override(turn_override) => self.turn_override = Some(turn_override),
            TurnAction::Notice(notice) => self.notice = notice.map(Notice::UntilSubmit),
            TurnAction::ReviewFailed { request, reason } => {
                self.notice = Some(Notice::PlanReview { request, reason });
            }
            TurnAction::ReviewAccepted => {
                if matches!(self.notice, Some(Notice::PlanReview { .. })) {
                    self.notice = None;
                }
            }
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

/// What the Session says about the turn, scanned once per version of its turns and shared by the
/// selectors, so a frame neither repeats the scan nor clones the Session.
#[derive(Debug, Default)]
pub struct SessionTurnMemo {
    cached: Option<(imbl::Vector<Arc<Turn>>, bool, SessionTurn)>,
}

impl SessionTurnMemo {
    pub fn of(&mut self, session: &Excerpt) -> SessionTurn {
        let fresh = matches!(&self.cached,
            Some((turns, settled, _)) if *settled == session.is_settled_delegation()
                && same_vec_by(turns, session.turns(), Arc::ptr_eq));
        if !fresh {
            self.cached = Some((
                session.turns().clone(),
                session.is_settled_delegation(),
                session.session_turn(),
            ));
        }
        match &self.cached {
            Some((_, _, from_session)) => from_session.clone(),
            None => unreachable!("cached was just filled"),
        }
    }
}

/// The summary and whether a user turn is materializing, as shown, and what the Session says on
/// its own.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownTurn {
    pub summary: TurnSummary,
    pub materializing: bool,
    /// A Provider call is delivering Delegated Results and the model has not answered yet.
    pub delivering_results: bool,
    /// The Session's own summary, before the UI's override, the error and the hold.
    pub own: TurnSummary,
    /// The Current Run, if there is one.
    pub current: Option<CurrentRun>,
}

/// Selector: the turn summary, from the Agent Store's root, the failure on show, the hold and
/// the UI's override. A summary the UI wrote wins while the turn inputs are unchanged. Otherwise
/// the Agent's live error wins over the failure on show, which wins over an interruption that is
/// held while the Session still says work is active, which wins over the Session.
pub fn shown_turn(agent: &AgentStore, state: &TurnState, memo: &mut SessionTurnMemo) -> ShownTurn {
    let settled = replies_settled(agent.state());
    let shown = |session: Option<&Excerpt>, from_session: SessionTurn| ShownTurn {
        summary: shown_summary(state, session, settled, from_session.summary.clone()),
        materializing: from_session.materializing,
        delivering_results: from_session.delivering_results,
        current: from_session.current,
        own: from_session.summary,
    };
    agent
        .select(|session| shown(Some(session), memo.of(session)))
        .unwrap_or_else(|| shown(None, SessionTurn::default()))
}

/// [`shown_turn`] over the store handles, for a component or step that holds them.
pub fn selected_turn(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    memo: &Shared<SessionTurnMemo>,
) -> ShownTurn {
    ui.borrow()
        .select(|state| shown_turn(&agent.borrow(), &state.turn, &mut memo.borrow_mut()))
}

fn shown_summary(
    state: &TurnState,
    session: Option<&Excerpt>,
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
    if let Some(notice) = state.notice() {
        return notice;
    }
    if state.hold.is_some() && from_session.is_active() {
        return TurnSummary::Interrupted;
    }
    from_session
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::apply_decider;
    use miso_core::types::apply_model;
    use miso_core::types::apply_start_assistant_turn;
    use miso_core::types::{Excerpt, Session};

    use miso_core::protocol::AgentError;

    fn written(summary: TurnSummary, over: &Excerpt) -> TurnState {
        TurnState::default().reduce(TurnAction::Override(TurnOverride {
            summary,
            inputs: Some(TurnInputs::of(over)),
            replies_settled: 0,
        }))
    }

    /// An Agent Store over a live root Session, read through the `shown_turn` selector.
    struct Rooted {
        fixture: crate::test_support::LiveFixture,
        store: AgentStore,
        memo: SessionTurnMemo,
        _rx: crate::test_support::ActionReceiver,
    }

    impl Rooted {
        fn new() -> Self {
            let fixture = crate::test_support::LiveFixture::new();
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
            self.fixture.live.session().clone()
        }

        fn shown(&mut self, state: &TurnState) -> TurnSummary {
            shown_turn(&self.store, state, &mut self.memo).summary
        }
    }

    #[test]
    fn an_override_wins_over_a_live_error_while_the_inputs_are_unchanged() {
        let mut agent = Rooted::new();
        agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        let state = written(TurnSummary::Interrupted, agent.store.root().unwrap());

        assert_eq!(agent.shown(&state), TurnSummary::Interrupted);
    }

    #[test]
    fn an_override_lapses_when_a_turn_input_changes() {
        let mut agent = Rooted::new();
        agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        let state = written(TurnSummary::Interrupted, agent.store.root().unwrap());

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
        let wire = crate::agent::remote::fake::FakeConnection::default();
        assert_eq!(
            shown_turn(
                &crate::test_support::detached_over(&wire),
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

        agent.publish(|s| *s = s.apply_live(&miso_core::types::LiveChange::Error(None)));

        assert_eq!(agent.shown(&state), TurnSummary::Idle);
    }

    #[test]
    fn an_error_beats_the_notice_which_beats_the_hold_which_beats_the_session() {
        let mut agent = Rooted::new();
        agent.publish(|s| apply_start_assistant_turn(s).unwrap());
        let state = TurnState::default()
            .reduce(TurnAction::Hold(Some(HeldTurn::NextAfter(None))))
            .reduce(TurnAction::Notice(Some(TurnSummary::Error(
                "notice".into(),
            ))));

        assert_eq!(agent.shown(&state), TurnSummary::Error("notice".into()));
        agent.publish(|s| s.live_mut().set_error(AgentError::Other("boom".into())));
        assert_eq!(agent.shown(&state), TurnSummary::Error("boom".into()));

        let held = TurnState::default().reduce(TurnAction::Hold(Some(HeldTurn::NextAfter(None))));
        let mut streaming = Rooted::new();
        streaming.publish(|s| apply_start_assistant_turn(s).unwrap());
        assert_eq!(streaming.shown(&held), TurnSummary::Interrupted);
        assert_eq!(Rooted::new().shown(&held), TurnSummary::Idle);
    }

    #[test]
    fn a_turn_override_lapses_when_a_request_reply_settles() {
        use crate::test_support::LiveFixture;
        use miso_core::protocol::Reply;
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
        use miso_core::protocol::PreparationFailure;
        use miso_core::types::UserMessage;
        let base = Session::default();
        let inputs = TurnInputs::of(&(&base).into());
        assert!(inputs.holds_for(&(&base).into()));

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
                            reason: miso_core::protocol::PreparationFailureReason::MissingFile,
                        }],
                    )
                }),
            ),
        ];
        for (slice, changed) in &changes {
            assert!(
                !inputs.holds_for(&changed.into()),
                "{slice} should lapse the override"
            );
        }

        // A settled outcome-bearing reply (a rejected decision or answer among them) lapses it.
        let written = TurnOverride {
            summary: TurnSummary::Interrupted,
            inputs: Some(inputs.clone()),
            replies_settled: 0,
        };
        assert!(written.applies_to(Some(&(&base).into()), 0));
        assert!(
            !written.applies_to(Some(&(&base).into()), 1),
            "a settled reply should lapse the override"
        );

        let unrelated = moved(&base, |s| apply_model(s, "openai/other".parse().unwrap()));
        assert!(inputs.holds_for(&(&unrelated).into()));
    }

    #[test]
    fn the_interrupted_marker_stays_on_its_turn_when_turns_are_added_before_it() {
        let mut agent = Rooted::new();
        let session = agent.publish(|s| apply_start_assistant_turn(s).unwrap());
        let cancelled = TurnState::turn_to_hold(Some(&(&session).into()));
        let after_it = HeldTurn::NextAfter(Some(session.turns()[0].id()));

        let mut longer = session.clone();
        let older = miso_core::types::AssistantTurn::for_test(
            TurnStatus::Finalized,
            chrono::Utc::now(),
            vec![],
        );
        longer
            .turns_mut_for_test()
            .insert(0, Turn::Assistant(older));

        assert!(TurnState::holds_interrupted(&(&longer).into(), cancelled));
        assert!(TurnState::is_current(Some(&(&longer).into()), cancelled));
        // The next turn to start after the one there was is not yet there, whatever came before.
        assert!(TurnState::holds_interrupted(&(&longer).into(), after_it));
        assert!(!TurnState::is_current(Some(&(&longer).into()), after_it));
    }

    #[test]
    fn turn_inputs_move_for_a_change_in_the_live_end_and_for_no_older_one() {
        let mut agent = Rooted::new();
        let turn = |status| {
            Turn::Assistant(miso_core::types::AssistantTurn::for_test(
                status,
                chrono::Utc::now(),
                vec![],
            ))
        };
        let session = agent.publish(|s| {
            s.turns_mut_for_test().push(turn(TurnStatus::Finalized));
            s.turns_mut_for_test().push(turn(TurnStatus::Finalized));
        });
        let inputs = TurnInputs::of(&(&session).into());

        let mut older = session.clone();
        older.turns_mut_for_test()[0] = turn(TurnStatus::Finalized);
        older
            .turns_mut_for_test()
            .insert(0, turn(TurnStatus::Finalized));
        assert!(inputs.holds_for(&(&older).into()));

        let mut newer = session.clone();
        newer.turns_mut_for_test().push(turn(TurnStatus::Finalized));
        assert!(!inputs.holds_for(&(&newer).into()));
    }
}
