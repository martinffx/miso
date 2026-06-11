use crate::agent::protocol::AgentEvent;
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::{UiTheme, default_theme};
use tui_realm_textarea::{TEXTAREA_CMD_NEWLINE, TextArea};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult, Title};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub struct Composer {
    component: TextArea<'static>,
    theme: UiTheme,
}

impl Composer {
    pub fn new() -> Self {
        Self::with_theme(default_theme())
    }

    pub fn with_theme(theme: UiTheme) -> Self {
        Self {
            component: Self::textarea(theme.clone()),
            theme,
        }
    }

    fn textarea(theme: UiTheme) -> TextArea<'static> {
        TextArea::default()
            .title(Title::from("Composer"))
            .style(theme.primary_bold)
            .cursor_style(theme.accent_bold.reversed())
            .cursor_line_style(theme.secondary)
            .status_bar("Ln {ROW}, Col {COL}", theme.secondary)
            .tab_length(4)
    }

    fn state_to_text(state: State) -> String {
        state
            .unwrap_vec()
            .into_iter()
            .map(StateValue::unwrap_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn submit(&mut self) -> Option<UiMsg> {
        let text = match self.perform(Cmd::Submit) {
            CmdResult::Submit(state) => Self::state_to_text(state),
            _ => return None,
        };
        self.component = Self::textarea(self.theme.clone());
        Some(UiMsg::SubmitComposer(text))
    }

    fn changed_msg(result: CmdResult) -> Option<UiMsg> {
        match result {
            CmdResult::Changed(_) | CmdResult::Visual => Some(UiMsg::ComposerChanged),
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
        self.component.perform(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for Composer {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        match ev {
            Event::Tick => return Some(UiMsg::Tick),
            Event::User(event) => return Some(UiMsg::Agent(event.clone())),
            _ => {}
        }

        if let Event::WindowResize(_, _) = ev {
            return Some(UiMsg::Redraw);
        }

        if let Event::Paste(text) = ev {
            self.component.paste(text);
            return Some(UiMsg::ComposerChanged);
        }

        let key = ev.as_keyboard()?;
        let result = match key {
            KeyEvent {
                code: Key::Enter,
                modifiers: KeyModifiers::CONTROL,
            } => return self.submit(),
            KeyEvent { code: Key::Esc, .. } => return Some(UiMsg::Quit),
            KeyEvent {
                code: Key::Enter, ..
            } => self.perform(Cmd::Custom(TEXTAREA_CMD_NEWLINE)),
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
                modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
            } => self.perform(Cmd::Type(*ch)),
            _ => return None,
        };

        Self::changed_msg(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use tuirealm::component::AppComponent;
    use tuirealm::event::{Key, KeyEvent, KeyModifiers};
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
            Some(UiMsg::ComposerChanged)
        );
        assert_eq!(
            composer.on(&key(Key::Char('i'))),
            Some(UiMsg::ComposerChanged)
        );

        assert_eq!(composer_lines(&composer), vec!["hi".to_string()]);
    }

    #[test]
    fn enter_inserts_newline_for_multiline_text() {
        let mut composer = Composer::new();

        composer.on(&key(Key::Char('h')));
        assert_eq!(composer.on(&key(Key::Enter)), Some(UiMsg::ComposerChanged));
        composer.on(&key(Key::Char('i')));

        assert_eq!(
            composer_lines(&composer),
            vec!["h".to_string(), "i".to_string()]
        );
    }

    #[test]
    fn control_enter_submits_and_clears_current_text() {
        let mut composer = Composer::new();

        composer.on(&key(Key::Char('h')));
        composer.on(&key(Key::Enter));
        composer.on(&key(Key::Char('i')));

        assert_eq!(
            composer.on(&ctrl_key(Key::Enter)),
            Some(UiMsg::SubmitComposer("h\ni".to_string()))
        );
        assert!(composer_text(&composer).is_empty());
    }

    #[test]
    fn composer_preserves_app_level_tick_user_and_quit_events() {
        let mut composer = Composer::new();
        let event = AgentEvent::Error(AgentError::Other("boom".to_string()));

        assert_eq!(composer.on(&Event::Tick), Some(UiMsg::Tick));
        assert_eq!(
            composer.on(&Event::User(event.clone())),
            Some(UiMsg::Agent(event))
        );
        assert_eq!(composer.on(&key(Key::Esc)), Some(UiMsg::Quit));
    }
}
