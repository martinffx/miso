//! The Status Bar Component: the Model ID in force, the git branch and its diff.

use crate::theme;
use crate::types::UiMsg;
use miso_core::config::ModelId;
use miso_ui_components::Memo;
use miso_ui_components::StatusBarProps;
use miso_ui_components::theme::UiTheme;
use miso_ui_store::agent::model_name;
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Status Bar's props. A Model ID picked and not yet in force wins over the
/// Session's; before a Session is published the startup Model ID shows.
pub(crate) fn status_bar_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    startup_model: &str,
    theme: &UiTheme,
) -> StatusBarProps {
    let git = ui.borrow().select(|ui| ui.git.clone());
    let agent = agent.borrow();
    StatusBarProps {
        model: match agent.root().map(|session| session.runtime()) {
            Some(miso_core::types::SessionRuntime::Acp { provider, .. }) => {
                let caps = agent.root().and_then(|s| s.live().runtime_capabilities());
                let name = caps
                    .and_then(|c| c.current_model.as_deref())
                    .unwrap_or("default");
                let name = miso_ui_components::text::escaped_line(name);
                let delegation = if caps.is_some_and(|c| c.delegation) {
                    "available"
                } else {
                    "unavailable"
                };
                format!("{provider} CLI runs tools · {name} · delegation {delegation}")
            }
            _ => model_name(&agent, startup_model, ModelId::to_string),
        },
        git,
        usage: agent
            .select(|session| session.usage_with_running_subagents())
            .unwrap_or_default(),
        theme: theme.clone(),
    }
}

/// The Status Bar: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the Model ID, the Git Snapshot, the Session usage or the theme
/// changes.
pub struct StatusBar {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    startup_model: String,
    line: Memo<(StatusBarProps, u16), Arc<Line<'static>>>,
}

impl StatusBar {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>, startup_model: String) -> Self {
        Self {
            agent,
            ui,
            startup_model,
            line: Memo::new(),
        }
    }

    /// Applies the reloaded startup model as the fallback before a Session names one.
    pub fn set_startup_model(&mut self, model: String) {
        self.startup_model = model;
    }

    /// The line for the props the stores hold now on a row `width` cells wide, built only when
    /// the props or the width changed since the last call; an unchanged line is the same `Arc`.
    pub fn current_line(&mut self, width: u16) -> Arc<Line<'static>> {
        let props = status_bar_props(
            &self.agent,
            &self.ui,
            &self.startup_model,
            &self.ui.borrow().select(theme),
        );
        Arc::clone(self.line.get((props, width), |(props, width)| {
            Arc::new(props.line(*width))
        }))
    }
}

impl Component for StatusBar {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.ui.borrow().select(theme).secondary;
        let line = Line::clone(&self.current_line(area.width));
        frame.render_widget(Paragraph::new(line).style(style), area);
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

impl AppComponent<UiMsg, NoUserEvent> for StatusBar {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::config::ModelId;
    use miso_core::config::ThemeName;
    use miso_core::git_snapshot::DiffStat;
    use miso_core::types::apply_model;
    use miso_core::types::{CallCost, CallUsage, ContextFill, SessionUsage, apply_certain_decider};
    use miso_ui_components::footer::GitSnapshot;
    use miso_ui_store::test_support::LiveFixture;
    use miso_ui_store::ui::UiAction;

    fn branch(diff: Option<(u32, u32)>) -> GitSnapshot {
        GitSnapshot::Branch {
            name: "main".into(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }

    /// An Agent Store whose Session carries a model other than the ones the tests pick, so a pick
    /// is pending; the fixture and the receiver keep the Agent reachable.
    struct Agent {
        store: Shared<AgentStore>,
        _fixture: LiveFixture,
        _rx: miso_ui_store::test_support::ActionReceiver,
    }

    fn agent() -> Agent {
        let mut fixture = LiveFixture::new();
        let mut session = fixture.live.session().clone();
        apply_model(&mut session, "openai/current".parse().unwrap());
        fixture.publish(&session);
        let rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        Agent {
            store: Shared::new(store),
            _fixture: fixture,
            _rx: rx,
        }
    }

    impl Agent {
        /// Plays the Agent recording one call of `input` and `output` tokens, billed `micro_usd`
        /// with a 1,000 token window, then has the store pin the published Session. The provider
        /// types are reached through a default `SessionUsage`, never imported.
        fn record_call(&mut self, input: u64, output: u64, micro_usd: u64) {
            let mut call = CallUsage {
                tokens: SessionUsage::default().tokens,
                cost: CallCost::Unknown,
                context: ContextFill {
                    used: 0,
                    window: Some(1_000),
                },
            };
            call.tokens.input = input;
            call.tokens.output = output;
            call.context.used = input + output;
            let mut billed = SessionUsage::default().cost;
            billed.0 = micro_usd;
            call.cost = CallCost::Billed(billed);
            let mut session = self._fixture.live.session().clone();
            apply_certain_decider(&mut session, |session| {
                session.record_usage(&"openai/gpt-a".parse::<ModelId>().unwrap(), call)
            });
            self._fixture.publish(&session);
            let mut store = self.store.borrow_mut();
            store.drain_inbound();
            store.pin_root();
        }
    }

    fn set_footer(agent: &Agent, ui: &Shared<UiStore>, model: &str, git: Option<GitSnapshot>) {
        agent
            .store
            .borrow_mut()
            .set_model(format!("openai/{model}").parse::<ModelId>().unwrap(), None);
        if let Some(git) = git {
            ui.borrow_mut().dispatch(UiAction::Git(git));
        }
    }

    fn row(model: &str, git: Option<GitSnapshot>) -> String {
        let ui = Shared::new(UiStore::default());
        let agent = agent();
        set_footer(&agent, &ui, model, git);
        let mut bar = StatusBar::new(agent.store.clone(), ui, "startup".into());
        drawn(&mut bar)
    }

    /// The row the Status Bar draws.
    fn drawn(bar: &mut StatusBar) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| bar.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..40)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn the_cli_stays_in_control_until_it_confirms_a_model_change() {
        let mut agent = agent();
        agent._fixture.edit(|s| {
            miso_core::types::apply_decider(s, |s| {
                s.bind_acp(
                    s.settings().model.provider(),
                    String::from("external").try_into().unwrap(),
                )
            })
            .unwrap();
        });
        agent
            ._fixture
            .live_change(miso_core::types::LiveChange::RuntimeCapabilities(Some(
                Arc::new(miso_core::types::RuntimeCapabilities {
                    current_model: Some("two".into()),
                    ..Default::default()
                }),
            )));
        let mut store = agent.store.borrow_mut();
        store.drain_inbound();
        store.pin_root();
        store.set_model("openai/rejected".parse().unwrap(), None);
        drop(store);
        let mut bar = StatusBar::new(
            agent.store,
            Shared::new(UiStore::default()),
            "startup".into(),
        );
        let shown = wide(&mut bar);
        assert!(shown.contains("openai CLI runs tools"), "{shown}");
        assert!(shown.contains("two"), "{shown}");
        assert!(shown.contains("delegation unavailable"), "{shown}");
        assert!(!shown.contains("rejected"), "{shown}");
    }

    #[test]
    fn an_unchanged_frame_reuses_the_line_and_a_new_model_git_or_theme_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let agent = agent();
        let mut bar = StatusBar::new(agent.store.clone(), ui.clone(), "startup".into());
        set_footer(&agent, &ui, "gpt-5", None);
        assert_eq!(drawn(&mut bar), "  gpt-5");
        let first = bar.current_line(40);
        assert_eq!(drawn(&mut bar), "  gpt-5");
        assert!(
            Arc::ptr_eq(&bar.current_line(40), &first),
            "an unchanged frame reuses the line"
        );

        set_footer(&agent, &ui, "gpt-6", None);
        assert_eq!(drawn(&mut bar), "  gpt-6");
        let after_model = bar.current_line(40);
        assert!(
            !Arc::ptr_eq(&after_model, &first),
            "a new model rebuilds the line"
        );

        set_footer(&agent, &ui, "gpt-6", Some(branch(Some((3, 1)))));
        assert_eq!(drawn(&mut bar), "  gpt-6   ⎇ main  (+3,-1)");
        let after_git = bar.current_line(40);
        assert!(
            !Arc::ptr_eq(&after_git, &after_model),
            "a new Git Snapshot rebuilds the line"
        );

        ui.borrow_mut()
            .dispatch(UiAction::Theme(ThemeName::Dracula));
        assert_eq!(drawn(&mut bar), "  gpt-6   ⎇ main  (+3,-1)");
        assert!(
            !Arc::ptr_eq(&bar.current_line(40), &after_git),
            "a new theme rebuilds the line"
        );
    }

    #[test]
    fn a_published_session_with_usage_shows_the_segment_and_without_it_the_row_is_unchanged() {
        let ui = Shared::new(UiStore::default());
        let mut agent = agent();
        set_footer(&agent, &ui, "gpt-5", None);
        let mut bar = StatusBar::new(agent.store.clone(), ui, "startup".into());
        assert_eq!(wide(&mut bar), "  gpt-5");

        agent.record_call(500, 20, 420_000);

        assert_eq!(
            wide(&mut bar),
            format!(
                "  gpt-5{}520 (52%) · ↑500 ↓20 · ⟳0 (0.0%) · $0.42",
                " ".repeat(32)
            ),
            "the usage ends one cell from the right edge"
        );
        assert_eq!(wide(&mut bar), wide(&mut bar), "a second draw is the same");
    }

    #[test]
    fn a_running_subagents_usage_joins_the_total_and_is_not_counted_twice_once_it_settles() {
        use miso_core::types::RunOutcome;
        use miso_ui_store::test_support::{
            child_with_outcome, deliver, publish_child, with_outcome,
        };
        let ui = Shared::new(UiStore::default());
        let mut agent = agent();
        agent.record_call(500, 20, 420_000);
        let total = |agent: &Agent| {
            status_bar_props(&agent.store, &ui, "startup", &UiTheme::default()).usage
        };

        let mut child = child_with_outcome(agent._fixture.live.session(), "general", None);
        apply_certain_decider(&mut child, |s| {
            s.record_usage(
                &"openai/gpt-a".parse::<ModelId>().unwrap(),
                CallUsage {
                    tokens: {
                        let mut tokens = SessionUsage::default().tokens;
                        tokens.input = 1_000;
                        tokens.output = 100;
                        tokens
                    },
                    cost: CallCost::Billed(miso_core::provider::types::MicroUsd(2_000_000)),
                    context: ContextFill {
                        used: 1_100,
                        window: None,
                    },
                },
            )
        });
        {
            let mut store = agent.store.borrow_mut();
            publish_child(&mut agent._fixture, &mut store, child.clone());
        }
        let running = total(&agent);
        assert_eq!(running.tokens.input, 1_500);
        assert_eq!(running.tokens.output, 120);
        assert_eq!(running.cost.0, 2_420_000);

        let settled = with_outcome(
            &child,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        {
            let mut store = agent.store.borrow_mut();
            publish_child(&mut agent._fixture, &mut store, settled.clone());
            deliver(&mut agent._fixture, &mut store, &settled);
        }
        assert_eq!(total(&agent), running, "a settled Subagent is counted once");
    }

    #[test]
    fn the_line_is_reused_while_usage_is_unchanged_and_rebuilt_when_it_changes() {
        let ui = Shared::new(UiStore::default());
        let mut agent = agent();
        set_footer(&agent, &ui, "gpt-5", None);
        let mut bar = StatusBar::new(agent.store.clone(), ui, "startup".into());
        agent.record_call(500, 20, 420_000);
        let first = bar.current_line(80);
        assert!(Arc::ptr_eq(&bar.current_line(80), &first));

        agent.record_call(100, 10, 10_000);

        let second = bar.current_line(80);
        assert!(!Arc::ptr_eq(&second, &first), "new usage rebuilds the line");
        assert!(Arc::ptr_eq(&bar.current_line(80), &second));
        assert!(
            !Arc::ptr_eq(&bar.current_line(60), &second),
            "a new width rebuilds the line"
        );
    }

    /// The row the Status Bar draws on a wide terminal.
    fn wide(bar: &mut StatusBar) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 1)).unwrap();
        terminal
            .draw(|frame| bar.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..80)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn the_row_shows_the_model_and_git() {
        let cases = [
            (row("gpt-5", None), "  gpt-5"),
            (row("gpt-5", Some(GitSnapshot::NoBranch)), "  gpt-5"),
            (row("gpt-5", Some(branch(None))), "  gpt-5   ⎇ main"),
            (
                row("gpt-5", Some(branch(Some((3, 1))))),
                "  gpt-5   ⎇ main  (+3,-1)",
            ),
            (row("bad\u{1b}[31mred", None), "  badred"),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }

    #[test]
    fn a_client_shows_the_model_its_session_carries_never_the_startup_name() {
        // A Client always attaches to a Session, so the startup name is never consulted.
        let mut bar = StatusBar::new(
            agent().store,
            Shared::new(UiStore::default()),
            "startup".into(),
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| bar.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = (0..40).map(|x| buffer[(x, 0)].symbol()).collect();
        assert_eq!(text.trim_end(), "  current");
    }
}
