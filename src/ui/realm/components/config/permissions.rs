//! The Permissions body of the Config Panel: every effective shell Permission Rule, grouped by where it comes
//! from. Session rules are editable; Config and Default rules are read-only, with the Config
//! rules annotated by the file they came from.
//!
//! [`PermissionsBody`] is the body the Config Panel draws and gives keys to: it selects the Session
//! rules from the Agent Store each time it draws or reads a key, so a rule the Agent adds shows
//! without reopening the panel. It keeps the selection, the rule being typed, the error and its
//! scroll as local state; its draw clamps the selection and follows it with the scroll.

use super::BodyOutcome;
use crate::agent::protocol::Command;
use crate::agent::shell_permissions::{PermissionRule, ShellRules};
use crate::ui::store::{AgentStore, Shared};
use crate::ui::theme::UiTheme;
use crate::ui::views::{PermissionsData, PermissionsProps, PermissionsSources, PermissionsView};
use std::sync::Arc;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;

pub(crate) struct PermissionsBody {
    agent: Shared<AgentStore>,
    /// The startup Default and Config rules and paths, formatted once when the panel opens.
    sources: Arc<PermissionsSources>,
    theme: UiTheme,
    /// Index into the Session rules; Config and Default rows are never selectable.
    selected: usize,
    /// The text being typed while adding a rule.
    adding: Option<String>,
    error: Option<String>,
    /// First visible row; the draw moves it to keep the selection on screen.
    scroll: u16,
    /// The rows drawn, rebuilt only when the props or the width change.
    rows: PermissionsView,
}

impl PermissionsBody {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        sources: Arc<PermissionsSources>,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            sources,
            theme,
            selected: 0,
            adding: None,
            error: None,
            scroll: 0,
            rows: PermissionsView::default(),
        }
    }

    /// True while a rule is being typed, when Tab is text for this body and not a tab switch.
    pub(crate) fn is_entering_text(&self) -> bool {
        self.adding.is_some()
    }

    pub(crate) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let session = self.session_rules();
        let props = self.props(session);
        self.rows.draw(&props, &mut self.scroll, area, frame);
    }

    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
    }

    /// The Session rules of the root session as last published.
    fn session_rules(&self) -> ShellRules {
        self.agent
            .borrow()
            .select(|session| session.shell_rules().clone())
            .unwrap_or_default()
    }

    /// What the draw shows: the rules as given, with this panel's entry state. The stored
    /// selection is clamped to the rules now in force, so shrinking and then growing them does
    /// not move the highlight back.
    fn props(&mut self, session: ShellRules) -> PermissionsProps {
        self.selected = self.selected.min(session.iter().count().saturating_sub(1));
        PermissionsProps {
            selected: self.selected,
            adding: self.adding.clone(),
            error: self.error.clone(),
            data: PermissionsData {
                sources: Arc::clone(&self.sources),
                session,
            },
            theme: self.theme.clone(),
        }
    }

    /// Handle a key against the Session rules now in the Agent Store.
    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> BodyOutcome {
        let session = self.session_rules();
        self.on_key_with(key, &session)
    }

    /// Handle a key given the Session rules now in force: adding and removing a rule send the
    /// Command straight to the Agent Store; closing and moving above the first row are answered to the Config Panel.
    fn on_key_with(&mut self, key: &KeyEvent, session: &ShellRules) -> BodyOutcome {
        let last = session.iter().count().saturating_sub(1);
        self.selected = self.selected.min(last);

        if let Some(text) = self.adding.as_mut() {
            return match key.code {
                Key::Esc => {
                    self.adding = None;
                    self.error = None;
                    BodyOutcome::Handled
                }
                Key::Enter => match PermissionRule::try_from(text.clone()) {
                    Ok(rule) => {
                        self.adding = None;
                        self.error = None;
                        self.agent
                            .borrow_mut()
                            .dispatch(Command::AddSessionShellRules(vec![rule]));
                        BodyOutcome::Handled
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        BodyOutcome::Handled
                    }
                },
                Key::Backspace => {
                    text.pop();
                    BodyOutcome::Handled
                }
                Key::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    text.push(ch);
                    BodyOutcome::Handled
                }
                _ => BodyOutcome::Handled,
            };
        }

        match key.code {
            Key::Esc => BodyOutcome::Close,
            Key::Up if self.selected == 0 => BodyOutcome::AboveFirstRow,
            Key::Up => {
                self.selected -= 1;
                BodyOutcome::Handled
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(last);
                BodyOutcome::Handled
            }
            Key::Char('a' | 'A') => {
                self.adding = Some(String::new());
                self.error = None;
                BodyOutcome::Handled
            }
            Key::Char('d' | 'D') | Key::Delete => {
                if let Some(rule) = session.iter().nth(self.selected).cloned() {
                    self.agent
                        .borrow_mut()
                        .dispatch(Command::RemoveSessionShellRule(rule));
                }
                BodyOutcome::Handled
            }
            _ => BodyOutcome::Handled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::UiTheme;
    use crate::ui::views::PermissionsSources;
    use std::sync::Arc;
    use tuirealm::event::{Event, NoUserEvent};

    fn key(code: Key) -> Event<NoUserEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    /// A panel together with the Session rules the Agent Store would give it.
    struct Fixture {
        panel: PermissionsBody,
        session: ShellRules,
        commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    }

    impl Fixture {
        fn on(&mut self, event: &Event<NoUserEvent>) -> BodyOutcome {
            let key = event.as_keyboard().unwrap();
            self.panel.on_key_with(key, &self.session)
        }

        fn set_session(&mut self, session: &[&str]) {
            self.session =
                ShellRules::try_from(session.iter().map(|t| rule(t)).collect::<Vec<_>>()).unwrap();
        }

        fn props(&mut self) -> PermissionsProps {
            self.panel.props(self.session.clone())
        }

        /// The Commands the panel sent since the last call.
        fn sent(&mut self) -> Vec<Command> {
            std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
        }
    }

    fn panel(session: &[&str]) -> Fixture {
        let sources = Arc::new(PermissionsSources {
            defaults: vec![rule("ls *"), rule("pwd")],
            config: vec![rule("cargo test *")],
            config_path: "/home/u/.config/miso/miso.toml".into(),
            read_roots: vec!["/home/u/code/other-repo".into()],
        });
        let (tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let mut fixture = Fixture {
            panel: PermissionsBody::new(
                Shared::new(AgentStore::detached().with_sink(tx)),
                sources,
                UiTheme::default(),
            ),
            session: ShellRules::default(),
            commands,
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
        assert_eq!(panel.on(&key(Key::Char('d'))), BodyOutcome::Handled);
        assert_eq!(
            panel.sent(),
            vec![Command::RemoveSessionShellRule(rule("just build"))]
        );

        // With no Session rules there is nothing to remove, whatever is on screen.
        let mut only_readonly = self::panel(&[]);
        assert_eq!(only_readonly.on(&key(Key::Char('d'))), BodyOutcome::Handled);
        assert_eq!(only_readonly.on(&key(Key::Delete)), BodyOutcome::Handled);
        assert!(only_readonly.sent().is_empty());
        let text = rendered(&mut only_readonly);
        assert!(text.contains("(none)"), "{text}");
        assert!(!text.contains("D: remove"), "{text}");
    }

    #[test]
    fn add_and_remove_emit_root_commands() {
        let mut panel = panel(&["make *", "just build"]);

        assert_eq!(panel.on(&key(Key::Char('a'))), BodyOutcome::Handled);
        assert!(rendered(&mut panel).contains("Add rule: _"));
        type_text(&mut panel, "npm  run *");
        assert!(rendered(&mut panel).contains("Add rule: npm  run *_"));
        assert_eq!(panel.on(&key(Key::Enter)), BodyOutcome::Handled);
        assert_eq!(
            panel.sent(),
            vec![Command::AddSessionShellRules(vec![rule("npm run *")])]
        );
        assert!(
            !rendered(&mut panel).contains("Add rule:"),
            "back to browsing"
        );

        panel.on(&key(Key::Down));
        assert_eq!(panel.on(&key(Key::Delete)), BodyOutcome::Handled);
        assert_eq!(
            panel.sent(),
            vec![Command::RemoveSessionShellRule(rule("just build"))]
        );
    }

    #[test]
    fn a_malformed_rule_is_explained_and_not_sent() {
        let mut panel = panel(&[]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "cargo * test");
        assert_eq!(panel.on(&key(Key::Enter)), BodyOutcome::Handled);
        assert!(panel.sent().is_empty());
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
        assert_eq!(panel.on(&key(Key::Enter)), BodyOutcome::Handled);
        assert!(rendered(&mut panel).contains("blank"));

        type_text(&mut panel, "make");
        assert_eq!(panel.on(&key(Key::Enter)), BodyOutcome::Handled);
        assert_eq!(
            panel.sent(),
            vec![Command::AddSessionShellRules(vec![rule("make")])]
        );
    }

    #[test]
    fn escape_cancels_adding_before_it_closes_the_panel() {
        let mut panel = panel(&["make *"]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "partial");
        assert_eq!(
            panel.on(&key(Key::Esc)),
            BodyOutcome::Handled,
            "cancels the entry only"
        );
        assert!(!rendered(&mut panel).contains("Add rule:"));
        assert_eq!(panel.on(&key(Key::Esc)), BodyOutcome::Close);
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
