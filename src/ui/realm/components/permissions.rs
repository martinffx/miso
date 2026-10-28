//! The `/permissions` panel: every effective shell Permission Rule, grouped by where it comes
//! from. Session rules are editable; Config and Default rules are read-only, with the Config
//! rules annotated by the file they came from.
//!
//! [`PermissionsPanel`] is a plain struct the Model owns: it keeps the selection and the rule
//! being typed, and maps keys to messages. The rules come from the latest Session each time, so a
//! rule the Agent adds shows without reopening the panel. [`PermissionsKeys`] is the mounted
//! component that gives the panel a place in the focus order and forwards its keys.

use crate::agent::shell_permissions::{PermissionRule, ShellRules};
use crate::ui::realm::components::prompt::is_focus_prompt_key;
use crate::ui::realm::types::{AppEvent, UiMsg};
use crate::ui::theme::UiTheme;
use crate::ui::views::{PermissionsData, PermissionsProps};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

#[derive(Debug, Default)]
pub(crate) struct PermissionsPanel {
    /// Index into the Session rules; Config and Default rows are never selectable.
    selected: usize,
    /// The text being typed while adding a rule.
    adding: Option<String>,
    error: Option<String>,
}

impl PermissionsPanel {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// What the view draws: the rules as given, with this panel's entry state. The stored
    /// selection is clamped to the rules now in force, so shrinking and then growing them does
    /// not move the highlight back.
    pub(crate) fn props(&mut self, data: PermissionsData, theme: UiTheme) -> PermissionsProps {
        self.selected = self
            .selected
            .min(data.session.iter().count().saturating_sub(1));
        PermissionsProps {
            selected: self.selected,
            adding: self.adding.clone(),
            error: self.error.clone(),
            data,
            theme,
        }
    }

    /// Map a key to the message it asks for, given the Session rules now in force.
    pub(crate) fn on_key(&mut self, key: &KeyEvent, session: &ShellRules) -> Option<UiMsg> {
        // Ctrl-O hands the keyboard to a prompt that is waiting; it never becomes rule text.
        if is_focus_prompt_key(key) {
            return Some(UiMsg::FocusPrompt);
        }
        let last = session.iter().count().saturating_sub(1);
        self.selected = self.selected.min(last);

        if let Some(text) = self.adding.as_mut() {
            return match key.code {
                Key::Esc => {
                    self.adding = None;
                    self.error = None;
                    None
                }
                Key::Enter => match PermissionRule::try_from(text.clone()) {
                    Ok(rule) => {
                        self.adding = None;
                        self.error = None;
                        Some(UiMsg::PermissionsAdd(rule))
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        None
                    }
                },
                Key::Backspace => {
                    text.pop();
                    None
                }
                Key::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    text.push(ch);
                    None
                }
                _ => None,
            };
        }

        match key.code {
            Key::Esc => Some(UiMsg::PermissionsClose),
            Key::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(last);
                None
            }
            Key::Char('a' | 'A') => {
                self.adding = Some(String::new());
                self.error = None;
                None
            }
            Key::Char('d' | 'D') | Key::Delete => session
                .iter()
                .nth(self.selected)
                .cloned()
                .map(UiMsg::PermissionsRemove),
            _ => None,
        }
    }
}

/// Forwards keys to the model while the permissions panel has the keyboard. The panel lives in
/// the model, which draws it; this only gives it a place in the focus order.
pub(crate) struct PermissionsKeys;

impl Component for PermissionsKeys {
    fn view(&mut self, _frame: &mut Frame, _area: Rect) {}

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AppEvent> for PermissionsKeys {
    fn on(&mut self, event: &Event<AppEvent>) -> Option<UiMsg> {
        event.as_keyboard().map(|key| UiMsg::PermissionsKey(*key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::UiTheme;
    use crate::ui::views::PermissionsSources;
    use std::sync::Arc;

    fn key(code: Key) -> Event<AppEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    /// A panel together with the Session rules the Model would hand it.
    struct Fixture {
        panel: PermissionsPanel,
        session: ShellRules,
        sources: Arc<PermissionsSources>,
    }

    impl Fixture {
        fn on(&mut self, event: &Event<AppEvent>) -> Option<UiMsg> {
            let key = event.as_keyboard().unwrap();
            self.panel.on_key(key, &self.session)
        }

        fn set_session(&mut self, session: &[&str]) {
            self.session =
                ShellRules::try_from(session.iter().map(|t| rule(t)).collect::<Vec<_>>()).unwrap();
        }

        fn props(&mut self) -> PermissionsProps {
            self.panel.props(
                PermissionsData {
                    sources: Arc::clone(&self.sources),
                    session: self.session.clone(),
                },
                UiTheme::default(),
            )
        }
    }

    fn panel(session: &[&str]) -> Fixture {
        let mut fixture = Fixture {
            panel: PermissionsPanel::new(),
            session: ShellRules::default(),
            sources: Arc::new(PermissionsSources {
                defaults: vec![rule("ls *"), rule("pwd")],
                config: vec![rule("cargo test *")],
                config_path: "/home/u/.config/miso/miso.toml".into(),
                read_roots: vec!["/home/u/code/other-repo".into()],
            }),
        };
        fixture.set_session(session);
        fixture
    }

    #[test]
    fn read_only_workspaces_are_listed_after_the_default_rules() {
        let text = rendered(&mut panel(&[]));
        let defaults = text.find("Default rules (read-only)").expect(&text);
        let roots = text
            .find("Read-only workspaces (from miso.toml)")
            .expect(&text);
        assert!(defaults < roots, "{text}");
        assert!(text.contains("/home/u/code/other-repo"), "{text}");
    }

    fn rendered(panel: &mut Fixture) -> String {
        crate::ui::views::permissions_lines(&panel.props())
            .0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn type_text(panel: &mut Fixture, text: &str) {
        for ch in text.chars() {
            panel.on(&key(Key::Char(ch)));
        }
    }

    #[test]
    fn permissions_panel_groups_sources_and_locks_readonly() {
        let mut panel = panel(&["make *", "just build"]);
        let text = rendered(&mut panel);

        let session = text.find("Session rules (editable)").expect(&text);
        let config = text
            .find("Config rules (read-only, from /home/u/.config/miso/miso.toml)")
            .expect(&text);
        let defaults = text.find("Default rules (read-only)").expect(&text);
        assert!(session < config && config < defaults, "{text}");
        for shown in ["make *", "just build", "cargo test *", "ls *", "pwd"] {
            assert!(text.contains(shown), "{shown} missing from\n{text}");
        }

        // Only Session rows can be selected or removed: the selection never leaves them.
        assert!(text.contains("> make *"), "{text}");
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        let text = rendered(&mut panel);
        assert!(text.contains("> just build"), "{text}");
        assert!(
            !text.contains("> cargo test *") && !text.contains("> ls *"),
            "{text}"
        );
        assert_eq!(
            panel.on(&key(Key::Char('d'))),
            Some(UiMsg::PermissionsRemove(rule("just build")))
        );

        // With no Session rules there is nothing to remove, whatever is on screen.
        let mut only_readonly = self::panel(&[]);
        assert_eq!(only_readonly.on(&key(Key::Char('d'))), None);
        assert_eq!(only_readonly.on(&key(Key::Delete)), None);
        let text = rendered(&mut only_readonly);
        assert!(text.contains("(none)"), "{text}");
        assert!(!text.contains("D: remove"), "{text}");
    }

    #[test]
    fn add_and_remove_emit_root_commands() {
        let mut panel = panel(&["make *", "just build"]);

        assert_eq!(panel.on(&key(Key::Char('a'))), None);
        assert!(rendered(&mut panel).contains("Add rule: _"));
        type_text(&mut panel, "npm  run *");
        assert!(rendered(&mut panel).contains("Add rule: npm  run *_"));
        assert_eq!(
            panel.on(&key(Key::Enter)),
            Some(UiMsg::PermissionsAdd(rule("npm run *")))
        );
        assert!(
            !rendered(&mut panel).contains("Add rule:"),
            "back to browsing"
        );

        panel.on(&key(Key::Down));
        assert_eq!(
            panel.on(&key(Key::Delete)),
            Some(UiMsg::PermissionsRemove(rule("just build")))
        );
    }

    #[test]
    fn a_malformed_rule_is_explained_and_not_sent() {
        let mut panel = panel(&[]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "cargo * test");
        assert_eq!(panel.on(&key(Key::Enter)), None);
        let text = rendered(&mut panel);
        assert!(text.contains("final standalone word"), "{text}");
        assert!(
            text.contains("Add rule: cargo * test_"),
            "still editing: {text}"
        );

        // Backspace fixes it; a blank rule is refused too.
        for _ in 0.."cargo * test".len() {
            panel.on(&key(Key::Backspace));
        }
        assert_eq!(panel.on(&key(Key::Enter)), None);
        assert!(rendered(&mut panel).contains("blank"));

        type_text(&mut panel, "make");
        assert_eq!(
            panel.on(&key(Key::Enter)),
            Some(UiMsg::PermissionsAdd(rule("make")))
        );
    }

    #[test]
    fn escape_cancels_adding_before_it_closes_the_panel() {
        let mut panel = panel(&["make *"]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "partial");
        assert_eq!(panel.on(&key(Key::Esc)), None, "cancels the entry only");
        assert!(!rendered(&mut panel).contains("Add rule:"));
        assert_eq!(panel.on(&key(Key::Esc)), Some(UiMsg::PermissionsClose));
    }

    #[test]
    fn typing_while_adding_does_not_trigger_browse_shortcuts() {
        let mut panel = panel(&["make *"]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "add dir");
        // `a` and `d` were text, not commands.
        assert!(rendered(&mut panel).contains("Add rule: add dir_"));
    }

    #[test]
    fn selection_is_clamped_when_rules_are_removed() {
        let mut panel = panel(&["a", "b", "c"]);
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        assert!(rendered(&mut panel).contains("> c"));
        panel.set_session(&["a"]);
        assert!(rendered(&mut panel).contains("> a"));
    }

    #[test]
    fn the_selection_does_not_jump_back_when_the_rules_shrink_then_grow() {
        let mut panel = panel(&["a", "b", "c"]);
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        panel.set_session(&["a"]);
        assert!(rendered(&mut panel).contains("> a"));
        panel.set_session(&["a", "b", "c"]);
        let text = rendered(&mut panel);
        assert!(text.contains("> a") && !text.contains("> c"), "{text}");
    }
}
