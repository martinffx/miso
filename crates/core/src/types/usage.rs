use serde::{Deserialize, Serialize};

use crate::config::ModelId;
use crate::provider::types::{MicroUsd, TokenCounts};
use crate::types::TurnId;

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

/// The share of a Session's usage recorded on one model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: ModelId,
    pub tokens: TokenCounts,
    pub cost: MicroUsd,
    pub cost_incomplete: bool,
}

/// The share of a Session's usage recorded on no known model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnattributedUsage {
    pub tokens: TokenCounts,
    pub cost: MicroUsd,
    pub cost_incomplete: bool,
}

/// A Session's running totals of Call Usage, including absorbed subagent usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUsage {
    pub tokens: TokenCounts,
    pub cost: MicroUsd,
    pub cost_incomplete: bool,
    pub last_call: Option<ContextFill>,
    /// The totals by model, in order of first use.
    #[serde(default, skip_serializing_if = "imbl::Vector::is_empty")]
    pub by_model: imbl::Vector<ModelUsage>,
}

impl SessionUsage {
    /// Adds one call's tokens and known cost, flags an Unknown cost, and replaces `last_call`.
    /// With a `model`, the call counts toward that model's row too.
    pub fn record(&mut self, call: CallUsage, model: Option<&ModelId>) {
        let (cost, cost_incomplete) = match call.cost {
            CallCost::Billed(cost) | CallCost::Estimated(cost) => (cost, false),
            CallCost::Unknown => (MicroUsd(0), true),
        };
        self.tokens = self.tokens.saturating_add(call.tokens);
        self.add_cost(cost);
        self.cost_incomplete |= cost_incomplete;
        self.last_call = Some(call.context);
        if let Some(model) = model {
            self.add_row(ModelUsage {
                model: model.clone(),
                tokens: call.tokens,
                cost,
                cost_incomplete,
            });
        }
    }

    /// Adds a subagent's totals. `last_call` stays, so a subagent never moves the context fill.
    pub fn absorb(&mut self, child: SessionUsage) {
        self.tokens = self.tokens.saturating_add(child.tokens);
        self.add_cost(child.cost);
        self.cost_incomplete |= child.cost_incomplete;
        for row in child.by_model {
            self.add_row(row);
        }
    }

    /// The totals less every model's row; `None` when no tokens or cost are left over. Its cost is
    /// incomplete whenever the total's is: which calls went unpriced is not known.
    pub fn unattributed(&self) -> Option<UnattributedUsage> {
        let mut tokens = self.tokens;
        let mut cost = self.cost;
        for row in &self.by_model {
            tokens = tokens.saturating_sub(row.tokens);
            cost = MicroUsd(cost.0.saturating_sub(row.cost.0));
        }
        (tokens != TokenCounts::default() || cost != MicroUsd::default()).then_some(
            UnattributedUsage {
                tokens,
                cost,
                cost_incomplete: self.cost_incomplete,
            },
        )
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

    fn add_row(&mut self, added: ModelUsage) {
        match self
            .by_model
            .iter_mut()
            .find(|row| row.model == added.model)
        {
            Some(row) => {
                row.tokens = row.tokens.saturating_add(added.tokens);
                row.cost = MicroUsd(row.cost.0.saturating_add(added.cost.0));
                row.cost_incomplete |= added.cost_incomplete;
            }
            None => self.by_model.push_back(added),
        }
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

        usage.record(
            call(tokens(100, 40, 10), CallCost::Billed(MicroUsd(300)), None),
            None,
        );
        usage.record(
            call(tokens(50, 0, 5), CallCost::Estimated(MicroUsd(200)), None),
            None,
        );

        assert_eq!(usage.tokens, tokens(150, 40, 15));
        assert_eq!(usage.cost, MicroUsd(500));
        assert!(!usage.cost_incomplete);
    }

    #[test]
    fn record_with_unknown_cost_flags_incomplete_and_adds_no_cost() {
        let mut usage = SessionUsage::default();

        usage.record(call(tokens(100, 0, 10), CallCost::Unknown, None), None);

        assert_eq!(usage.tokens, tokens(100, 0, 10));
        assert_eq!(usage.cost, MicroUsd(0));
        assert!(usage.cost_incomplete);
    }

    #[test]
    fn record_replaces_last_call() {
        let mut usage = SessionUsage::default();

        usage.record(
            call(tokens(100, 0, 10), CallCost::Unknown, Some(1_000)),
            None,
        );
        usage.record(call(tokens(300, 0, 20), CallCost::Unknown, None), None);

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
        parent.record(
            call(
                tokens(100, 0, 10),
                CallCost::Billed(MicroUsd(100)),
                Some(1_000),
            ),
            None,
        );
        let last_call = parent.last_call;
        let mut child = SessionUsage::default();
        child.record(
            call(tokens(5_000, 200, 900), CallCost::Unknown, Some(200_000)),
            None,
        );
        child.record(
            call(tokens(1, 0, 1), CallCost::Estimated(MicroUsd(50)), None),
            None,
        );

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

        recorded.record(call(tokens(0, 0, 0), CallCost::Unknown, None), None);
        let mut child = SessionUsage::default();
        child.record(call(tokens(1, 0, 1), CallCost::Unknown, None), None);
        absorbed.absorb(child);

        assert!(!recorded.is_empty());
        assert!(!absorbed.is_empty());
    }

    fn model(id: &str) -> ModelId {
        id.parse().unwrap()
    }

    fn row(id: &str, tokens: TokenCounts, cost: u64, cost_incomplete: bool) -> ModelUsage {
        ModelUsage {
            model: model(id),
            tokens,
            cost: MicroUsd(cost),
            cost_incomplete,
        }
    }

    fn rows(usage: &SessionUsage) -> Vec<ModelUsage> {
        usage.by_model.iter().cloned().collect()
    }

    fn record(usage: &mut SessionUsage, id: &str, input: u64, cost: CallCost) {
        usage.record(call(tokens(input, 0, 1), cost, None), Some(&model(id)));
    }

    #[test]
    fn record_keeps_a_row_per_model_in_first_use_order() {
        let mut usage = SessionUsage::default();

        record(&mut usage, "openai/b", 10, CallCost::Billed(MicroUsd(100)));
        record(&mut usage, "openai/a", 20, CallCost::Unknown);
        record(&mut usage, "openai/b", 30, CallCost::Estimated(MicroUsd(5)));

        assert_eq!(
            rows(&usage),
            [
                row("openai/b", tokens(40, 0, 2), 105, false),
                row("openai/a", tokens(20, 0, 1), 0, true),
            ]
        );
        assert_eq!(usage.tokens, tokens(60, 0, 3));
        assert_eq!(usage.cost, MicroUsd(105));
        assert_eq!(usage.unattributed(), None);
    }

    #[test]
    fn absorb_merges_the_childs_rows_by_model() {
        let mut parent = SessionUsage::default();
        record(&mut parent, "openai/a", 10, CallCost::Billed(MicroUsd(100)));
        let mut child = SessionUsage::default();
        record(&mut child, "openai/b", 20, CallCost::Billed(MicroUsd(200)));
        record(&mut child, "openai/a", 30, CallCost::Unknown);

        parent.absorb(child);

        assert_eq!(
            rows(&parent),
            [
                row("openai/a", tokens(40, 0, 2), 100, true),
                row("openai/b", tokens(20, 0, 1), 200, false),
            ]
        );
        assert_eq!(parent.unattributed(), None);
    }

    #[test]
    fn unattributed_is_what_no_row_covers() {
        let mut usage = SessionUsage::default();
        usage.record(
            call(tokens(7, 3, 2), CallCost::Billed(MicroUsd(40)), None),
            None,
        );
        record(&mut usage, "openai/a", 10, CallCost::Billed(MicroUsd(100)));

        assert_eq!(
            usage.unattributed(),
            Some(UnattributedUsage {
                tokens: tokens(7, 3, 2),
                cost: MicroUsd(40),
                cost_incomplete: false,
            })
        );
    }

    #[test]
    fn unattributed_cost_is_incomplete_whenever_the_total_is() {
        let mut usage = SessionUsage::default();
        usage.record(call(tokens(7, 0, 2), CallCost::Unknown, None), None);
        record(&mut usage, "openai/a", 10, CallCost::Billed(MicroUsd(100)));
        assert!(usage.unattributed().unwrap().cost_incomplete);

        record(&mut usage, "openai/b", 10, CallCost::Unknown);
        assert!(usage.unattributed().unwrap().cost_incomplete);
    }

    #[test]
    fn an_incomplete_flag_alone_makes_no_unattributed_row() {
        let mut usage = SessionUsage::default();

        usage.record(call(tokens(0, 0, 0), CallCost::Unknown, None), None);

        assert_eq!(usage.unattributed(), None);
        assert_eq!(SessionUsage::default().unattributed(), None);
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
