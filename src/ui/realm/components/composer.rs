use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::{UiTheme, default_theme};
use tui_realm_textarea::{
    TEXTAREA_CMD_DEL_LINE_BY_END, TEXTAREA_CMD_DEL_LINE_BY_HEAD, TEXTAREA_CMD_DEL_NEXT_WORD,
    TEXTAREA_CMD_DEL_WORD, TEXTAREA_CMD_MOVE_WORD_BACK, TEXTAREA_CMD_MOVE_WORD_FORWARD,
    TEXTAREA_CMD_NEWLINE, TextArea,
};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, Borders, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub struct Composer {
    component: TextArea<'static>,
    theme: UiTheme,
    line_count: usize,
}

pub const COMPOSER_CMD_CLEAR: &str = "miso.composer.clear";

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    pub fn new() -> Self {
        Self::with_theme(default_theme())
    }

    pub fn with_theme(theme: UiTheme) -> Self {
        Self {
            component: Self::textarea(theme.clone()),
            theme,
            line_count: 1,
        }
    }

    fn textarea(theme: UiTheme) -> TextArea<'static> {
        TextArea::default()
            .borders(Borders::default().color(theme.accent))
            .layout_margin(0)
            .style(theme.primary_bold)
            .cursor_style(theme.accent_bold.reversed())
            .cursor_line_style(theme.secondary)
            .tab_length(4)
    }

    pub fn text_from_state(state: State) -> Option<String> {
        let State::Vec(lines) = state else {
            return None;
        };

        Some(
            lines
                .into_iter()
                .map(|line| match line {
                    StateValue::String(line) => line,
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    pub fn line_count_from_state(state: State) -> Option<usize> {
        let State::Vec(lines) = state else {
            return None;
        };

        Some(lines.len())
    }

    pub fn clear(&mut self) {
        self.component = Self::textarea(self.theme.clone());
        self.line_count = 1;
    }

    fn line_count(&self) -> usize {
        self.line_count.max(1)
    }

    fn submit(&mut self) -> Option<UiMsg> {
        let text = match self.perform(Cmd::Submit) {
            CmdResult::Submit(state) => Self::text_from_state(state).unwrap_or_default(),
            _ => return None,
        };
        if text.trim().is_empty() {
            return None;
        }
        self.clear();
        Some(UiMsg::SubmitComposer(text))
    }

    fn changed_msg(&mut self, result: CmdResult) -> Option<UiMsg> {
        match result {
            CmdResult::Changed(state) => {
                self.line_count = Self::line_count_from_state(state).unwrap_or(self.line_count());
                Some(UiMsg::ComposerChanged(self.line_count()))
            }
            CmdResult::Visual => Some(UiMsg::ComposerChanged(self.line_count())),
            _ => None,
        }
    }
}

impl Component for Composer {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.component.view(frame, area);
    }

    fn query<'a>(&'a self, attr: Attribute) -> Option<QueryResult<'a>> {
        self.component.query(attr)
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        self.component.attr(attr, value);
    }

    fn state(&self) -> State {
        self.component.state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        if cmd == Cmd::Custom(COMPOSER_CMD_CLEAR) {
            self.clear();
            return CmdResult::Changed(self.state());
        }

        self.component.perform(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for Composer {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        if let Event::Paste(text) = ev {
            let sanitized = sanitize_terminal_text(text);
            self.component.paste(&sanitized);
            self.line_count =
                Self::line_count_from_state(self.state()).unwrap_or(self.line_count());
            return Some(UiMsg::ComposerChanged(self.line_count()));
        }

        let key = ev.as_keyboard()?;
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_alt = key.modifiers.contains(KeyModifiers::ALT);
        let is_modified_enter = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);

        let result = match key {
            KeyEvent {
                code: Key::Enter, ..
            } if is_modified_enter => self.perform(Cmd::Custom(TEXTAREA_CMD_NEWLINE)),
            KeyEvent {
                code: Key::Enter, ..
            } => return self.submit(),
            KeyEvent {
                code: Key::Char('c' | 'C'),
                ..
            } if is_ctrl => return Some(UiMsg::Interrupt),
            KeyEvent {
                code: Key::Char('b' | 'B'),
                ..
            } if is_ctrl => self.perform(Cmd::Move(Direction::Left)),
            KeyEvent {
                code: Key::Char('f' | 'F'),
                ..
            } if is_ctrl => self.perform(Cmd::Move(Direction::Right)),
            KeyEvent {
                code: Key::Char('p' | 'P'),
                ..
            } if is_ctrl => self.perform(Cmd::Move(Direction::Up)),
            KeyEvent {
                code: Key::Char('n' | 'N'),
                ..
            } if is_ctrl => self.perform(Cmd::Move(Direction::Down)),
            KeyEvent {
                code: Key::Char('a' | 'A'),
                ..
            } if is_ctrl => self.perform(Cmd::GoTo(Position::Begin)),
            KeyEvent {
                code: Key::Char('e' | 'E'),
                ..
            } if is_ctrl => self.perform(Cmd::GoTo(Position::End)),
            KeyEvent {
                code: Key::Char('d' | 'D'),
                ..
            } if is_ctrl => self.perform(Cmd::Cancel),
            KeyEvent {
                code: Key::Char('k' | 'K'),
                ..
            } if is_ctrl => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_END)),
            KeyEvent {
                code: Key::Char('u' | 'U'),
                ..
            } if is_ctrl => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_HEAD)),
            KeyEvent {
                code: Key::Char('w' | 'W'),
                ..
            } if is_ctrl => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_WORD)),
            KeyEvent {
                code: Key::Backspace,
                ..
            } if is_alt => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_WORD)),
            KeyEvent {
                code: Key::Char('b' | 'B'),
                ..
            } if is_alt => self.perform(Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_BACK)),
            KeyEvent {
                code: Key::Char('f' | 'F'),
                ..
            } if is_alt => self.perform(Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_FORWARD)),
            KeyEvent {
                code: Key::Char('d' | 'D'),
                ..
            } if is_alt => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_NEXT_WORD)),
            KeyEvent { code: Key::Esc, .. } => return Some(UiMsg::Interrupt),
            KeyEvent {
                code: Key::Backspace,
                ..
            } => self.perform(Cmd::Delete),
            KeyEvent {
                code: Key::Delete, ..
            } => self.perform(Cmd::Cancel),
            KeyEvent {
                code: Key::Left, ..
            } => self.perform(Cmd::Move(Direction::Left)),
            KeyEvent {
                code: Key::Right, ..
            } => self.perform(Cmd::Move(Direction::Right)),
            KeyEvent { code: Key::Up, .. } => self.perform(Cmd::Move(Direction::Up)),
            KeyEvent {
                code: Key::Down, ..
            } => self.perform(Cmd::Move(Direction::Down)),
            KeyEvent {
                code: Key::Home, ..
            } => self.perform(Cmd::GoTo(Position::Begin)),
            KeyEvent { code: Key::End, .. } => self.perform(Cmd::GoTo(Position::End)),
            KeyEvent { code: Key::Tab, .. } => self.perform(Cmd::Type('\t')),
            KeyEvent {
                code: Key::Char(ch),
                ..
            } if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                self.perform(Cmd::Type(*ch))
            }
            _ => return None,
        };

        self.changed_msg(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::component::AppComponent;
    use tuirealm::event::{Key, KeyEvent, KeyModifiers};
    use tuirealm::props::Attribute;
    use tuirealm::state::StateValue;

    fn key(code: Key) -> Event<AgentEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn ctrl_key(code: Key) -> Event<AgentEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::CONTROL,
        })
    }

    fn alt_key(code: Key) -> Event<AgentEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::ALT,
        })
    }

    fn key_with_modifiers(code: Key, modifiers: KeyModifiers) -> Event<AgentEvent> {
        Event::Keyboard(KeyEvent { code, modifiers })
    }

    fn composer_lines(composer: &Composer) -> Vec<String> {
        composer
            .state()
            .unwrap_vec()
            .into_iter()
            .map(StateValue::unwrap_string)
            .collect()
    }

    fn composer_text(composer: &Composer) -> String {
        composer_lines(composer).join("\n")
    }

    #[test]
    fn typing_changes_composer_state() {
        let mut composer = Composer::new();

        assert_eq!(
            composer.on(&key(Key::Char('h'))),
            Some(UiMsg::ComposerChanged(1))
        );
        assert_eq!(
            composer.on(&key(Key::Char('i'))),
            Some(UiMsg::ComposerChanged(1))
        );

        assert_eq!(composer_lines(&composer), vec!["hi".to_string()]);
    }

    #[test]
    fn modified_enter_inserts_newline_for_multiline_text() {
        let mut composer = Composer::new();

        composer.on(&key(Key::Char('h')));
        assert_eq!(
            composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
            Some(UiMsg::ComposerChanged(2))
        );
        composer.on(&key(Key::Char('i')));

        assert_eq!(
            composer_lines(&composer),
            vec!["h".to_string(), "i".to_string()]
        );
    }

    #[test]
    fn plain_enter_submits_and_clears_current_text() {
        let mut composer = Composer::new();

        composer.on(&key(Key::Char('h')));
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
        composer.on(&key(Key::Char('i')));

        assert_eq!(
            composer.on(&key(Key::Enter)),
            Some(UiMsg::SubmitComposer("h\ni".to_string()))
        );
        assert!(composer_text(&composer).is_empty());
    }

    #[test]
    fn plain_enter_ignores_empty_text() {
        let mut composer = Composer::new();

        assert_eq!(composer.on(&key(Key::Enter)), None);
        assert!(composer_text(&composer).is_empty());
    }

    #[test]
    fn escape_uses_interrupt_semantics() {
        let mut composer = Composer::new();

        assert_eq!(composer.on(&key(Key::Esc)), Some(UiMsg::Interrupt));
    }

    #[test]
    fn control_c_requests_interrupt() {
        let mut composer = Composer::new();

        assert_eq!(
            composer.on(&key_with_modifiers(
                Key::Char('c'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )),
            Some(UiMsg::Interrupt)
        );
    }

    #[test]
    fn textarea_has_no_status_bar() {
        let composer = Composer::new();

        assert!(
            composer
                .query(Attribute::Custom(tui_realm_textarea::TEXTAREA_STATUS_FMT))
                .is_none()
        );
    }

    #[test]
    fn textarea_has_border() {
        let composer = Composer::new();

        assert!(composer.query(Attribute::Borders).is_some());
    }

    #[test]
    fn textarea_has_no_title() {
        let composer = Composer::new();

        assert!(composer.query(Attribute::Title).is_none());
    }

    #[test]
    fn control_a_and_e_move_to_line_boundaries() {
        let mut composer = Composer::new();
        composer.on(&key(Key::Char('h')));
        composer.on(&key(Key::Char('i')));

        assert_eq!(
            composer.on(&ctrl_key(Key::Char('a'))),
            Some(UiMsg::ComposerChanged(1))
        );
        composer.on(&key(Key::Char('X')));
        assert_eq!(composer_text(&composer), "Xhi");

        assert_eq!(
            composer.on(&ctrl_key(Key::Char('e'))),
            Some(UiMsg::ComposerChanged(1))
        );
        composer.on(&key(Key::Char('!')));
        assert_eq!(composer_text(&composer), "Xhi!");
    }

    #[test]
    fn control_u_and_k_delete_to_line_boundaries() {
        let mut composer = Composer::new();
        for ch in "hello world".chars() {
            composer.on(&key(Key::Char(ch)));
        }

        assert_eq!(
            composer.on(&ctrl_key(Key::Char('u'))),
            Some(UiMsg::ComposerChanged(1))
        );
        assert!(composer_text(&composer).is_empty());

        for ch in "hello world".chars() {
            composer.on(&key(Key::Char(ch)));
        }
        composer.on(&ctrl_key(Key::Char('a')));

        assert_eq!(
            composer.on(&ctrl_key(Key::Char('k'))),
            Some(UiMsg::ComposerChanged(1))
        );
        assert!(composer_text(&composer).is_empty());
    }

    #[test]
    fn control_y_yank_is_intentionally_not_supported() {
        let mut composer = Composer::new();
        for ch in "hello".chars() {
            composer.on(&key(Key::Char(ch)));
        }
        composer.on(&ctrl_key(Key::Char('u')));

        assert_eq!(composer.on(&ctrl_key(Key::Char('y'))), None);
        assert!(composer_text(&composer).is_empty());
    }

    #[test]
    fn alt_word_bindings_move_and_delete_words() {
        let mut composer = Composer::new();
        for ch in "hello world".chars() {
            composer.on(&key(Key::Char(ch)));
        }

        assert_eq!(
            composer.on(&alt_key(Key::Char('b'))),
            Some(UiMsg::ComposerChanged(1))
        );
        composer.on(&key(Key::Char('X')));
        assert_eq!(composer_text(&composer), "hello Xworld");

        assert_eq!(
            composer.on(&alt_key(Key::Char('d'))),
            Some(UiMsg::ComposerChanged(1))
        );
        assert_eq!(composer_text(&composer), "hello X");
    }

    #[test]
    fn paste_strips_terminal_control_sequences() {
        let mut composer = Composer::new();

        assert_eq!(
            composer.on(&Event::Paste("hi\u{1b}[31m!".to_string())),
            Some(UiMsg::ComposerChanged(1))
        );

        assert_eq!(composer_text(&composer), "hi!");
    }
}
