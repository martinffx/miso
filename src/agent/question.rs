use super::protocol::{AgentError, AgentEvent, QuestionEvent, QuestionId, QuestionResponse};
use super::types::{Session, ToolItemStatus};
use crate::tool::{ToolContext, ToolError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub const MAX_QUESTIONS: usize = 10;
pub const MAX_OPTIONS: usize = 10;
pub const MAX_QUESTION_CHARS: usize = 2_000;
pub const MAX_LABEL_CHARS: usize = 120;
pub const MAX_DESCRIPTION_CHARS: usize = 500;
pub const MAX_ID_HEADER_CHARS: usize = 64;

#[derive(Clone)]
pub struct QuestionClient {
    requests: mpsc::Sender<QuestionMessage>,
}

pub struct QuestionMessage {
    pub(crate) item_id: Uuid,
    pub(crate) request: ValidatedQuestionRequest,
    pub(crate) reply: oneshot::Sender<Result<QuestionResult, ToolError>>,
}

impl QuestionClient {
    pub fn channel() -> (Self, mpsc::Receiver<QuestionMessage>) {
        let (requests, receiver) = mpsc::channel(1);
        (Self { requests }, receiver)
    }

    pub(crate) async fn ask(
        &self,
        request: ValidatedQuestionRequest,
        context: &ToolContext,
    ) -> Result<QuestionResult, ToolError> {
        let (reply, response) = oneshot::channel();
        let message = QuestionMessage {
            item_id: context.item_id,
            request,
            reply,
        };
        tokio::select! {
            biased;
            _ = context.cancelled() => return Err(ToolError::cancelled()),
            sent = self.requests.send(message) => sent.map_err(|_| unavailable())?,
        }
        tokio::select! {
            biased;
            _ = context.cancelled() => Err(ToolError::cancelled()),
            result = response => result.map_err(|_| unavailable())?,
        }
    }
}

fn unavailable() -> ToolError {
    ToolError::failure("runtime_unavailable", "question interaction is unavailable")
}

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
    Skipped {},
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
                QuestionSelection::Skipped {} => QuestionAnswer::Skipped {},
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
    if note
        .as_deref()
        .is_some_and(|note| !crate::input_limits::input_fits(note))
    {
        return Err(invalid(crate::input_limits::INPUT_LIMIT_ERROR));
    }
    Ok(note
        .map(|note| note.trim().to_owned())
        .filter(|note| !note.is_empty()))
}

fn invalid(message: &str) -> ToolError {
    ToolError::failure("invalid_arguments", message)
}

struct PendingQuestion {
    id: QuestionId,
    request: ValidatedQuestionRequest,
    reply: Option<oneshot::Sender<Result<QuestionResult, ToolError>>>,
    presented: bool,
}

/// Agent-owned waiters outlive submission until the common persistence path settles the call.
pub(crate) struct QuestionService {
    pub(crate) requests: Option<mpsc::Receiver<QuestionMessage>>,
    pending: VecDeque<PendingQuestion>,
    events: VecDeque<QuestionEvent>,
}

impl QuestionService {
    pub(crate) fn new(requests: Option<mpsc::Receiver<QuestionMessage>>) -> Self {
        Self {
            requests,
            pending: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    pub(crate) async fn receive(&mut self) -> Option<QuestionMessage> {
        match &mut self.requests {
            Some(requests) => requests.recv().await,
            None => std::future::pending().await,
        }
    }

    pub(crate) fn register(&mut self, session: &Session, message: QuestionMessage) {
        if message.reply.is_closed() {
            return;
        }
        let id = QuestionId {
            session_id: session.id(),
            tool_item_id: message.item_id,
        };
        if session.tool_item_status(message.item_id) != Some(ToolItemStatus::Running)
            || self.pending.iter().any(|pending| pending.id == id)
        {
            let _ = message.reply.send(Err(unavailable()));
            return;
        }
        self.pending.push_back(PendingQuestion {
            id,
            request: message.request,
            reply: Some(message.reply),
            presented: false,
        });
        self.present_next();
    }

    fn present_next(&mut self) {
        if let Some(pending) = self.pending.front()
            && !pending.presented
            && !self.events.iter().any(
                |event| matches!(event, QuestionEvent::Presented { id, .. } if *id == pending.id),
            )
        {
            self.events.push_back(QuestionEvent::Presented {
                id: pending.id,
                request: pending.request.clone(),
            });
        }
    }

    pub(crate) fn respond(&mut self, response: QuestionResponse) {
        let id = response.id;
        let result = self.submit(response);
        if let Err(error) = result {
            self.events.push_back(QuestionEvent::Failed {
                id,
                error: AgentError::Other(error.to_string()),
            });
        }
    }

    fn submit(&mut self, response: QuestionResponse) -> Result<(), ToolError> {
        let pending = self
            .pending
            .front_mut()
            .filter(|pending| pending.id == response.id && pending.presented)
            .ok_or_else(unavailable)?;
        if pending
            .reply
            .as_ref()
            .is_none_or(oneshot::Sender::is_closed)
        {
            return Err(unavailable());
        }
        let result = pending.request.normalize(response.reply)?;
        if let Some(reply) = pending.reply.take() {
            reply.send(Ok(result)).map_err(|_| unavailable())?;
        }
        Ok(())
    }

    /// Called only after a successful Agent iteration, including its required writes.
    pub(crate) fn reconcile(&mut self, session: &Session) {
        self.pending.retain(|pending| {
            let status = (pending.id.session_id == session.id())
                .then(|| session.tool_item_status(pending.id.tool_item_id))
                .flatten();
            if status == Some(ToolItemStatus::Running) {
                return true;
            }
            self.events.retain(
                |event| !matches!(event, QuestionEvent::Presented { id, .. } if *id == pending.id),
            );
            if pending.presented {
                self.events
                    .push_back(if status == Some(ToolItemStatus::Completed) {
                        QuestionEvent::Completed { id: pending.id }
                    } else {
                        QuestionEvent::Withdrawn { id: pending.id }
                    });
            }
            false
        });
        self.present_next();
    }

    pub(crate) fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    pub(crate) fn deliver(&mut self, permit: mpsc::Permit<'_, AgentEvent>) {
        if let Some(event) = self.events.pop_front() {
            if let QuestionEvent::Presented { id, .. } = &event
                && let Some(pending) = self.pending.front_mut().filter(|pending| pending.id == *id)
            {
                pending.presented = true;
            }
            permit.send(AgentEvent::Question(event));
        }
    }

    pub(crate) async fn finish(
        &mut self,
        session: &Session,
        result: &Result<(), AgentError>,
        events: &mpsc::Sender<AgentEvent>,
    ) {
        if let Err(error) = result {
            self.events.clear();
            for pending in &self.pending {
                if pending.presented {
                    self.events.push_back(QuestionEvent::Failed {
                        id: pending.id,
                        error: error.clone(),
                    });
                }
            }
        } else {
            self.reconcile(session);
        }
        self.pending.clear();
        self.requests.take();
        while self.has_events() {
            match events.reserve().await {
                Ok(permit) => self.deliver(permit),
                Err(_) => break,
            }
        }
    }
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
                "scope":{"kind":"none", "note":" \t"}, "later":{"kind":"skipped"}
            }}))
            .unwrap();
        let result = request().validated().unwrap().normalize(reply).unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"outcome":"answered", "answers": {
                "language":{"kind":"option", "option_index":0, "label":"Rust", "note":"keep it"},
                "scope":{"kind":"none"}, "later":{"kind":"skipped"}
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
            "scope":{"kind":"none", "note":" alternative "}, "later":{"kind":"skipped"}
        }});
        let mut missing = valid.clone();
        missing["answers"].as_object_mut().unwrap().remove("scope");
        let mut unknown = valid.clone();
        unknown["answers"]["unknown"] = json!({"kind":"skipped"});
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
            json!({"outcome":"answered", "answers":{"later":{"kind":"skipped", "note":"discard"}}}),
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
    fn running_question(
        session: &mut Session,
        name: &str,
    ) -> (
        QuestionMessage,
        oneshot::Receiver<Result<QuestionResult, ToolError>>,
    ) {
        let request = request();
        let item_id = session
            .append_provider_tool_call(
                name,
                name,
                "question",
                serde_json::to_string(&request).unwrap(),
            )
            .unwrap();
        session
            .prepare_provider_tool(
                item_id,
                crate::tool::GateRequest::new(serde_json::to_value(&request).unwrap()),
            )
            .unwrap();
        session.start_provider_tool_item(item_id).unwrap();
        let (reply, receiver) = oneshot::channel();
        (
            QuestionMessage {
                item_id,
                request: request.validated().unwrap(),
                reply,
            },
            receiver,
        )
    }

    #[tokio::test]
    async fn question_service_presents_arrival_order_and_settles_each_reply_once() {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let (first, mut first_reply) = running_question(&mut session, "first");
        let (second, mut second_reply) = running_question(&mut session, "second");
        let first_id = QuestionId {
            session_id: session.id(),
            tool_item_id: first.item_id,
        };
        let second_id = QuestionId {
            session_id: session.id(),
            tool_item_id: second.item_id,
        };
        let mut service = QuestionService::new(None);
        let (events, mut receiver) = mpsc::channel(4);
        // Arrival order intentionally differs from Tool Item order.
        service.register(&session, second);
        service.register(&session, first);
        assert_eq!(service.pending.len(), 2);
        service.deliver(events.reserve().await.unwrap());
        assert!(
            matches!(receiver.recv().await, Some(AgentEvent::Question(QuestionEvent::Presented { id, .. })) if id == second_id)
        );
        assert!(!service.has_events());
        service.respond(QuestionResponse {
            id: first_id,
            reply: QuestionReply::Declined {},
        });
        assert!(first_reply.try_recv().is_err());
        assert!(second_reply.try_recv().is_err());
        service.deliver(events.reserve().await.unwrap());
        assert!(
            matches!(receiver.recv().await, Some(AgentEvent::Question(QuestionEvent::Failed { id, .. })) if id == first_id)
        );
        service.respond(QuestionResponse {
            id: second_id,
            reply: QuestionReply::Declined {},
        });
        assert_eq!(
            second_reply.await.unwrap().unwrap(),
            QuestionResult::Declined {}
        );
        service.respond(QuestionResponse {
            id: second_id,
            reply: QuestionReply::Declined {},
        });
        service.deliver(events.reserve().await.unwrap());
        assert!(
            matches!(receiver.recv().await, Some(AgentEvent::Question(QuestionEvent::Failed { id, .. })) if id == second_id)
        );
        // Answer delivery alone cannot present the next questionnaire.
        service.reconcile(&session);
        assert!(!service.has_events());
        session
            .settle_provider_tool(
                second_id.tool_item_id,
                crate::tool::ToolResult::from_execution(
                    Ok(crate::tool::ToolOutput::default()),
                    true,
                ),
            )
            .unwrap();
        service.reconcile(&session);
        service.deliver(events.reserve().await.unwrap());
        assert_eq!(
            receiver.recv().await,
            Some(AgentEvent::Question(QuestionEvent::Completed {
                id: second_id
            }))
        );
        service.deliver(events.reserve().await.unwrap());
        assert!(
            matches!(receiver.recv().await, Some(AgentEvent::Question(QuestionEvent::Presented { id, .. })) if id == first_id)
        );
    }

    #[tokio::test]
    async fn question_service_cancellation_removes_undelivered_presentations() {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let (message, reply) = running_question(&mut session, "first");
        let mut service = QuestionService::new(None);
        let (events, _receiver) = mpsc::channel(1);
        events
            .try_send(AgentEvent::SessionSnapshot(session.clone()))
            .unwrap();
        service.register(&session, message);
        assert!(events.try_reserve().is_err());
        assert!(service.has_events());
        session.interrupt_open_tool_items();
        service.reconcile(&session);
        assert!(!service.has_events());
        assert!(service.pending.is_empty());
        assert!(reply.await.is_err());
    }
}
