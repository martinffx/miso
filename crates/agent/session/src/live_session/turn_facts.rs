//! What an idle pass of a loop asks of the turns. Each answer is worked out when first asked and
//! kept until the turns change, so a pass over a Session that did not move reads no turn.

use super::LiveSession;
use miso_core::identity::{Same, same_vec_by};
use miso_core::types::Session;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(super) struct TurnFacts {
    /// Moves whenever the answers below are forgotten.
    revision: u64,
    /// How often the turns were read for an idle pass.
    reads: Arc<AtomicU64>,
    answers: Answers,
}

#[derive(Default)]
struct Answers {
    active_turn: OnceLock<bool>,
    in_flight: OnceLock<bool>,
    continuation_ready: OnceLock<bool>,
    can_start: OnceLock<bool>,
    result_wake: OnceLock<bool>,
    executing: OnceLock<bool>,
    /// `executing` while an external permission waits, which is live state.
    executing_parked: OnceLock<bool>,
}

impl TurnFacts {
    /// Forgets the answers when the turns, or the kind a Subagent's Assignment is in, moved.
    pub(super) fn note(&mut self, before: &Session, after: &Session) {
        if !same_vec_by(before.turns(), after.turns(), Same::same)
            || !before.kind().same(after.kind())
        {
            self.revision += 1;
            self.answers = Answers::default();
        }
    }
}

impl LiveSession {
    /// The Session, for a loop's idle checks that walk its turns. Each call is counted, so a test
    /// can tell that a pass made none.
    pub fn read_turns(&self) -> &Session {
        self.turn_facts.reads.fetch_add(1, Ordering::Relaxed);
        self.session()
    }

    /// Test support: the count of `read_turns`, which outlives moving this into a loop.
    #[cfg(any(test, feature = "test-support"))]
    pub fn turn_reads(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.turn_facts.reads)
    }

    /// Moves when the turns or the Session's kind do, and with nothing else.
    pub fn turns_revision(&self) -> u64 {
        self.turn_facts.revision
    }

    /// `Session::has_active_assistant_turn`.
    pub fn has_active_assistant_turn(&self) -> bool {
        let answer = &self.turn_facts.answers.active_turn;
        self.answer(answer, Session::has_active_assistant_turn)
    }

    /// `Session::is_in_flight`.
    pub fn is_in_flight(&self) -> bool {
        let answer = &self.turn_facts.answers.in_flight;
        self.answer(answer, Session::is_in_flight)
    }

    /// `Session::has_assistant_continuation_ready`.
    pub fn has_assistant_continuation_ready(&self) -> bool {
        let answer = &self.turn_facts.answers.continuation_ready;
        self.answer(answer, Session::has_assistant_continuation_ready)
    }

    /// `Session::can_start_provider_call`.
    pub fn can_start_provider_call(&self) -> bool {
        let answer = &self.turn_facts.answers.can_start;
        self.answer(answer, Session::can_start_provider_call)
    }

    /// `Session::is_executing`.
    pub fn is_executing(&self) -> bool {
        let answers = &self.turn_facts.answers;
        let answer = match self
            .history
            .state()
            .live()
            .external_permissions()
            .is_empty()
        {
            true => &answers.executing,
            false => &answers.executing_parked,
        };
        self.answer(answer, Session::is_executing)
    }

    /// `Session::wakes_for_external_result`.
    pub fn wakes_for_external_result(&self) -> bool {
        let state = self.history.state();
        state.delegation().is_none()
            && !state.runtime().is_native()
            && !state.continuation().holds()
            && self.answer(
                &self.turn_facts.answers.result_wake,
                Session::awaits_result_wake,
            )
    }

    /// Works out every answer, so that none is asked of turns that were dropped. Only for a
    /// Session with no work running: then nothing executes whether or not a permission waits.
    pub(super) fn answer_turn_facts(&self) {
        self.has_active_assistant_turn();
        self.is_in_flight();
        self.has_assistant_continuation_ready();
        self.can_start_provider_call();
        let answers = &self.turn_facts.answers;
        self.answer(&answers.result_wake, Session::awaits_result_wake);
        self.answer(&answers.executing, Session::is_executing);
        let _ = answers.executing_parked.set(false);
    }

    fn answer(&self, answer: &OnceLock<bool>, ask: fn(&Session) -> bool) -> bool {
        *answer.get_or_init(|| ask(self.read_turns()))
    }
}
