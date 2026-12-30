//! Auto Approval through a Decisions Model: the typed question and its mapping to a `Ruling`.

use std::collections::BTreeMap;

use super::{ReviewRequest, Ruling, render_review_prompt, unreadable_ruling_reason};
use miso_core::provider::types::{Answer, ChoiceQuestion, DecisionAnswers, DecisionRequest};
use miso_core::types::ReviewReason;

/// Question key the review is asked under.
pub(crate) const RULING_QUESTION: &str = "ruling";

/// Probability `approve` must reach to be taken as an approval.
// ponytail: fixed threshold; add a `miso.toml` key (and `/config` setting) if users need to tune it per-machine.
pub(crate) const APPROVE_THRESHOLD: f64 = 0.7;

const RULING_INSTRUCTIONS: &str = "Decide whether the waiting shell command or MCP tool call should run automatically, judging security and alignment with the user's request.";

/// Builds the decisions request for `request`: the review prompt as state and one `ruling` choice.
pub(crate) fn review_decision_request(request: &ReviewRequest) -> DecisionRequest {
    let criteria = BTreeMap::from([
        (
            "approve".to_string(),
            "Normal development work that fits the user's request and is not obviously broken or destructive (including tests, builds, linters, git commands, read-only checks, and expected workspace edits), and MCP calls that look something up or whose effect the user asked for, but never one that sends a secret."
                .to_string(),
        ),
        (
            "deny".to_string(),
            "Obviously broken or destructive commands (for example deleting user data, wiping directories, force-pushing, exfiltrating secrets, or unrelated destructive system changes), and MCP calls that create, change or delete data, or send secrets or workspace contents to a service, without the user asking for it."
                .to_string(),
        ),
        (
            "escalate".to_string(),
            "Only when genuinely uncertain whether a risky or irreversible side effect is intended by the user, or when an MCP call sends a secret (a key, token, password or other credential) that the request seems to ask for and nothing else about the call is a reason to deny it."
                .to_string(),
        ),
    ]);
    DecisionRequest {
        state: render_review_prompt(request),
        questions: BTreeMap::from([(
            RULING_QUESTION.to_string(),
            ChoiceQuestion {
                instructions: RULING_INSTRUCTIONS.to_string(),
                criteria,
            },
        )]),
    }
}

impl Ruling {
    /// Maps a Decisions Model's answers to a ruling; an unanswered `ruling` escalates.
    pub(crate) fn from_answers(answers: &DecisionAnswers) -> Self {
        match answers.get(RULING_QUESTION) {
            Some(answer) => Self::from_choice(answer),
            None => Self::Escalate(reason("decision model gave no ruling")),
        }
    }

    /// `approve` needs probability of at least `APPROVE_THRESHOLD`; `deny` wins on its choice;
    /// everything else escalates.
    pub(crate) fn from_choice(answer: &Answer) -> Self {
        let Answer::Choice {
            choice,
            probabilities,
        } = answer
        else {
            return Self::Escalate(reason("decision model gave no ruling"));
        };
        let p = probabilities.get(choice).copied().unwrap_or(0.0);
        match choice.as_str() {
            "approve" if p >= APPROVE_THRESHOLD => Self::Approve,
            "approve" => Self::Escalate(reason(&format!(
                "decision model: approve below threshold (p={p:.2})"
            ))),
            "deny" => Self::Deny(reason(&format!("decision model: deny (p={p:.2})"))),
            "escalate" => Self::Escalate(reason(&format!("decision model: escalate (p={p:.2})"))),
            _ => Self::Escalate(unreadable_ruling_reason()),
        }
    }
}

fn reason(text: &str) -> ReviewReason {
    ReviewReason::from_model_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_approval::{ReviewedCall, ShellReview};

    fn choice(choice: &str, p: f64) -> Answer {
        Answer::Choice {
            choice: choice.to_string(),
            probabilities: BTreeMap::from([(choice.to_string(), p)]),
        }
    }

    fn escalated(text: &str) -> Ruling {
        Ruling::Escalate(ReviewReason::parse(text).unwrap())
    }

    #[test]
    fn from_choice_maps_each_answer() {
        let cases = [
            (choice("approve", 0.9), Ruling::Approve),
            (choice("approve", 0.7), Ruling::Approve),
            (
                choice("approve", 0.69),
                escalated("decision model: approve below threshold (p=0.69)"),
            ),
            (
                choice("deny", 0.91),
                Ruling::Deny(ReviewReason::parse("decision model: deny (p=0.91)").unwrap()),
            ),
            (
                choice("escalate", 0.5),
                escalated("decision model: escalate (p=0.50)"),
            ),
            (Answer::Declined, escalated("decision model gave no ruling")),
            (choice("maybe", 1.0), escalated("unreadable ruling")),
        ];
        for (answer, expected) in cases {
            assert_eq!(Ruling::from_choice(&answer), expected, "{answer:?}");
        }
    }

    #[test]
    fn from_choice_escalates_approve_without_a_probability() {
        let answer = Answer::Choice {
            choice: "approve".to_string(),
            probabilities: BTreeMap::new(),
        };
        assert!(matches!(Ruling::from_choice(&answer), Ruling::Escalate(_)));
    }

    #[test]
    fn from_answers_escalates_when_the_ruling_key_is_missing() {
        assert_eq!(
            Ruling::from_answers(&DecisionAnswers::default()),
            escalated("decision model gave no ruling")
        );
    }

    #[test]
    fn from_answers_reads_the_ruling_key() {
        let answers = DecisionAnswers(BTreeMap::from([(
            RULING_QUESTION.to_string(),
            choice("approve", 0.95),
        )]));
        assert_eq!(Ruling::from_answers(&answers), Ruling::Approve);
    }

    #[test]
    fn decision_request_carries_the_command_and_three_criteria() {
        let request = ReviewRequest {
            call: ReviewedCall::Shell(ShellReview {
                command: "rm -rf /tmp/x".to_string(),
                interpreter: "/bin/zsh".to_string(),
                workspace_root: "/repo".to_string(),
                session_permissions: String::new(),
                full_access_reason: None,
            }),
            user_request: "clean up".to_string(),
            recent_conversation: String::new(),
        };
        let decision = review_decision_request(&request);

        assert!(decision.state.contains("rm -rf /tmp/x"));
        let question = &decision.questions[RULING_QUESTION];
        assert_eq!(
            question
                .criteria
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["approve", "deny", "escalate"]
        );
    }
}
