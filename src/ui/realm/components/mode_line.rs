//! The Mode Line Component: the active mode, or the Exit Confirmation prompt while it is armed, or
//! the keys of the Agent List, of select mode or of find while it has them, or for a moment how
//! a copy ended.

use crate::identity::same_by_eq;
use crate::ui::components::Memo;
use crate::ui::components::footer::{CopyOutcome, copy_outcome_line};
use crate::ui::components::theme::UiTheme;
use crate::ui::components::{ModeLineKeys, ModeLineProps};
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{auto_approval, mode, yolo};
use crate::ui::store::composer::DraftKind;
use crate::ui::store::screen::{Keys, current};
use crate::ui::store::ui::{
    TranscriptMode, copy_notice, exit_armed, key_hints, theme, transcript_mode,
};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use std::time::Instant;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// What the Mode Line shows: how a copy just ended, the selection hint while the Agent List has
/// the keys, select mode's or find's keys while the Transcript has them, the shell hint while a Shell Draft
/// is open, otherwise the Mode.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ModeLineView {
    Select(UiTheme),
    SelectMode(UiTheme),
    Find(UiTheme),
    Shell(UiTheme),
    Copy(CopyOutcome, UiTheme),
    Mode(ModeLineProps),
}

same_by_eq!(ModeLineView);

impl ModeLineView {
    fn line(&self) -> Line<'static> {
        match self {
            Self::Select(theme) => Line::from(Span::styled("  ↑/↓ to select", theme.accent_bold)),
            Self::SelectMode(theme) => Line::from(Span::styled(
                "  arrows move · space marks · enter copies · esc exits",
                theme.accent_bold,
            )),
            Self::Find(theme) => Line::from(Span::styled(
                "  ctrl+n newer · ctrl+p older · enter stays · esc returns",
                theme.accent_bold,
            )),
            Self::Shell(theme) => Line::from(Span::styled(
                "  ! shell command (esc to exit)",
                theme.accent_bold,
            )),
            Self::Copy(outcome, theme) => copy_outcome_line(outcome, theme),
            Self::Mode(props) => props.line(),
        }
    }
}

/// Selector: what the Mode Line shows. A copy that just ended comes first, though not over an
/// armed Exit Confirmation. While the Agent List has the keys it is the selection hint, in select
/// mode and find their keys unless the Exit Confirmation is armed, and while a Shell Draft is
/// open the shell hint. Otherwise
/// the mode is the Session's once published (a blank mode changes nothing), the startup mode
/// before that, and the Exit Confirmation is armed while `now` is inside its window and the draft
/// is the one it was armed on.
pub(crate) fn mode_line_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    startup_mode: &str,
    now: Instant,
    theme: &UiTheme,
) -> ModeLineView {
    let agent = agent.borrow();
    let draft = composer.borrow().draft().clone();
    let (exit_armed, copied) = ui.borrow().select(|ui| {
        (
            exit_armed(ui, now, &draft),
            copy_notice(ui, now).map(|result| result.outcome.clone()),
        )
    });
    if let Some(outcome) = copied
        && !exit_armed
    {
        return ModeLineView::Copy(outcome, theme.clone());
    }
    match ui.borrow().select(|ui| current(&agent, ui).keys) {
        Keys::AgentList => return ModeLineView::Select(theme.clone()),
        Keys::Transcript if !exit_armed => {
            return match ui.borrow().select(transcript_mode) {
                Some(TranscriptMode::Find) => ModeLineView::Find(theme.clone()),
                _ => ModeLineView::SelectMode(theme.clone()),
            };
        }
        _ => {}
    }
    if composer.borrow().draft_kind() == DraftKind::Shell {
        return ModeLineView::Shell(theme.clone());
    }
    ModeLineView::Mode(ModeLineProps {
        mode: mode(&agent, startup_mode),
        exit_armed,
        keys: {
            let hints = ui.borrow().select(key_hints);
            ModeLineKeys {
                exit: hints.exit,
                cycle: hints.cycle,
            }
        },
        yolo: yolo(&agent),
        auto_approval: auto_approval(&agent),
        theme: theme.clone(),
    })
}

/// The Mode Line: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the mode, the Shell Draft, the Exit Confirmation, Yolo Mode,
/// `auto_approval`, the copy it reports or the theme changes.
pub(crate) struct ModeLine {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    startup_mode: String,
    clock: Clock,
    line: Memo<ModeLineView, Arc<Line<'static>>>,
}

impl ModeLine {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        composer: Shared<ComposerStore>,
        startup_mode: String,
        clock: Clock,
    ) -> Self {
        Self {
            agent,
            ui,
            composer,
            startup_mode,
            clock,
            line: Memo::new(),
        }
    }

    /// Applies the reloaded startup Mode as the fallback before a Session names one.
    pub(crate) fn set_startup_mode(&mut self, mode: String) {
        self.startup_mode = mode;
    }

    /// The line for the props the stores hold now, built only when they changed since the last
    /// call; an unchanged line is the same `Arc`.
    pub(crate) fn current_line(&mut self) -> Arc<Line<'static>> {
        let props = mode_line_props(
            &self.agent,
            &self.ui,
            &self.composer,
            &self.startup_mode,
            (self.clock)(),
            &self.ui.borrow().select(theme),
        );
        Arc::clone(self.line.get(props, |props| Arc::new(props.line())))
    }
}

impl Component for ModeLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.ui.borrow().select(theme).secondary;
        let line = Line::clone(&self.current_line());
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

impl AppComponent<UiMsg, NoUserEvent> for ModeLine {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::components::prompt::system_clock;
    use crate::ui::store::ui::{
        ActiveTheme, COPY_NOTICE_WINDOW, CopyId, CopyNotice, CopyResult, TranscriptMode, UiAction,
    };
    use std::sync::Mutex;
    use std::time::Duration;

    fn composer() -> Shared<ComposerStore> {
        Shared::new(ComposerStore::new(Arc::default()))
    }

    fn arm_exit(ui: &Shared<UiStore>, composer: &Shared<ComposerStore>) {
        let draft = composer.borrow().draft().clone();
        ui.borrow_mut().dispatch(UiAction::ArmExit {
            at: Instant::now(),
            draft,
        });
    }

    fn row(mode: &str, exit_armed: bool) -> String {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        if exit_armed {
            arm_exit(&ui, &composer);
        }
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            mode.into(),
            system_clock(),
        );
        drawn(&mut line)
    }

    /// The row the Mode Line draws.
    fn drawn(line: &mut ModeLine) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 1)).unwrap();
        terminal
            .draw(|frame| line.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..60)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn an_unchanged_frame_reuses_the_line_and_an_armed_exit_or_new_theme_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            system_clock(),
        );
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        let first = line.current_line();
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        assert!(
            Arc::ptr_eq(&line.current_line(), &first),
            "an unchanged frame reuses the line"
        );

        arm_exit(&ui, &composer);
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");
        let armed = line.current_line();
        assert!(
            !Arc::ptr_eq(&armed, &first),
            "an armed exit rebuilds the line"
        );

        ui.borrow_mut()
            .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");
        assert!(
            !Arc::ptr_eq(&line.current_line(), &armed),
            "a new theme rebuilds the line"
        );
    }

    #[test]
    fn a_finished_copy_is_reported_until_its_window_ends_by_the_clock() {
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let read = Arc::clone(&now);
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            Arc::new(move || *read.lock().unwrap()),
        );
        let set = |at| *now.lock().unwrap() = at;
        let finished = |outcome| {
            UiAction::CopyFinished(CopyNotice {
                result: CopyResult {
                    id: CopyId(1),
                    outcome,
                },
                at: start,
            })
        };
        let mode = "  ⏵⏵ code mode (shift+tab to cycle)";

        for (outcome, text) in [
            (CopyOutcome::Copied, "  Copied to clipboard"),
            (
                CopyOutcome::SentToTerminal,
                "  Sent to the terminal's clipboard",
            ),
            (
                CopyOutcome::Failed("no\n\u{1b}[31mdisplay".into()),
                "  Copy failed: no display",
            ),
        ] {
            ui.borrow_mut().dispatch(finished(outcome));
            set(start + COPY_NOTICE_WINDOW - Duration::from_millis(1));
            assert_eq!(drawn(&mut line), text);
            set(start + COPY_NOTICE_WINDOW);
            assert_eq!(drawn(&mut line), mode);
            set(start);
        }

        // The result of a copy shows over a hint, but never hides the way out.
        composer.borrow_mut().edit("!", 1);
        assert!(drawn(&mut line).contains("Copy failed"));
        composer.borrow_mut().close_shell();
        let draft = composer.borrow().draft().clone();
        ui.borrow_mut()
            .dispatch(UiAction::ArmExit { at: start, draft });
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");
    }

    #[test]
    fn an_edit_of_the_draft_takes_the_exit_prompt_away() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            system_clock(),
        );
        arm_exit(&ui, &composer);
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");

        composer.borrow_mut().edit("x", 1);

        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    fn rebound(entries: &[(&str, &str)]) -> Shared<UiStore> {
        let table: toml::Table = entries
            .iter()
            .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
            .collect();
        let keymap = crate::keymap::Keymap::parse(Some(&table)).unwrap();
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Keymap(Arc::new(keymap)));
        ui
    }

    fn row_with(ui: Shared<UiStore>, armed: bool) -> String {
        let composer = composer();
        if armed {
            arm_exit(&ui, &composer);
        }
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            "code".into(),
            system_clock(),
        );
        drawn(&mut line)
    }

    #[test]
    fn a_rebound_cycle_mode_shows_its_key() {
        let ui = rebound(&[("composer.cycle_mode", "ctrl+y")]);
        assert_eq!(row_with(ui, false), "  ⏵⏵ code mode (ctrl+y to cycle)");
    }

    #[test]
    fn a_rebound_cancel_shows_its_key_in_the_exit_prompt() {
        let ui = rebound(&[("composer.cancel", "ctrl+q")]);
        assert_eq!(row_with(ui, true), "  Press ctrl+q again to exit");
    }

    #[test]
    fn an_unbound_cycle_mode_drops_the_hint() {
        let ui = rebound(&[("composer.cycle_mode", "none")]);
        assert_eq!(row_with(ui, false), "  ⏵⏵ code mode");
    }

    #[test]
    fn an_unbound_cancel_omits_the_exit_prompt_key() {
        let ui = rebound(&[("composer.cancel", "none")]);
        assert_eq!(row_with(ui, true), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    #[test]
    fn select_mode_names_its_keys_until_the_exit_prompt_takes_the_row() {
        const HINT: &str = "  arrows move · space marks · enter copies · esc exits";
        let selecting = || {
            let ui = Shared::new(UiStore::default());
            ui.borrow_mut()
                .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Select)));
            ui
        };

        assert_eq!(row_with(selecting(), false), HINT);
        assert_eq!(row_with(selecting(), true), "  Press ctrl+c again to exit");

        let ui = selecting();
        ui.borrow_mut().dispatch(UiAction::TranscriptMode(None));
        assert_eq!(row_with(ui, false), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    #[test]
    fn the_row_shows_the_mode_or_the_exit_prompt() {
        let cases = [
            (row("code", false), "  ⏵⏵ code mode (shift+tab to cycle)"),
            (row("plan", false), "  ⏵⏵ plan mode (shift+tab to cycle)"),
            (row("code", true), "  Press ctrl+c again to exit"),
            (
                row("bad\u{1b}[31mmode", false),
                "  ⏵⏵ badmode mode (shift+tab to cycle)",
            ),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }

    #[test]
    fn auto_badge_follows_the_root_sessions_auto_approval_flag() {
        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        let agent = Shared::new(fixture.store());
        let ui = Shared::new(UiStore::default());
        let mut line = ModeLine::new(agent.clone(), ui, composer(), "code".into(), system_clock());

        let before = line.current_line();
        assert!(!drawn(&mut line).contains("auto"));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();

        let after_on = line.current_line();
        assert!(!Arc::ptr_eq(&after_on, &before));
        assert!(drawn(&mut line).contains("auto"), "{}", drawn(&mut line));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(false)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert!(!drawn(&mut line).contains("auto"));
    }

    #[test]
    fn yolo_badge_follows_the_root_sessions_yolo_flag() {
        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        let agent = Shared::new(fixture.store());
        let ui = Shared::new(UiStore::default());
        let mut line = ModeLine::new(agent.clone(), ui, composer(), "code".into(), system_clock());

        let before = line.current_line();
        assert!(!drawn(&mut line).contains("yolo"));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_yolo(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();

        let after_on = line.current_line();
        assert!(!Arc::ptr_eq(&after_on, &before));
        assert!(Arc::ptr_eq(&line.current_line(), &after_on));
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · yolo"
        );

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · yolo · auto"
        );

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_yolo(false)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · auto"
        );
    }

    fn selected(
        composer: &Shared<ComposerStore>,
        ui: &Shared<UiStore>,
        theme: &UiTheme,
    ) -> ModeLineView {
        mode_line_props(
            &Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            "code",
            Instant::now(),
            theme,
        )
    }

    #[test]
    fn props_show_the_shell_hint_while_a_shell_draft_is_open_and_the_mode_otherwise() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let theme = UiTheme::default();
        assert!(matches!(
            selected(&composer, &ui, &theme),
            ModeLineView::Mode(props) if props.mode == "code"
        ));

        composer.borrow_mut().edit("!", 1);
        assert_eq!(
            selected(&composer, &ui, &theme),
            ModeLineView::Shell(theme.clone())
        );

        composer.borrow_mut().close_shell();
        assert!(matches!(
            selected(&composer, &ui, &theme),
            ModeLineView::Mode(_)
        ));
    }

    #[test]
    fn a_shell_draft_replaces_the_mode_with_an_accent_hint_and_closing_it_brings_the_mode_back() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            system_clock(),
        );
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");

        composer.borrow_mut().edit("!", 1);
        assert_eq!(drawn(&mut line), "  ! shell command (esc to exit)");
        let accent = ui.borrow().select(theme).accent;
        assert_eq!(
            Line::clone(&line.current_line()).spans[0].style.fg,
            Some(accent)
        );

        composer.borrow_mut().close_shell();
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    #[test]
    fn a_shell_draft_outranks_an_armed_exit_prompt() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        arm_exit(&ui, &composer);
        composer.borrow_mut().edit("!", 1);
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            "code".into(),
            system_clock(),
        );
        assert_eq!(drawn(&mut line), "  ! shell command (esc to exit)");
    }
}
