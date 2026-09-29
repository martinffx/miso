use crate::agent::question::{QuestionReply, QuestionSelection, ValidatedQuestionRequest};

#[derive(Debug)]
pub(super) struct QuestionDraft {
    pub selected: usize,
    pub notes: Vec<String>,
    pub confirmed: bool,
}

/// Transient choices only; the Agent receives a reply on final submission.
#[derive(Debug)]
pub(super) struct Questionnaire {
    pub request: ValidatedQuestionRequest,
    pub drafts: Vec<QuestionDraft>,
    pub current: usize,
    pub editing: bool,
    pub confirm_omissions: bool,
    pub pending: bool,
}

impl Questionnaire {
    pub fn new(request: ValidatedQuestionRequest) -> Self {
        let drafts = request
            .questions
            .iter()
            .map(|question| QuestionDraft {
                selected: 0,
                notes: vec![String::new(); question.options.len() + 1],
                confirmed: false,
            })
            .collect();
        Self {
            request,
            drafts,
            current: 0,
            editing: false,
            confirm_omissions: false,
            pending: false,
        }
    }

    pub fn note(&self) -> &str {
        let draft = &self.drafts[self.current];
        &draft.notes[draft.selected]
    }

    pub fn set_note(&mut self, note: String) -> bool {
        if self.pending {
            return false;
        }
        let draft = &mut self.drafts[self.current];
        if draft.notes[draft.selected] != note {
            draft.notes[draft.selected] = note;
            draft.confirmed = false;
            return true;
        }
        false
    }

    pub fn select(&mut self, delta: isize) {
        if self.pending || self.confirm_omissions {
            return;
        }
        let draft = &mut self.drafts[self.current];
        let selected = draft
            .selected
            .saturating_add_signed(delta)
            .min(draft.notes.len() - 1);
        if draft.selected != selected {
            draft.selected = selected;
            draft.confirmed = false;
        }
    }

    pub fn navigate(&mut self, delta: isize) {
        if self.pending {
            return;
        }
        self.current = self
            .current
            .saturating_add_signed(delta)
            .min(self.drafts.len() - 1);
        self.confirm_omissions = false;
    }

    pub fn record(&mut self) -> Option<QuestionReply> {
        if self.pending {
            return None;
        }
        if !self.confirm_omissions && !crate::input_limits::input_fits(self.note()) {
            self.editing = true;
            return None;
        }
        if self.confirm_omissions {
            return Some(self.submit());
        }
        self.drafts[self.current].confirmed = true;
        self.editing = false;
        if self.current + 1 < self.drafts.len() {
            self.current += 1;
            None
        } else if self.drafts.iter().any(|draft| !draft.confirmed) {
            self.confirm_omissions = true;
            None
        } else {
            Some(self.submit())
        }
    }

    fn submit(&mut self) -> QuestionReply {
        self.pending = true;
        let answers = self
            .request
            .questions
            .iter()
            .zip(&self.drafts)
            .map(|(question, draft)| {
                let note = draft.notes[draft.selected].trim();
                let note = (!note.is_empty()).then(|| note.to_owned());
                let selection = if !draft.confirmed {
                    QuestionSelection::Skipped {}
                } else if draft.selected == question.options.len() {
                    QuestionSelection::None { note }
                } else {
                    QuestionSelection::Option {
                        option_index: draft.selected,
                        note,
                    }
                };
                (question.id.clone(), selection)
            })
            .collect();
        QuestionReply::Answered { answers }
    }

    pub fn escape(&mut self) -> Option<QuestionReply> {
        if self.pending {
            return None;
        }
        if self.editing {
            self.editing = false;
            None
        } else {
            self.pending = true;
            Some(QuestionReply::Declined {})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::question::{Question, QuestionOption, QuestionRequest};

    pub(super) fn request() -> ValidatedQuestionRequest {
        QuestionRequest {
            questions: ["a", "b"]
                .into_iter()
                .map(|id| Question {
                    id: id.into(),
                    header: None,
                    question: format!("Choose {id}"),
                    options: vec![QuestionOption {
                        label: "First".into(),
                        description: None,
                    }],
                })
                .collect(),
        }
        .validated()
        .unwrap()
    }

    #[test]
    fn highlighting_and_navigation_do_not_record_answers() {
        let mut draft = Questionnaire::new(request());
        draft.navigate(1);
        assert!(draft.record().is_none());
        assert!(draft.confirm_omissions);
        let QuestionReply::Answered { answers } = draft.submit() else {
            panic!()
        };
        assert_eq!(answers["a"], QuestionSelection::Skipped {});
        assert!(matches!(
            answers["b"],
            QuestionSelection::Option {
                option_index: 0,
                ..
            }
        ));
    }

    #[test]
    fn revisiting_preserves_confirmation_but_changes_require_enter_again() {
        let mut draft = Questionnaire::new(request());
        assert!(draft.record().is_none());
        draft.navigate(-1);
        assert!(draft.drafts[0].confirmed);
        draft.select(1);
        assert!(!draft.drafts[0].confirmed);
        draft.set_note("alternative".into());
        draft.navigate(1);
        assert!(draft.record().is_none());
        let QuestionReply::Answered { answers } = draft.submit() else {
            panic!()
        };
        assert_eq!(answers["a"], QuestionSelection::Skipped {});
        assert!(
            !serde_json::to_string(&answers)
                .unwrap()
                .contains("alternative")
        );
    }

    #[test]
    fn notes_belong_to_options_and_none_can_have_an_alternative() {
        let mut draft = Questionnaire::new(request());
        draft.set_note("first note".into());
        draft.select(1);
        assert_eq!(draft.note(), "");
        draft.set_note("other".into());
        draft.select(-1);
        assert_eq!(draft.note(), "first note");
        draft.select(1);
        draft.record();
        let reply = draft.record().unwrap();
        let QuestionReply::Answered { answers } = reply else {
            panic!()
        };
        assert_eq!(
            answers["a"],
            QuestionSelection::None {
                note: Some("other".into())
            }
        );
        assert!(draft.pending);
        assert!(draft.record().is_none());
    }

    #[test]
    fn editing_confirmed_note_invalidates_even_when_choice_is_unchanged() {
        let mut draft = Questionnaire::new(request());
        draft.record();
        draft.navigate(-1);
        draft.set_note("revised".into());
        assert!(!draft.drafts[0].confirmed);
        draft.record();
        assert!(draft.drafts[0].confirmed);
    }

    #[test]
    fn escape_retains_editor_drafts_then_declines_the_entire_batch() {
        let mut draft = Questionnaire::new(request());
        draft.record();
        draft.editing = true;
        draft.set_note("private draft".into());
        assert!(draft.escape().is_none());
        assert_eq!(draft.note(), "private draft");
        assert_eq!(draft.escape(), Some(QuestionReply::Declined {}));
        assert!(draft.pending);
        assert!(draft.escape().is_none());
    }

    #[test]
    fn dismissal_from_omission_confirmation_contains_no_answers() {
        let mut draft = Questionnaire::new(request());
        draft.navigate(1);
        draft.record();
        assert!(draft.confirm_omissions);
        assert_eq!(draft.escape(), Some(QuestionReply::Declined {}));
    }
}
