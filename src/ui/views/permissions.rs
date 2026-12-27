//! The `/permissions` panel: every effective shell Permission Rule and MCP Rule, grouped by where
//! it comes from. Session rules are editable; Config and Default rules are read-only, with the
//! Config rules annotated by the file they came from. The rule being typed is always a shell
//! rule: MCP Rules come from the prompt and `miso.toml`.
//!
//! [`PermissionsPanel`] is the mounted component and the panel itself: it selects the Session
//! rules from the Agent Store each time it draws or reads a key, so a rule the Agent adds shows
//! without reopening the panel. It keeps the selection, the rule being typed, the error and its
//! scroll as local state; its draw clamps the selection and follows it with the scroll.

use crate::agent::shell_permissions::PermissionRule;
use crate::ui::components::{
    PermissionsData, PermissionsProps, PermissionsSources, PermissionsView, SessionRules,
};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::yolo;
use crate::ui::store::ui::{UiAction, permissions_opens};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::theme;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

pub(crate) struct PermissionsPanel {
    agent: Shared<AgentStore>,
    /// The startup Default and Config rules and paths, formatted once when the panel opens.
    sources: Arc<PermissionsSources>,
    ui: Shared<UiStore>,
    /// How many openings from closed it has started afresh for.
    opens_seen: u64,
    /// Index into the Session rules, shell rules first and then MCP Rules; Config and Default rows
    /// are never selectable.
    selected: usize,
    /// The text being typed while adding a rule.
    adding: Option<String>,
    error: Option<String>,
    /// First visible row; the draw moves it to keep the selection on screen.
    scroll: u16,
    /// The rows drawn, rebuilt only when the props or the width change.
    rows: PermissionsView,
}

impl PermissionsPanel {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        sources: Arc<PermissionsSources>,
        ui: Shared<UiStore>,
    ) -> Self {
        Self {
            agent,
            sources,
            ui,
            opens_seen: 0,
            selected: 0,
            adding: None,
            error: None,
            scroll: 0,
            rows: PermissionsView::default(),
        }
    }

    /// Applies reloaded Default and Config rule sources.
    pub(crate) fn reload_sources(&mut self, sources: Arc<PermissionsSources>) {
        self.sources = sources;
    }

    /// A new opening from closed drops the selection, the rule being typed, the error and the
    /// scroll: the panel is mounted once and shows only while the UI Store has it open.
    fn follow_opening(&mut self) {
        let opens = self.ui.borrow().select(permissions_opens);
        if opens != self.opens_seen {
            self.opens_seen = opens;
            self.selected = 0;
            self.adding = None;
            self.error = None;
            self.scroll = 0;
        }
    }

    /// The Session rules of the root session as last published.
    fn session_rules(&self) -> SessionRules {
        self.agent
            .borrow()
            .select(|session| SessionRules {
                shell: session.shell_rules().clone(),
                mcp: session.mcp_rules().clone(),
            })
            .unwrap_or_default()
    }

    /// What the draw shows: the rules as given, with this panel's entry state. The stored
    /// selection is clamped to the rules now in force, so shrinking and then growing them does
    /// not move the highlight back.
    fn props(&mut self, session: SessionRules) -> PermissionsProps {
        self.selected = self.selected.min(session.len().saturating_sub(1));
        PermissionsProps {
            selected: self.selected,
            adding: self.adding.clone(),
            error: self.error.clone(),
            yolo: yolo(&self.agent.borrow()),
            data: PermissionsData {
                sources: Arc::clone(&self.sources),
                session,
            },
            theme: self.ui.borrow().select(theme),
        }
    }

    /// Handle a key given the Session rules now in force: adding and removing a rule send the
    /// Command straight to the Agent Store; Esc dispatches `UiAction::ClosePermissions` to the UI Store.
    pub(crate) fn on_key(&mut self, key: &KeyEvent, session: &SessionRules) -> Option<UiMsg> {
        self.follow_opening();
        let last = session.len().saturating_sub(1);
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
                        self.agent.borrow_mut().add_shell_rule(rule);
                        None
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
            Key::Esc => {
                self.ui.borrow_mut().dispatch(UiAction::ClosePermissions);
                None
            }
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
            Key::Char('d' | 'D') | Key::Delete => {
                self.remove_selected(session);
                None
            }
            _ => None,
        }
    }
}

impl PermissionsPanel {
    /// Asks the Agent to remove the selected Session rule: a shell rule, or an MCP Rule when the
    /// selection is past the shell rules.
    fn remove_selected(&mut self, session: &SessionRules) {
        let shell_count = session.shell.iter().count();
        let mut agent = self.agent.borrow_mut();
        if self.selected < shell_count {
            if let Some(rule) = session.shell.iter().nth(self.selected).cloned() {
                agent.remove_shell_rule(rule);
            }
        } else if let Some(rule) = session.mcp.iter().nth(self.selected - shell_count).cloned() {
            agent.remove_mcp_rule(rule);
        }
    }
}

impl Component for PermissionsPanel {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.follow_opening();
        let session = self.session_rules();
        let props = self.props(session);
        self.rows.draw(&props, &mut self.scroll, area, frame);
    }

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

impl AppComponent<UiMsg, NoUserEvent> for PermissionsPanel {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        let session = self.session_rules();
        self.on_key(key, &session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::mcp_permissions::{McpRule, McpRules};
    use crate::agent::protocol::Action;
    use crate::agent::shell_permissions::ShellRules;
    use crate::ui::components::PermissionsSources;
    use std::sync::Arc;

    fn key(code: Key) -> Event<NoUserEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    fn mcp_rule(text: &str) -> McpRule {
        McpRule::try_from(text.to_owned()).unwrap()
    }

    fn mcp_rules(texts: &[&str]) -> McpRules {
        McpRules::try_from(texts.iter().map(|t| mcp_rule(t)).collect::<Vec<_>>()).unwrap()
    }

    /// A panel together with the Session rules the Agent Store would give it.
    struct Fixture {
        panel: PermissionsPanel,
        session: SessionRules,
        ui: Shared<UiStore>,
        commands: crate::ui::store::test_support::ActionReceiver,
    }

    impl Fixture {
        fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
            let key = event.as_keyboard().unwrap();
            self.panel.on_key(key, &self.session)
        }

        fn set_session(&mut self, session: &[&str]) {
            self.session.shell =
                ShellRules::try_from(session.iter().map(|t| rule(t)).collect::<Vec<_>>()).unwrap();
        }

        fn set_session_mcp(&mut self, rules: &[&str]) {
            self.session.mcp = mcp_rules(rules);
        }

        /// The Config MCP Rules the panel was opened with.
        fn set_config_mcp(&mut self, rules: &[&str]) {
            self.panel.sources = Arc::new(PermissionsSources {
                config_mcp: rules.iter().map(|text| mcp_rule(text)).collect(),
                ..(*self.panel.sources).clone()
            });
        }

        fn props(&mut self) -> PermissionsProps {
            self.panel.props(self.session.clone())
        }

        /// The Commands the panel sent since the last call.
        fn sent(&mut self) -> Vec<Action> {
            std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
        }
    }

    fn panel(session: &[&str]) -> Fixture {
        let wire = crate::ui::store::agent::remote::fake::FakeConnection::default();
        let agent = crate::ui::store::test_support::detached_over(&wire);
        panel_over(agent, wire, session)
    }

    /// A panel over `agent`, whose commands go out on `wire`.
    fn panel_over(
        agent: crate::ui::store::agent::AgentStore,
        wire: crate::ui::store::agent::remote::fake::FakeConnection,
        session: &[&str],
    ) -> Fixture {
        let sources = Arc::new(PermissionsSources {
            defaults: vec![rule("ls *"), rule("pwd")],
            config: vec![rule("cargo test *")],
            config_mcp: Vec::new(),
            config_path: "/home/u/.config/miso/miso.toml".into(),
            read_roots: vec!["/home/u/code/other-repo".into()],
        });
        let ui = Shared::<UiStore>::default();
        let mut fixture = Fixture {
            panel: PermissionsPanel::new(Shared::new(agent), sources, ui.clone()),
            session: SessionRules::default(),
            ui,
            commands: crate::ui::store::test_support::ActionReceiver::over(wire),
        };
        fixture.set_session(session);
        fixture
    }

    #[test]
    fn the_yolo_line_shows_only_while_yolo_is_on() {
        assert!(!rendered(&mut panel(&["make *"])).contains("Yolo Mode on"));

        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        let mut session = fixture.live.session().clone();
        crate::agent::types::apply_decider(&mut session, |session| session.set_yolo(true)).unwrap();
        fixture.publish(&session);
        let mut store = fixture.store();
        store.pin_root();
        let wire = crate::ui::store::agent::remote::fake::FakeConnection::default();
        let mut panel = panel_over(store, wire, &["make *"]);
        let text = rendered(&mut panel);
        assert!(
            text.contains(
                "Yolo Mode on: readable in-workspace shell calls run without a prompt; unreadable or outside-workspace ones are refused; a program run by a path outside the workspace follows the rules below; MCP calls run without a prompt"
            ),
            "{text}"
        );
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
        crate::ui::components::permissions_lines(&panel.props())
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
        assert_eq!(panel.on(&key(Key::Char('d'))), None);
        assert_eq!(
            panel.sent(),
            vec![Action::RemoveSessionShellRule(rule("just build"))]
        );

        // With no Session rules there is nothing to remove, whatever is on screen.
        let mut only_readonly = self::panel(&[]);
        assert_eq!(only_readonly.on(&key(Key::Char('d'))), None);
        assert_eq!(only_readonly.on(&key(Key::Delete)), None);
        assert!(only_readonly.sent().is_empty());
        let text = rendered(&mut only_readonly);
        assert!(text.contains("(none)"), "{text}");
        assert!(!text.contains("D: remove"), "{text}");
    }

    #[test]
    fn mcp_rules_are_listed_by_source_and_only_session_ones_can_be_removed() {
        let mut panel = panel(&["make *"]);
        panel.set_session_mcp(&["docs/fetch"]);
        panel.set_config_mcp(&["docs/search"]);
        let text = rendered(&mut panel);

        let at = |heading: &str| {
            text.find(heading)
                .unwrap_or_else(|| panic!("{heading}\n{text}"))
        };
        let session = at("Session rules (editable)");
        let session_mcp = at("Session MCP rules (editable)");
        let config = at("Config rules (read-only, from /home/u/.config/miso/miso.toml)");
        let config_mcp = at("Config MCP rules (read-only, from /home/u/.config/miso/miso.toml)");
        let defaults = at("Default rules (read-only)");
        assert!(
            session < session_mcp
                && session_mcp < config
                && config < config_mcp
                && config_mcp < defaults,
            "{text}"
        );

        // The selection runs over the shell rules and then the Session MCP Rules, and never
        // reaches the Config one.
        assert!(text.contains("> make *"), "{text}");
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        let text = rendered(&mut panel);
        assert!(text.contains("> docs/fetch"), "{text}");
        assert!(!text.contains("> docs/search"), "{text}");
        assert_eq!(panel.on(&key(Key::Char('d'))), None);
        assert_eq!(
            panel.sent(),
            vec![Action::RemoveSessionMcpRule(mcp_rule("docs/fetch"))]
        );

        panel.on(&key(Key::Up));
        assert_eq!(panel.on(&key(Key::Delete)), None);
        assert_eq!(
            panel.sent(),
            vec![Action::RemoveSessionShellRule(rule("make *"))]
        );
    }

    #[test]
    fn config_mcp_rules_alone_offer_nothing_to_remove() {
        let mut panel = panel(&[]);
        panel.set_config_mcp(&["docs/search"]);

        assert_eq!(panel.on(&key(Key::Char('d'))), None);
        assert_eq!(panel.on(&key(Key::Delete)), None);

        assert!(panel.sent().is_empty());
        let text = rendered(&mut panel);
        assert!(text.contains("docs/search"), "{text}");
        assert!(!text.contains("D: remove"), "{text}");
    }

    #[test]
    fn a_typed_server_and_tool_is_a_shell_rule_not_an_mcp_rule() {
        let mut panel = panel(&[]);
        panel.set_session_mcp(&["docs/fetch"]);
        let text = rendered(&mut panel);
        assert!(text.contains("not typed here"), "{text}");

        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "docs/search");
        assert_eq!(panel.on(&key(Key::Enter)), None);

        assert_eq!(
            panel.sent(),
            vec![Action::AddSessionShellRules(vec![rule("docs/search")])]
        );
    }

    #[test]
    fn an_mcp_rule_with_a_newline_or_control_characters_stays_on_one_clean_row() {
        let mut panel = panel(&[]);
        panel.set_session_mcp(&["docs/a\nb\u{1b}[31m"]);
        panel.set_config_mcp(&["docs/c\nd"]);

        let props = panel.props();
        let (lines, _) = crate::ui::components::permissions_lines(&props);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();

        assert!(
            texts.iter().any(|row| row.trim() == "> docs/a\\nb"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|row| row.trim() == "docs/c\\nd"),
            "{texts:?}"
        );
        assert!(
            texts.iter().all(|row| !row.contains(['\n', '\u{1b}'])),
            "{texts:?}"
        );
    }

    #[test]
    fn without_mcp_rules_the_panel_draws_no_mcp_section() {
        let mut panel = panel(&["make *"]);

        let text = rendered(&mut panel);

        assert!(!text.contains("MCP"), "{text}");
        assert!(!text.contains("not typed here"), "{text}");
    }

    #[test]
    fn add_and_remove_emit_root_commands() {
        let mut panel = panel(&["make *", "just build"]);

        assert_eq!(panel.on(&key(Key::Char('a'))), None);
        assert!(rendered(&mut panel).contains("Add rule: _"));
        type_text(&mut panel, "npm  run *");
        assert!(rendered(&mut panel).contains("Add rule: npm  run *_"));
        assert_eq!(panel.on(&key(Key::Enter)), None);
        assert_eq!(
            panel.sent(),
            vec![Action::AddSessionShellRules(vec![rule("npm run *")])]
        );
        assert!(
            !rendered(&mut panel).contains("Add rule:"),
            "back to browsing"
        );

        panel.on(&key(Key::Down));
        assert_eq!(panel.on(&key(Key::Delete)), None);
        assert_eq!(
            panel.sent(),
            vec![Action::RemoveSessionShellRule(rule("just build"))]
        );
    }

    #[test]
    fn a_malformed_rule_is_explained_and_not_sent() {
        let mut panel = panel(&[]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "cargo * test");
        assert_eq!(panel.on(&key(Key::Enter)), None);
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
        assert_eq!(panel.on(&key(Key::Enter)), None);
        assert!(rendered(&mut panel).contains("blank"));

        type_text(&mut panel, "make");
        assert_eq!(panel.on(&key(Key::Enter)), None);
        assert_eq!(
            panel.sent(),
            vec![Action::AddSessionShellRules(vec![rule("make")])]
        );
    }

    #[test]
    fn escape_cancels_adding_before_it_closes_the_panel() {
        use crate::ui::store::ui::permissions_open;
        let mut panel = panel(&["make *"]);
        panel.ui.borrow_mut().dispatch(UiAction::OpenPermissions);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "partial");
        assert_eq!(panel.on(&key(Key::Esc)), None, "cancels the entry only");
        assert!(!rendered(&mut panel).contains("Add rule:"));
        assert!(panel.ui.borrow().select(permissions_open));
        assert_eq!(panel.on(&key(Key::Esc)), None);
        assert!(!panel.ui.borrow().select(permissions_open));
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

    #[test]
    fn reopening_the_panel_drops_the_selection_and_the_rule_being_typed() {
        let mut panel = panel(&["make *", "just build", "cargo *"]);
        panel.ui.borrow_mut().dispatch(UiAction::OpenPermissions);
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        assert_eq!(panel.props().selected, 2);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "git");
        assert_eq!(panel.props().adding.as_deref(), Some("git"));

        panel.ui.borrow_mut().dispatch(UiAction::ClosePermissions);
        panel.ui.borrow_mut().dispatch(UiAction::OpenPermissions);
        panel.on(&key(Key::Down));
        let props = panel.props();
        assert_eq!(props.adding, None);
        assert_eq!(props.error, None);
        assert_eq!(props.selected, 1, "a fresh panel starts on the first rule");
    }
}
