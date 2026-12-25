//! What quitting Fullscreen Mode leaves in the shell: the logo, the command that reopens the
//! Session and its usage, as plain text with no colour or escape codes.

use uuid::Uuid;

use crate::agent::types::{Session, SessionUsage};
use crate::ui::views::banner::LOGO;
use crate::ui::views::footer::{SEPARATOR, format_cached, format_cost, format_totals};

/// A root Session `miso --resume` can reopen, with its usage, Subagents included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResumableSession {
    pub id: Uuid,
    pub usage: SessionUsage,
}

impl ResumableSession {
    /// None for a root with no turns, as it then has no Session Log.
    pub(crate) fn of(root: &Session) -> Option<Self> {
        (!root.is_root_without_turns()).then(|| Self {
            id: root.id(),
            usage: root.usage_with_running_subagents(),
        })
    }
}

/// The summary's lines. The usage reads as in the Status Bar; with none, its line is left out.
pub(crate) fn lines(session: &ResumableSession) -> Vec<String> {
    let mut lines: Vec<String> = LOGO.map(String::from).into();
    lines.push(String::new());
    // review-decision: the label says "Continue", but the command opens a Session by its id, which `CONTEXT.md` calls Resume — the approved fullscreen design (story 8) gives this line word for word. Reconsider if story 8 changes.
    lines.push(format!("Continue  miso --resume {}", session.id));
    let usage = &session.usage;
    if !usage.is_empty() {
        let parts: Vec<String> = [
            Some(format_totals(usage)),
            Some(format_cached(usage)),
            format_cost(usage),
        ]
        .into_iter()
        .flatten()
        .collect();
        lines.push(format!("Usage     {}", parts.join(SEPARATOR)));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        CallCost, CallUsage, ContextFill, Turn, UserTurn, UserTurnStatus, apply_certain_decider,
    };
    use crate::ui::store::test_support::child_with_outcome;

    const ID: &str = "123e4567-e89b-12d3-a456-426614174000";

    fn usage(input: u64, cached: u64, output: u64, micro_usd: u64) -> SessionUsage {
        let mut usage = SessionUsage::default();
        usage.tokens.input = input;
        usage.tokens.cached = cached;
        usage.tokens.output = output;
        usage.cost.0 = micro_usd;
        usage
    }

    fn summary(usage: SessionUsage) -> Vec<String> {
        lines(&ResumableSession {
            id: ID.parse().unwrap(),
            usage,
        })
    }

    /// The summary of a Session that has used nothing.
    const WITHOUT_USAGE: [&str; 8] = [
        "███╗   ███╗██╗███████╗ ██████╗",
        "████╗ ████║██║██╔════╝██╔═══██╗",
        "██╔████╔██║██║███████╗██║   ██║",
        "██║╚██╔╝██║██║╚════██║██║   ██║",
        "██║ ╚═╝ ██║██║███████║╚██████╔╝",
        "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝",
        "",
        "Continue  miso --resume 123e4567-e89b-12d3-a456-426614174000",
    ];

    #[test]
    fn the_summary_shows_the_logo_the_resume_command_and_the_usage() {
        let mut expected = WITHOUT_USAGE.to_vec();
        expected.push("Usage     ↑27.5k ↓200 · ⟳45.5k · $0.42");

        assert_eq!(summary(usage(27_500, 45_500, 200, 420_000)), expected);
    }

    #[test]
    fn a_session_that_used_nothing_has_no_usage_line() {
        assert_eq!(summary(SessionUsage::default()), WITHOUT_USAGE);
    }

    #[test]
    fn an_unknown_cost_is_left_out_and_a_partial_one_marked() {
        let line = |micro_usd| {
            let mut usage = usage(100, 0, 20, micro_usd);
            usage.cost_incomplete = true;
            summary(usage).pop().unwrap()
        };

        assert_eq!(line(0), "Usage     ↑100 ↓20 · ⟳0");
        assert_eq!(line(420_000), "Usage     ↑100 ↓20 · ⟳0 · $0.42+");
    }

    fn with_a_turn() -> Session {
        let mut session = Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                chrono::Utc::now(),
                &["hi"],
                UserTurnStatus::Done,
            )));
        session
    }

    /// Records one call, naming the provider's types only through a default `SessionUsage`.
    fn record(session: &mut Session, input: u64, output: u64) {
        let mut call = CallUsage {
            tokens: SessionUsage::default().tokens,
            cost: CallCost::Unknown,
            context: ContextFill {
                used: 0,
                window: None,
            },
        };
        call.tokens.input = input;
        call.tokens.output = output;
        apply_certain_decider(session, |session| session.record_usage(call));
    }

    #[test]
    fn a_session_with_no_turns_cannot_be_resumed() {
        assert_eq!(ResumableSession::of(&Session::default()), None);
    }

    #[test]
    fn a_resumable_session_carries_what_its_running_subagents_used_too() {
        let mut root = with_a_turn();
        record(&mut root, 500, 20);
        let mut child = child_with_outcome(&root, "general", None);
        record(&mut child, 1_000, 100);
        root.live_mut().put_child(child);

        let resumable = ResumableSession::of(&root).unwrap();

        assert_eq!(resumable.id, root.id());
        assert_eq!(resumable.usage.tokens.input, 1_500);
        assert_eq!(resumable.usage.tokens.output, 120);
    }
}
