use super::composer::{COMPOSER_TEXT_ATTR, Composer};
use crate::agent::protocol::{AgentEvent, QuestionId, QuestionResponse};
use crate::agent::question::ValidatedQuestionRequest;
use crate::ui::realm::projection::wrap_logical_line;
use crate::ui::realm::question::Questionnaire;
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::UiTheme;
use ratatui::{
    Frame,
    layout::Rect,
    text::Line,
    widgets::{Block, Borders, Paragraph},
};
use tuirealm::{
    command::{Cmd, CmdResult},
    component::{AppComponent, Component},
    event::{Event, Key, KeyModifiers},
    props::{AttrValue, Attribute, QueryResult},
    state::State,
};

pub const QUESTION_ERROR_ATTR: &str = "miso.question.error";
pub const QUESTION_THEME_ATTR: &str = "miso.question.theme";

pub struct QuestionPanel {
    wrapped: Option<(u16, Vec<Line<'static>>, usize)>,
    #[cfg(test)]
    wrap_count: std::cell::Cell<usize>,
    id: QuestionId,
    draft: Questionnaire,
    editor: Composer,
    theme: UiTheme,
    error: Option<String>,
    scroll: usize,
    follow_selection: bool,
}

impl QuestionPanel {
    pub fn new(id: QuestionId, request: ValidatedQuestionRequest, theme: UiTheme) -> Self {
        Self {
            wrapped: None,
            #[cfg(test)]
            wrap_count: std::cell::Cell::new(0),
            id,
            draft: Questionnaire::new(request),
            editor: Composer::note_editor(theme.clone()),
            theme,
            error: None,
            scroll: 0,
            follow_selection: false,
        }
    }

    fn load_note(&mut self) {
        let focused = self
            .editor
            .query(Attribute::Focus)
            .is_some_and(|value| value.as_ref().unwrap_flag());
        self.editor.attr(
            Attribute::Custom(COMPOSER_TEXT_ATTR),
            AttrValue::String(self.draft.note().into()),
        );
        self.editor.attr(Attribute::Focus, AttrValue::Flag(focused));
    }

    fn lines(&self, width: u16) -> (Vec<Line<'static>>, usize) {
        #[cfg(test)]
        self.wrap_count.set(self.wrap_count.get() + 1);
        let mut lines = Vec::new();
        let mut append = |text: &str, style| {
            for logical in sanitize_terminal_text(text).split('\n') {
                lines.extend(
                    wrap_logical_line(logical, usize::from(width))
                        .into_iter()
                        .map(|line| Line::styled(line, style)),
                );
            }
        };
        if let Some(error) = &self.error {
            append(error, self.theme.secondary);
        }
        let question = &self.draft.request.questions[self.draft.current];
        append(&question.question, self.theme.primary_bold);
        append("", self.theme.primary_bold);
        let mut selected_row = 0;
        let draft = &self.draft.drafts[self.draft.current];
        for index in 0..=question.options.len() {
            let selected = index == draft.selected;
            let label = question
                .options
                .get(index)
                .map_or("None of the above", |option| option.label.as_str());
            if selected {
                selected_row = lines.len();
            }
            let style = if selected {
                self.theme.accent_bold
            } else {
                self.theme.primary_bold
            };
            let marker = if selected { ">" } else { " " };
            let text = format!("{marker} {}. {label}", index + 1);
            let description = question
                .options
                .get(index)
                .and_then(|option| option.description.as_deref());
            for text in std::iter::once(text.as_str())
                .chain(description)
                .chain((!draft.notes[index].is_empty()).then_some(draft.notes[index].as_str()))
            {
                for logical in sanitize_terminal_text(text).split('\n') {
                    lines.extend(
                        wrap_logical_line(logical, usize::from(width))
                            .into_iter()
                            .map(|line| Line::styled(line, style)),
                    );
                }
            }
        }
        (lines, selected_row)
    }
}

impl Component for QuestionPanel {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        let question = &self.draft.request.questions[self.draft.current];
        let header = question.header.as_deref().unwrap_or("Question");
        let confirmed = if self.draft.drafts[self.draft.current].confirmed {
            " • recorded"
        } else {
            ""
        };
        let title = sanitize_terminal_text(&format!(
            " {} {}/{}{confirmed} ",
            header,
            self.draft.current + 1,
            self.draft.drafts.len()
        ));
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.theme.accent_bold)
            .title(title);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.is_empty() {
            return;
        }
        let footer_height = inner.height.min(2);
        let body_height = inner.height.saturating_sub(footer_height);
        let editor_height = if self.draft.editing {
            (body_height / 2).max(1).min(body_height)
        } else {
            0
        };
        let choices_height = body_height - editor_height;
        if self
            .wrapped
            .as_ref()
            .is_none_or(|(width, _, _)| *width != inner.width)
        {
            let (lines, selected_row) = self.lines(inner.width);
            self.wrapped = Some((inner.width, lines, selected_row));
        }
        let (_, lines, selected_row) = self.wrapped.as_ref().unwrap();
        let selected_row = *selected_row;
        if self.follow_selection && choices_height > 0 {
            if selected_row < self.scroll {
                self.scroll = selected_row;
            } else if selected_row >= self.scroll + usize::from(choices_height) {
                self.scroll = selected_row.saturating_sub(usize::from(choices_height) - 1);
            }
            self.follow_selection = false;
        }
        self.scroll = self
            .scroll
            .min(lines.len().saturating_sub(usize::from(choices_height)));
        frame.render_widget(
            Paragraph::new(
                lines
                    .iter()
                    .skip(self.scroll)
                    .take(usize::from(choices_height))
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            Rect::new(inner.x, inner.y, inner.width, choices_height),
        );
        if self.draft.editing {
            self.editor.view(
                frame,
                Rect::new(
                    inner.x,
                    inner.y + choices_height,
                    inner.width,
                    editor_height,
                ),
            );
        }
        let footer = if self.draft.pending {
            "Submitting…"
        } else if self.draft.confirm_omissions {
            "Skip unanswered? Enter: submit\n←: review • Esc: dismiss"
        } else {
            "Enter: record/submit • Tab: note • Esc/Ctrl-C: back/dismiss\n←/→ or PgUp/PgDn: question • ↑/↓: choice • Home/End, Ctrl-↑/↓: scroll"
        };
        frame.render_widget(
            Paragraph::new(footer).style(self.theme.secondary),
            Rect::new(inner.x, inner.y + body_height, inner.width, footer_height),
        );
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }
    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Custom(QUESTION_THEME_ATTR) {
            if let AttrValue::String(name) = value {
                self.theme = crate::ui::theme::resolve(&name);
                self.editor.attr(
                    Attribute::Custom(super::composer::COMPOSER_THEME_ATTR),
                    AttrValue::String(name),
                );
                self.wrapped = None;
            }
            return;
        }
        if attr == Attribute::Focus {
            self.editor.attr(attr, value);
            return;
        }
        if attr == Attribute::Custom(QUESTION_ERROR_ATTR)
            && let AttrValue::String(error) = value
        {
            self.error = Some(sanitize_terminal_text(&error));
            self.wrapped = None;
            self.draft.pending = false;
            self.scroll = 0;
        }
    }
    fn state(&self) -> State {
        self.editor.state()
    }
    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for QuestionPanel {
    fn on(&mut self, event: &Event<AgentEvent>) -> Option<UiMsg> {
        if self.draft.pending {
            return None;
        }
        let mut reply = None;
        let before = (
            self.draft.current,
            self.draft.drafts[self.draft.current].selected,
        );
        if let Some(key) = event.as_keyboard() {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let plain = key.modifiers.is_empty();
            match key.code {
                Key::Esc => reply = self.draft.escape(),
                Key::Char('c' | 'C') if ctrl => reply = self.draft.escape(),
                Key::PageUp => {
                    self.draft.navigate(-1);
                    self.load_note();
                    self.scroll = 0;
                }
                Key::PageDown => {
                    self.draft.navigate(1);
                    self.load_note();
                    self.scroll = 0;
                }
                Key::Tab if !self.draft.confirm_omissions => {
                    self.draft.editing = !self.draft.editing;
                    self.load_note();
                }
                Key::Enter if plain => {
                    reply = self.draft.record();
                    self.load_note();
                    self.scroll = 0;
                }
                _ if self.draft.editing => {
                    self.editor.on(event);
                    if self.draft.set_note(
                        Composer::text_from_state(self.editor.state()).unwrap_or_default(),
                    ) {
                        self.wrapped = None;
                    }
                }
                Key::Home => {
                    self.scroll = 0;
                    self.follow_selection = false;
                }
                Key::End => {
                    self.scroll = usize::MAX;
                    self.follow_selection = false;
                }
                Key::Up if ctrl => {
                    self.scroll = self.scroll.saturating_sub(3);
                    self.follow_selection = false;
                }
                Key::Down if ctrl => {
                    self.scroll = self.scroll.saturating_add(3);
                    self.follow_selection = false;
                }
                Key::Up | Key::Char('k') if plain => {
                    self.draft.select(-1);
                    self.follow_selection = true;
                }
                Key::Down | Key::Char('j') if plain => {
                    self.draft.select(1);
                    self.follow_selection = true;
                }
                Key::Char('p' | 'P') if ctrl => {
                    self.draft.select(-1);
                    self.follow_selection = true;
                }
                Key::Char('n' | 'N') if ctrl => {
                    self.draft.select(1);
                    self.follow_selection = true;
                }
                Key::Left | Key::Char('h') if plain => {
                    self.draft.navigate(-1);
                    self.scroll = 0;
                }
                Key::Right | Key::Char('l') if plain => {
                    self.draft.navigate(1);
                    self.scroll = 0;
                }
                Key::Char('b' | 'B') if ctrl => {
                    self.draft.navigate(-1);
                    self.scroll = 0;
                }
                Key::Char('f' | 'F') if ctrl => {
                    self.draft.navigate(1);
                    self.scroll = 0;
                }
                _ => return None,
            }
        } else if self.draft.editing && matches!(event, Event::Paste(_)) {
            self.editor.on(event);
            if self
                .draft
                .set_note(Composer::text_from_state(self.editor.state()).unwrap_or_default())
            {
                self.wrapped = None;
            }
        } else {
            return None;
        }
        if before
            != (
                self.draft.current,
                self.draft.drafts[self.draft.current].selected,
            )
        {
            self.wrapped = None;
        }
        Some(reply.map_or(UiMsg::Redraw, |reply| {
            UiMsg::QuestionReply(QuestionResponse { id: self.id, reply })
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::question::QuestionRequest;
    use tuirealm::event::{KeyEvent, KeyModifiers};

    fn panel() -> QuestionPanel {
        panel_with(|_| {})
    }

    fn panel_with(edit: impl FnOnce(&mut QuestionRequest)) -> QuestionPanel {
        let mut request: QuestionRequest = serde_json::from_value(serde_json::json!({"questions": [
            {"id":"a","question":"Choose café", "options":[{"label":"First"}, {"label":"Second"}]},
            {"id":"b","question":"Choose b", "options":[{"label":"Yes"}]}
        ]}))
        .unwrap();
        edit(&mut request);
        let request = request.validated().unwrap();
        QuestionPanel::new(
            QuestionId {
                session_id: uuid::Uuid::nil(),
                tool_item_id: uuid::Uuid::nil(),
            },
            request,
            crate::ui::theme::default_theme(),
        )
    }

    fn press(panel: &mut QuestionPanel, code: Key, modifiers: KeyModifiers) -> Option<UiMsg> {
        panel.on(&Event::Keyboard(KeyEvent { code, modifiers }))
    }

    #[test]
    fn question_panel_reuses_wrapping_until_content_or_width_changes() {
        let mut p = panel();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 16)).unwrap();
        for _ in 0..3 {
            terminal.draw(|f| p.view(f, f.area())).unwrap();
        }
        assert_eq!(p.wrap_count.get(), 1);
        press(&mut p, Key::Down, KeyModifiers::NONE);
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 2);
        terminal.backend_mut().resize(30, 16);
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 3);
        press(&mut p, Key::Home, KeyModifiers::NONE);
        press(&mut p, Key::Tab, KeyModifiers::NONE);
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 3);
        p.on(&Event::Paste("note".into()));
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 4);
        p.attr(
            Attribute::Custom(QUESTION_ERROR_ATTR),
            AttrValue::String("retry".into()),
        );
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 5);
        p.attr(
            Attribute::Custom(QUESTION_THEME_ATTR),
            AttrValue::String("catppuccin".into()),
        );
        terminal.draw(|f| p.view(f, f.area())).unwrap();
        assert_eq!(p.wrap_count.get(), 6);
    }

    #[test]
    #[ignore = "manual rendering measurement; no timing assertion"]
    fn measure_maximum_question_redraws() {
        let mut p = panel();
        let mut question = p.draft.request.questions[0].clone();
        question.question = "q".repeat(2_000);
        question.options = vec![
            crate::agent::question::QuestionOption {
                label: "o".repeat(120),
                description: Some("d".repeat(500)),
            };
            10
        ];
        p.draft = Questionnaire::new(
            QuestionRequest {
                questions: (0..10)
                    .map(|i| {
                        let mut q = question.clone();
                        q.id = i.to_string();
                        q
                    })
                    .collect(),
            }
            .validated()
            .unwrap(),
        );
        p.draft.drafts[0].notes = vec!["n".repeat(32_000); 11];
        for width in [80, 8] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 16)).unwrap();
            let start = std::time::Instant::now();
            terminal.draw(|f| p.view(f, f.area())).unwrap();
            let first = start.elapsed();
            let count = p.wrap_count.get();
            let start = std::time::Instant::now();
            for _ in 0..100 {
                terminal.draw(|f| p.view(f, f.area())).unwrap();
            }
            eprintln!(
                "question width={width}: initial={first:?}, cached average={:?}",
                start.elapsed() / 100
            );
            assert_eq!(p.wrap_count.get(), count);
        }
    }

    #[test]
    fn question_panel_navigation_aliases_and_page_keys() {
        for (next, prev, modifiers) in [
            (Key::Down, Key::Up, KeyModifiers::NONE),
            (Key::Char('j'), Key::Char('k'), KeyModifiers::NONE),
            (Key::Char('n'), Key::Char('p'), KeyModifiers::CONTROL),
        ] {
            let mut p = panel();
            press(&mut p, next, modifiers);
            assert_eq!(p.draft.drafts[0].selected, 1);
            press(&mut p, prev, modifiers);
            assert_eq!(p.draft.drafts[0].selected, 0);
        }
        for (next, prev, modifiers) in [
            (Key::Right, Key::Left, KeyModifiers::NONE),
            (Key::Char('l'), Key::Char('h'), KeyModifiers::NONE),
            (Key::Char('f'), Key::Char('b'), KeyModifiers::CONTROL),
        ] {
            let mut p = panel();
            press(&mut p, next, modifiers);
            assert_eq!(p.draft.current, 1);
            press(&mut p, prev, modifiers);
            assert_eq!(p.draft.current, 0);
        }
        let mut p = panel();
        press(&mut p, Key::Tab, KeyModifiers::NONE);
        press(&mut p, Key::PageDown, KeyModifiers::NONE);
        assert_eq!(p.draft.current, 1);
        assert!(p.draft.editing);
        press(&mut p, Key::PageUp, KeyModifiers::NONE);
        assert_eq!(p.draft.current, 0);
    }

    #[test]
    fn question_notes_are_plain_text_with_paste_newlines_and_emacs_editing() {
        let mut p = panel();
        press(&mut p, Key::Tab, KeyModifiers::NONE);
        for ch in "/@hjkl".chars() {
            press(&mut p, Key::Char(ch), KeyModifiers::NONE);
        }
        press(&mut p, Key::Enter, KeyModifiers::SHIFT);
        p.on(&Event::Paste("café\u{1b}[31m!".into()));
        assert_eq!(p.draft.note(), "/@hjkl\ncafé!");
        press(&mut p, Key::Char('a'), KeyModifiers::CONTROL);
        press(&mut p, Key::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(p.draft.note(), "/@hjkl\n");
        press(&mut p, Key::Tab, KeyModifiers::NONE);
        assert!(!p.draft.editing);
    }

    #[test]
    fn question_escape_and_control_c_never_interrupt_the_turn() {
        for (code, mods) in [
            (Key::Esc, KeyModifiers::NONE),
            (Key::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut p = panel();
            press(&mut p, Key::Tab, KeyModifiers::NONE);
            p.on(&Event::Paste("draft".into()));
            assert_eq!(press(&mut p, code, mods), Some(UiMsg::Redraw));
            assert_eq!(p.draft.note(), "draft");
            assert!(matches!(
                press(&mut p, code, mods),
                Some(UiMsg::QuestionReply(QuestionResponse {
                    reply: crate::agent::question::QuestionReply::Declined {},
                    ..
                }))
            ));
            assert!(press(&mut p, Key::Enter, KeyModifiers::NONE).is_none());
        }
    }

    #[test]
    fn question_panel_scrolls_long_content_and_survives_resize() {
        let mut p = panel_with(|request| {
            request.questions[0].question =
                format!("{}\u{1b}]52;c;secret\u{7}end", "界 long line ".repeat(100));
        });
        for (width, height) in [(24, 12), (8, 5), (1, 1), (80, 24)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| p.view(f, f.area())).unwrap();
            let rendered: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(!rendered.contains('\u{1b}'));
            assert!(!rendered.contains("secret"));
        }
        press(&mut p, Key::End, KeyModifiers::NONE);
        assert!(p.scroll > 0);
        press(&mut p, Key::Home, KeyModifiers::NONE);
        assert_eq!(p.scroll, 0);
    }
    #[test]
    fn question_note_cursor_stays_focused_after_loading_and_navigation() {
        let mut p = panel();
        p.attr(Attribute::Focus, AttrValue::Flag(true));
        for code in [Key::Tab, Key::PageDown, Key::PageUp] {
            press(&mut p, code, KeyModifiers::NONE);
            assert!(
                p.editor
                    .query(Attribute::Focus)
                    .is_some_and(|value| value.as_ref().unwrap_flag())
            );
        }
    }

    #[test]
    fn question_omission_confirmation_is_readable_in_a_narrow_panel() {
        let mut p = panel();
        press(&mut p, Key::PageDown, KeyModifiers::NONE);
        press(&mut p, Key::Enter, KeyModifiers::NONE);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 12)).unwrap();
        terminal.draw(|frame| p.view(frame, frame.area())).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Enter: submit"), "{rendered}");
        assert!(rendered.contains("review"), "{rendered}");
    }
    #[test]
    fn question_note_remains_visible_in_a_short_panel() {
        let mut p = panel();
        press(&mut p, Key::Tab, KeyModifiers::NONE);
        p.on(&Event::Paste("Visible note".into()));
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 8)).unwrap();
        terminal.draw(|frame| p.view(frame, frame.area())).unwrap();
        let rows: Vec<String> = terminal
            .backend()
            .buffer()
            .content
            .chunks(32)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        assert!(
            rows[3..5].iter().any(|row| row.contains("Visible note")),
            "{rows:?}"
        );
    }
}
