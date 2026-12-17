//! The questions a call asks, as one form for the editor, and what the form's answer says.
//!
//! Each question is a choice field and a note field, named by the question's index so that the
//! fields sort in the order asked. A choice's value is the option's index, never its label: two
//! options may read alike, and a label may be long or hide characters. A last option stands for
//! none of them, as the TUI's does, so that a note alone can answer.

use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::{
    CreateElicitationRequest, ElicitationAcceptAction, ElicitationAction, ElicitationContentValue,
    ElicitationFormMode, ElicitationSchema, ElicitationSessionScope, EnumOption, SessionId,
    StringPropertySchema, ToolCallId,
};

use super::text::escaped;
use crate::agent::question::{QuestionReply, QuestionSelection, ValidatedQuestionRequest};
use crate::agent::types::ItemId;
use crate::input_limits::MAX_USER_INPUT_CHARS;

/// The value of the option that stands for none of the options.
const NONE: &str = "none";
const NONE_OF_THE_ABOVE: &str = "None of the above";

fn choice_key(index: usize) -> String {
    format!("q{index:02}")
}

fn note_key(index: usize) -> String {
    format!("q{index:02}_note")
}

/// The form for `request`, which the call `item` of Session `session` asks. The fields repeat what
/// the model wrote, with hidden characters escaped; a choice is required and a note is not.
pub(in crate::acp) fn question_form(
    session: &SessionId,
    item: ItemId,
    request: &ValidatedQuestionRequest,
) -> CreateElicitationRequest {
    let mut schema = ElicitationSchema::new();
    for (index, question) in request.questions.iter().enumerate() {
        let title = match question.header.as_deref().map(str::trim) {
            Some(header) if !header.is_empty() => escaped(header),
            _ => format!("Question {}", index + 1),
        };
        let options = question
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                EnumOption::new(index.to_string(), escaped(&option.label))
                    .description(option.description.as_deref().map(escaped))
            })
            .chain([EnumOption::new(NONE, NONE_OF_THE_ABOVE)])
            .collect::<Vec<_>>();
        let choice = StringPropertySchema::new()
            .title(title.clone())
            .description(escaped(&question.question))
            .one_of(options);
        let note = StringPropertySchema::new()
            .title(format!("{title}: note"))
            .max_length(MAX_USER_INPUT_CHARS as u32);
        schema =
            schema
                .property(choice_key(index), choice, true)
                .property(note_key(index), note, false);
    }
    let message = match request.questions.len() {
        1 => "The model has a question for you.".to_owned(),
        count => format!("The model has {count} questions for you."),
    };
    let scope = ElicitationSessionScope::new(session.clone())
        .tool_call_id(ToolCallId::new(item.to_string()));
    CreateElicitationRequest::new(ElicitationFormMode::new(scope, schema), message)
}

/// What the editor's answer says to `request`, as the reply the Agent takes. Declining or
/// cancelling the form, and an accept that is no answer (a choice missing or not one of the
/// options, a note over the limit) all decline: the Agent would refuse such an answer and leave
/// the question waiting, and asking again could go on for ever. `None` for an action this version
/// does not know, which decides nothing.
pub(in crate::acp) fn question_reply(
    action: &ElicitationAction,
    request: &ValidatedQuestionRequest,
) -> Option<QuestionReply> {
    match action {
        ElicitationAction::Decline | ElicitationAction::Cancel => Some(QuestionReply::Declined {}),
        ElicitationAction::Accept(accept) => Some(
            answers(accept, request)
                .filter(|reply| request.normalize(reply.clone()).is_ok())
                .unwrap_or(QuestionReply::Declined {}),
        ),
        _ => None,
    }
}

/// The answers the form holds, `None` when a choice is missing or names no option.
fn answers(
    accept: &ElicitationAcceptAction,
    request: &ValidatedQuestionRequest,
) -> Option<QuestionReply> {
    let content = accept.content.as_ref()?;
    let text = |key: &str| match content.get(key) {
        Some(ElicitationContentValue::String(text)) => Some(text.as_str()),
        _ => None,
    };
    let mut answers = BTreeMap::new();
    for (index, question) in request.questions.iter().enumerate() {
        let note = text(&note_key(index))
            .filter(|note| !note.trim().is_empty())
            .map(str::to_owned);
        let selection = match text(&choice_key(index))? {
            NONE => QuestionSelection::None { note },
            option => QuestionSelection::Option {
                option_index: option.parse().ok()?,
                note,
            },
        };
        answers.insert(question.id.clone(), selection);
    }
    Some(QuestionReply::Answered { answers })
}
