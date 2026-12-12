use serde::{Deserialize, Serialize};

use crate::agent::types::TurnId;
use crate::provider::types::{MicroUsd, TokenCounts};

/// What one Provider Call cost, and how well that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallCost {
    /// The Provider billed this amount.
    Billed(MicroUsd),
    /// Priced from the Model Catalog.
    Estimated(MicroUsd),
    Unknown,
}

/// The tokens and cost of one Provider Call, with the Context Fill it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallUsage {
    pub tokens: TokenCounts,
    pub cost: CallCost,
    pub context: ContextFill,
}

/// The tokens a call put against a limit: the prompt against the model's input limit when known,
/// else `input + output` against its context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextFill {
    pub used: u64,
    pub window: Option<u64>,
}

/// A Session's running totals of Call Usage, including absorbed subagent usage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUsage {
    pub tokens: TokenCounts,
    pub cost: MicroUsd,
    pub cost_incomplete: bool,
    pub last_call: Option<ContextFill>,
}

impl SessionUsage {
    /// Adds one call's tokens and known cost, flags an Unknown cost, and replaces `last_call`.
    pub fn record(&mut self, call: CallUsage) {
        self.tokens = self.tokens.saturating_add(call.tokens);
        match call.cost {
            CallCost::Billed(cost) | CallCost::Estimated(cost) => self.add_cost(cost),
            CallCost::Unknown => self.cost_incomplete = true,
        }
        self.last_call = Some(call.context);
    }

    /// Adds a subagent's totals. `last_call` stays, so a subagent never moves the context fill.
    pub fn absorb(&mut self, child: SessionUsage) {
        self.tokens = self.tokens.saturating_add(child.tokens);
        self.add_cost(child.cost);
        self.cost_incomplete |= child.cost_incomplete;
    }

    /// `used * 100 / window` capped at 100; `None` without a recorded call or a window.
    pub fn context_percent(&self) -> Option<u8> {
        let ContextFill { used, window } = self.last_call?;
        let window = window.filter(|window| *window > 0)?;
        let percent = (u128::from(used) * 100 / u128::from(window)).min(100);
        u8::try_from(percent).ok()
    }

    /// True when no call was recorded or absorbed.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn add_cost(&mut self, cost: MicroUsd) {
        self.cost = MicroUsd(self.cost.0.saturating_add(cost.0));
    }
}

/// One Assistant Turn's output tokens: exact for the Provider Calls that finished, estimated from
/// the text streamed by the one still streaming (four bytes a token).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutput {
    turn_id: Option<TurnId>,
    recorded: u64,
    streamed_bytes: u64,
}

impl TurnOutput {
    /// A fresh tally for `turn_id`.
    pub fn start(turn_id: TurnId) -> Self {
        Self {
            turn_id: Some(turn_id),
            ..Self::default()
        }
    }

    /// The turn this tally belongs to; `None` before any turn started.
    pub fn turn_id(&self) -> Option<TurnId> {
        self.turn_id
    }

    /// Adds streamed text of `bytes` bytes to the estimate.
    pub fn stream(&mut self, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.streamed_bytes = self.streamed_bytes.saturating_add(bytes);
    }

    /// Adds a finished call's exact `output` tokens and drops the estimate it replaces.
    pub fn record(&mut self, output: u64) {
        self.recorded = self.recorded.saturating_add(output);
        self.streamed_bytes = 0;
    }

    /// The turn's output tokens when this tally is `turn_id`'s, else `None`.
    pub fn tokens_for(&self, turn_id: TurnId) -> Option<u64> {
        (self.turn_id == Some(turn_id)).then(|| {
            self.recorded
                .saturating_add(self.streamed_bytes.div_ceil(4))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: u64, cached: u64, output: u64) -> TokenCounts {
        TokenCounts {
            input,
            cached,
            output,
        }
    }

    fn call(tokens: TokenCounts, cost: CallCost, context_window: Option<u64>) -> CallUsage {
        CallUsage {
            tokens,
            cost,
            context: ContextFill {
                used: tokens.input + tokens.output,
                window: context_window,
            },
        }
    }

    #[test]
    fn record_adds_tokens_and_billed_or_estimated_cost() {
        let mut usage = SessionUsage::default();

        usage.record(call(
            tokens(100, 40, 10),
            CallCost::Billed(MicroUsd(300)),
            None,
        ));
        usage.record(call(
            tokens(50, 0, 5),
            CallCost::Estimated(MicroUsd(200)),
            None,
        ));

        assert_eq!(usage.tokens, tokens(150, 40, 15));
        assert_eq!(usage.cost, MicroUsd(500));
        assert!(!usage.cost_incomplete);
    }

    #[test]
    fn record_with_unknown_cost_flags_incomplete_and_adds_no_cost() {
        let mut usage = SessionUsage::default();

        usage.record(call(tokens(100, 0, 10), CallCost::Unknown, None));

        assert_eq!(usage.tokens, tokens(100, 0, 10));
        assert_eq!(usage.cost, MicroUsd(0));
        assert!(usage.cost_incomplete);
    }

    #[test]
    fn record_replaces_last_call() {
        let mut usage = SessionUsage::default();

        usage.record(call(tokens(100, 0, 10), CallCost::Unknown, Some(1_000)));
        usage.record(call(tokens(300, 0, 20), CallCost::Unknown, None));

        assert_eq!(
            usage.last_call,
            Some(ContextFill {
                used: 320,
                window: None
            })
        );
    }

    #[test]
    fn absorb_adds_totals_without_touching_last_call() {
        let mut parent = SessionUsage::default();
        parent.record(call(
            tokens(100, 0, 10),
            CallCost::Billed(MicroUsd(100)),
            Some(1_000),
        ));
        let last_call = parent.last_call;
        let mut child = SessionUsage::default();
        child.record(call(
            tokens(5_000, 200, 900),
            CallCost::Unknown,
            Some(200_000),
        ));
        child.record(call(
            tokens(1, 0, 1),
            CallCost::Estimated(MicroUsd(50)),
            None,
        ));

        parent.absorb(child);

        assert_eq!(parent.tokens, tokens(5_101, 200, 911));
        assert_eq!(parent.cost, MicroUsd(150));
        assert!(parent.cost_incomplete);
        assert_eq!(parent.last_call, last_call);
    }

    #[test]
    fn context_percent_is_used_over_window_capped_at_100() {
        let fill = |used, window| SessionUsage {
            last_call: Some(ContextFill { used, window }),
            ..SessionUsage::default()
        };

        assert_eq!(fill(148_000, Some(400_000)).context_percent(), Some(37));
        assert_eq!(fill(148_000, None).context_percent(), None);
        assert_eq!(fill(500_000, Some(400_000)).context_percent(), Some(100));
        assert_eq!(SessionUsage::default().context_percent(), None);
    }

    #[test]
    fn is_empty_until_a_call_is_recorded_or_absorbed() {
        let mut recorded = SessionUsage::default();
        let mut absorbed = SessionUsage::default();
        assert!(recorded.is_empty());

        recorded.record(call(tokens(0, 0, 0), CallCost::Unknown, None));
        let mut child = SessionUsage::default();
        child.record(call(tokens(1, 0, 1), CallCost::Unknown, None));
        absorbed.absorb(child);

        assert!(!recorded.is_empty());
        assert!(!absorbed.is_empty());
    }

    #[test]
    fn turn_output_streams_records_and_resets() {
        let turn = TurnId::new_v4();
        let mut tally = TurnOutput::start(turn);
        assert_eq!(tally.tokens_for(turn), Some(0));

        tally.stream(10);
        tally.stream(2);
        assert_eq!(tally.tokens_for(turn), Some(3));

        tally.record(7);
        assert_eq!(tally.tokens_for(turn), Some(7));
        tally.stream(5);
        tally.record(1);
        assert_eq!(tally.tokens_for(turn), Some(8));

        let next = TurnId::new_v4();
        tally = TurnOutput::start(next);
        assert_eq!(tally.turn_id(), Some(next));
        assert_eq!(tally.tokens_for(next), Some(0));
    }

    #[test]
    fn turn_output_is_none_for_another_turn() {
        let tally = TurnOutput::start(TurnId::new_v4());

        assert_eq!(tally.tokens_for(TurnId::new_v4()), None);
        assert_eq!(TurnOutput::default().tokens_for(TurnId::new_v4()), None);
    }

    #[test]
    fn turn_output_saturates() {
        let turn = TurnId::new_v4();
        let mut tally = TurnOutput::start(turn);
        tally.record(u64::MAX);
        tally.record(1);
        tally.stream(usize::MAX);
        tally.stream(usize::MAX);

        assert_eq!(tally.tokens_for(turn), Some(u64::MAX));
    }
}
