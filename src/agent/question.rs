use crate::miso_core::tool::ToolError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const MAX_QUESTIONS: usize = 10;
pub const MAX_OPTIONS: usize = 10;
pub const MAX_QUESTION_CHARS: usize = 2_000;
pub const MAX_LABEL_CHARS: usize = 120;
pub const MAX_DESCRIPTION_CHARS: usize = 500;
pub const MAX_ID_HEADER_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionRequest {
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Submitted selections contain no client-supplied canonical labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionSelection {
    Option {
        option_index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    None {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionReply {
    Answered {
        answers: BTreeMap<String, QuestionSelection>,
    },
    Declined {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionAnswer {
    Option {
        option_index: usize,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    None {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Skipped {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionResult {
    Answered {
        answers: BTreeMap<String, QuestionAnswer>,
    },
    Declined {},
}

impl QuestionRequest {
    /// Checks the live input limits once; the result is the only request type the
    /// agent-to-UI channel carries.
    pub fn validated(self) -> Result<ValidatedQuestionRequest, ToolError> {
        self.validate()?;
        Ok(ValidatedQuestionRequest(self))
    }

    fn validate(&self) -> Result<(), ToolError> {
        self.validate_structure()?;
        if self.questions.len() > MAX_QUESTIONS {
            return Err(invalid("questions must contain at most 10 items"));
        }
        for question in &self.questions {
            check_length(&question.id, MAX_ID_HEADER_CHARS, "question ID")?;
            check_length(
                question.header.as_deref().unwrap_or_default(),
                MAX_ID_HEADER_CHARS,
                "question header",
            )?;
            check_length(&question.question, MAX_QUESTION_CHARS, "question text")?;
            if question.options.len() > MAX_OPTIONS {
                return Err(invalid("options must contain at most 10 items"));
            }
            for option in &question.options {
                check_length(&option.label, MAX_LABEL_CHARS, "option label")?;
                check_length(
                    option.description.as_deref().unwrap_or_default(),
                    MAX_DESCRIPTION_CHARS,
                    "option description",
                )?;
            }
        }
        Ok(())
    }

    /// Stored history predates input limits and must remain readable in full.
    pub(crate) fn validate_structure(&self) -> Result<(), ToolError> {
        let mut ids = HashSet::new();
        if self.questions.is_empty() {
            return Err(invalid("at least one question is required"));
        }
        for question in &self.questions {
            if question.id.trim().is_empty() || !ids.insert(&question.id) {
                return Err(invalid("question IDs must be nonblank and unique"));
            }
            if question.question.trim().is_empty()
                || question.options.is_empty()
                || question
                    .options
                    .iter()
                    .any(|option| option.label.trim().is_empty())
            {
                return Err(invalid("each question requires text and nonblank options"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many question calls this thread has parsed, for the parse-once test.
#[cfg(test)]
pub(crate) fn parse_count_for_test() -> usize {
    PARSES.with(std::cell::Cell::get)
}

/// Parses and validates the arguments of a `question` call.
pub(crate) fn parse_request(arguments: &str) -> Result<ValidatedQuestionRequest, ToolError> {
    #[cfg(test)]
    PARSES.with(|count| count.set(count.get() + 1));
    let request: QuestionRequest =
        serde_json::from_str(arguments).map_err(|error| invalid(&error.to_string()))?;
    request.validated()
}

impl QuestionResult {
    /// What the model reads for this answer: the result as structured data.
    pub(crate) fn into_tool_result(self) -> crate::miso_core::tool::ToolResult {
        crate::miso_core::tool::ToolResult::from_execution(
            Ok(crate::miso_core::tool::ToolOutput {
                data: Some(Box::new(serde_json::json!(self))),
                ..crate::miso_core::tool::ToolOutput::default()
            }),
            true,
        )
    }
}

/// A `QuestionRequest` that passed live input limits. Stored history keeps the
/// lenient `QuestionRequest`; only fresh requests are wrapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedQuestionRequest(QuestionRequest);

impl std::ops::Deref for ValidatedQuestionRequest {
    type Target = QuestionRequest;

    fn deref(&self) -> &QuestionRequest {
        &self.0
    }
}

impl ValidatedQuestionRequest {
    pub fn normalize(&self, reply: QuestionReply) -> Result<QuestionResult, ToolError> {
        let QuestionReply::Answered { mut answers } = reply else {
            return Ok(QuestionResult::Declined {});
        };
        if answers.len() != self.questions.len() {
            return Err(invalid(
                "answers must include exactly the requested question IDs",
            ));
        }
        let mut normalized = BTreeMap::new();
        for question in &self.questions {
            let answer = match answers
                .remove(&question.id)
                .ok_or_else(|| invalid("missing question answer"))?
            {
                QuestionSelection::Option { option_index, note } => {
                    let option = question
                        .options
                        .get(option_index)
                        .ok_or_else(|| invalid("invalid option index"))?;
                    QuestionAnswer::Option {
                        option_index,
                        label: option.label.clone(),
                        note: normalize_note(note)?,
                    }
                }
                QuestionSelection::None { note } => QuestionAnswer::None {
                    note: normalize_note(note)?,
                },
            };
            normalized.insert(question.id.clone(), answer);
        }
        Ok(QuestionResult::Answered {
            answers: normalized,
        })
    }
}

fn check_length(text: &str, max: usize, field: &str) -> Result<(), ToolError> {
    if text.chars().nth(max).is_some() {
        return Err(invalid(&format!(
            "{field} must contain at most {max} characters"
        )));
    }
    Ok(())
}

fn normalize_note(note: Option<String>) -> Result<Option<String>, ToolError> {
    crate::agent::types::normalize_note(note).map_err(|err| invalid(&err.to_string()))
}

fn invalid(message: &str) -> ToolError {
    ToolError::failure("invalid_arguments", message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_limits_accept_boundary_and_reject_overflow() {
        let mut r = request();
        r.questions.truncate(1);
        r.questions[0].id = "é".repeat(64);
        r.questions[0].header = Some("é".repeat(64));
        r.questions[0].question = "é".repeat(2_000);
        r.questions[0].options = vec![
            QuestionOption {
                label: "é".repeat(120),
                description: Some("é".repeat(500)),
            };
            10
        ];
        assert!(r.validate().is_ok());
        for field in 0..6 {
            let mut over = r.clone();
            let q = &mut over.questions[0];
            match field {
                0 => q.id.push('x'),
                1 => q.header.as_mut().unwrap().push('x'),
                2 => q.question.push('x'),
                3 => q.options[0].label.push('x'),
                4 => q.options[0].description.as_mut().unwrap().push('x'),
                _ => q.options.push(q.options[0].clone()),
            }
            assert!(over.validate().is_err(), "field {field}");
        }
        r.questions = (0..10)
            .map(|i| {
                let mut q = r.questions[0].clone();
                q.id = i.to_string();
                q
            })
            .collect();
        assert!(r.validate().is_ok());
        let mut extra = r.questions[0].clone();
        extra.id = "extra".into();
        r.questions.push(extra);
        assert!(r.validate().is_err());
    }

    #[test]
    fn question_notes_share_composer_character_limit() {
        let mut r = request();
        r.questions.truncate(1);
        for kind in ["option", "none"] {
            for count in [32_000, 32_001] {
                let mut answer = json!({"kind":kind, "note":"é".repeat(count)});
                if kind == "option" {
                    answer["option_index"] = json!(0);
                }
                let reply = serde_json::from_value(
                    json!({"outcome":"answered", "answers":{r.questions[0].id.clone():answer}}),
                )
                .unwrap();
                assert_eq!(
                    r.clone().validated().unwrap().normalize(reply).is_ok(),
                    count == 32_000
                );
            }
        }
    }
    use serde_json::json;

    fn request() -> QuestionRequest {
        serde_json::from_value(json!({"questions": [
            {"id":"language", "header":"Language", "question":"Which language?",
             "options":[{"label":"Rust", "description":"Existing code"}]},
            {"id":"scope", "question":"Which scope?", "options":[{"label":"Small"}]},
            {"id":"later", "question":"When?", "options":[{"label":"Now"}]}
        ]}))
        .unwrap()
    }

    #[test]
    fn question_request_rejects_empty_blank_and_duplicate_fields() {
        let valid = request();
        assert!(valid.validate().is_ok());
        let mut invalid = vec![];
        let mut r = valid.clone();
        r.questions.clear();
        invalid.push(r);
        let mut r = valid.clone();
        r.questions[0].id = " \n".into();
        invalid.push(r);
        let mut r = valid.clone();
        r.questions[0].question = "\t".into();
        invalid.push(r);
        let mut r = valid.clone();
        r.questions[0].options.clear();
        invalid.push(r);
        let mut r = valid.clone();
        r.questions[0].options[0].label = " ".into();
        invalid.push(r);
        let mut r = valid.clone();
        r.questions[1].id = r.questions[0].id.clone();
        invalid.push(r);
        for r in invalid {
            assert!(r.validate().is_err(), "{r:?}");
        }
    }

    #[test]
    fn question_answers_normalize_labels_notes_and_all_variants() {
        let reply: QuestionReply =
            serde_json::from_value(json!({"outcome":"answered", "answers": {
                "language":{"kind":"option", "option_index":0, "note":"  keep it\n "},
                "scope":{"kind":"none", "note":" \t"}, "later":{"kind":"none"}
            }}))
            .unwrap();
        let result = request().validated().unwrap().normalize(reply).unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"outcome":"answered", "answers": {
                "language":{"kind":"option", "option_index":0, "label":"Rust", "note":"keep it"},
                "scope":{"kind":"none"}, "later":{"kind":"none"}
            }})
        );
        let result = request()
            .validated()
            .unwrap()
            .normalize(QuestionReply::Declined {})
            .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"outcome":"declined"})
        );
    }

    #[test]
    fn question_answers_reject_bad_coverage_indices_and_discarded_content() {
        let valid = json!({"outcome":"answered", "answers": {
            "language":{"kind":"option", "option_index":0},
            "scope":{"kind":"none", "note":" alternative "}, "later":{"kind":"none"}
        }});
        let mut missing = valid.clone();
        missing["answers"].as_object_mut().unwrap().remove("scope");
        let mut unknown = valid.clone();
        unknown["answers"]["unknown"] = json!({"kind":"none"});
        let mut index = valid.clone();
        index["answers"]["language"]["option_index"] = json!(1);
        for value in [missing, unknown, index] {
            assert!(
                request()
                    .validated()
                    .unwrap()
                    .normalize(serde_json::from_value(value).unwrap())
                    .is_err()
            );
        }
        for value in [
            json!({"outcome":"declined", "answers":{}}),
            json!({"outcome":"answered", "answers":{"later":{"kind":"bogus", "note":"discard"}}}),
            json!({"outcome":"answered", "answers":{"language":{"kind":"option", "option_index":0, "label":"forged"}}}),
        ] {
            assert!(serde_json::from_value::<QuestionReply>(value).is_err());
        }
        assert_eq!(
            serde_json::to_value(
                request()
                    .validated()
                    .unwrap()
                    .normalize(serde_json::from_value(valid).unwrap())
                    .unwrap()
            )
            .unwrap()["answers"]["scope"]["note"],
            "alternative"
        );
    }
}
