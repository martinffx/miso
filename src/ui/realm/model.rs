use std::io;
use std::time::{Duration, Instant};

use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::{Session, UserMessage};
use crate::ui::realm::agent_events::{AgentEventReceiver, AgentEventSource};
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, Composer, GlobalEvents, StatusLine, StreamView,
};
use crate::ui::realm::projection::{plan_line_commit, render_session_lines_with_style_and_tick};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::{
    AgentCommandSink, Id, RealmApp, RenderProjection, TurnSummary, UiMsg,
};
use crate::ui::theme::UiTheme;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::Style;
use ratatui::text::Text;
use tui_realm_textarea::TEXTAREA_CURSOR_STYLE;
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute};
use tuirealm::subscription::{EventClause, Sub, SubClause};

const MIN_STREAM_HEIGHT: u16 = 1;
const STREAM_COMPOSER_GAP_HEIGHT: u16 = 1;
const ACTIVITY_HEIGHT: u16 = 1;
const STATUS_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutMetrics {
    viewport_height: u16,
    stream_height: u16,
    stream_composer_gap_height: u16,
    activity_height: u16,
    composer_height: u16,
    status_height: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutAreas {
    stream: ratatui::layout::Rect,
    activity: ratatui::layout::Rect,
    composer: ratatui::layout::Rect,
    status: ratatui::layout::Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupSelectionMetadata {
    pub provider_profile: String,
    pub current_model: String,
    pub current_theme: String,
    pub current_working_directory: String,
}

impl Default for StartupSelectionMetadata {
    fn default() -> Self {
        Self {
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "openai/gpt-5.5".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
        }
    }
}

pub struct Model<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    latest_session: Option<Session>,
    projection: RenderProjection,
    turn: TurnSummary,
    status_tick: usize,
    cursor_tick: usize,
    cursor_visible: bool,
    composer_line_count: usize,
    last_interrupt: Option<Instant>,
    quit: bool,
    redraw: bool,
    theme: UiTheme,
    startup_metadata: StartupSelectionMetadata,
    startup_banner_inserted: bool,
}

struct ModelOpts<T = RealmTerminal> {
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    terminal: Option<T>,
    theme: UiTheme,
    startup_metadata: StartupSelectionMetadata,
}

impl ModelOpts<RealmTerminal> {
    fn runtime(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
        startup_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            command_sink: Some(command_sink),
            agent_events: Some(AgentEventSource::new(agent_events)),
            terminal: Some(RealmTerminal::new()?),
            theme,
            startup_metadata,
        })
    }
}

#[cfg(test)]
impl<T> ModelOpts<T> {
    fn test(theme: UiTheme) -> Self {
        Self {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme,
            startup_metadata: StartupSelectionMetadata::default(),
        }
    }

    fn with_terminal(mut self, terminal: T) -> Self {
        self.terminal = Some(terminal);
        self
    }

    fn with_command_sink(mut self, command_sink: AgentCommandSink) -> Self {
        self.command_sink = Some(command_sink);
        self
    }

    fn with_agent_events(mut self, agent_events: AgentEventSource) -> Self {
        self.agent_events = Some(agent_events);
        self
    }
}

impl Model<RealmTerminal> {
    pub fn new_with_io(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
        startup_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Self::new(ModelOpts::runtime(
            command_sink,
            agent_events,
            theme,
            startup_metadata,
        )?)
    }
}

impl<T: MisoTerminal> Model<T> {
    fn new(opts: ModelOpts<T>) -> io::Result<Self> {
        Ok(Self {
            app: Self::runtime_app_with_composer(Composer::with_theme(opts.theme.clone()))
                .map_err(|err| io::Error::other(err.to_string()))?,
            terminal: opts.terminal,
            command_sink: opts.command_sink,
            agent_events: opts.agent_events,
            latest_session: None,
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            last_interrupt: None,
            quit: false,
            redraw: true,
            theme: opts.theme,
            startup_metadata: opts.startup_metadata,
            startup_banner_inserted: false,
        })
    }

    #[cfg(test)]
    fn new_test(opts: ModelOpts<T>) -> ApplicationResult<Self> {
        Ok(Self {
            app: Self::validation_app()?,
            terminal: opts.terminal,
            command_sink: opts.command_sink,
            agent_events: opts.agent_events,
            latest_session: None,
            projection: RenderProjection::default(),
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            last_interrupt: None,
            quit: false,
            redraw: true,
            theme: opts.theme,
            startup_metadata: opts.startup_metadata,
            startup_banner_inserted: false,
        })
    }

    #[cfg(test)]
    fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::new(), EventListenerCfg::default())
    }

    fn runtime_app_with_composer(composer: Composer) -> ApplicationResult<RealmApp> {
        Self::app_with_composer(composer, Self::event_listener_config())
    }

    fn app_with_composer(
        composer: Composer,
        listener_cfg: EventListenerCfg<AgentEvent>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), Vec::new())?;
        app.mount(Id::Stream, Box::new(StreamView::new()), Vec::new())?;
        app.mount(Id::Activity, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(Id::Status, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(
            Id::GlobalEvents,
            Box::new(GlobalEvents::new()),
            Self::global_event_subscriptions(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    fn global_event_subscriptions() -> Vec<Sub<Id, AgentEvent>> {
        vec![
            Sub::new(EventClause::Tick, SubClause::Always),
            Sub::new(EventClause::WindowResize, SubClause::Always),
        ]
    }

    fn event_listener_config() -> EventListenerCfg<AgentEvent> {
        // Agent events are drained through the model loop bridge; tui-realm owns
        // terminal input and ticks here, without the old custom input task.
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(Duration::from_millis(250))
    }

    fn poll_strategy() -> PollStrategy {
        PollStrategy::Once(Duration::from_millis(16))
    }

    fn activity_text(&self) -> String {
        match &self.turn {
            TurnSummary::Streaming => {
                crate::ui::realm::thinking_indicator::live_activity_status(self.status_tick)
            }
            TurnSummary::Idle | TurnSummary::Interrupted | TurnSummary::Error(_) => String::new(),
        }
    }

    fn status_text(&self) -> String {
        match &self.turn {
            TurnSummary::Idle | TurnSummary::Streaming => String::new(),
            TurnSummary::Interrupted => "interrupted".to_string(),
            TurnSummary::Error(err) => {
                format!("error: {}", SafeText::from_raw(err).as_str())
            }
        }
    }

    fn turn_from_session(session: &Session) -> TurnSummary {
        if session.is_in_flight() {
            TurnSummary::Streaming
        } else if session.last_turn_interrupted() {
            TurnSummary::Interrupted
        } else {
            TurnSummary::Idle
        }
    }

    fn refresh_activity(&mut self) {
        let _ = self.app.attr(
            &Id::Activity,
            Attribute::Content,
            AttrValue::String(self.activity_text()),
        );
    }

    fn refresh_status(&mut self) {
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Content,
            AttrValue::String(self.status_text()),
        );
    }

    fn refresh_cursor_style(&mut self) {
        let style = if self.cursor_visible {
            self.theme.accent_bold.reversed()
        } else {
            Style::default()
        };
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(style),
        );
    }

    fn composer_text(&self) -> String {
        self.app
            .state(&Id::Composer)
            .ok()
            .and_then(Composer::text_from_state)
            .unwrap_or_default()
    }

    fn clear_composer(&mut self) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_CLEAR));
        }
        self.composer_line_count = 1;
        let _ = self.app.active(&Id::Composer);
        self.refresh_cursor_style();
    }

    pub fn send_agent_command(&self, command: Command) {
        if let Some(command_sink) = &self.command_sink {
            let _ = command_sink.send(command);
        }
    }

    pub fn drain_agent_events(&mut self) -> usize {
        let drain = self
            .agent_events
            .as_mut()
            .map(AgentEventSource::drain_ready)
            .unwrap_or_default();
        let drained = drain.events.len();

        // Agent events enter through the model loop bridge for now. tui-realm
        // user events remain the app-facing shape via UiMsg::Agent.
        for event in drain.events {
            self.update(UiMsg::Agent(event));
        }

        if drain.disconnected {
            self.quit = true;
        }

        drained
    }

    pub(crate) fn apply_session_snapshot(&mut self, session: Session) {
        self.latest_session = Some(session.clone());
        self.replan_session(&session);
    }

    fn replan_latest_session(&mut self) {
        if let Some(session) = self.latest_session.clone() {
            self.replan_session(&session);
        }
    }

    fn replan_session(&mut self, session: &Session) {
        let rendered = render_session_lines_with_style_and_tick(
            session,
            &self.theme,
            self.current_stream_width(),
            self.status_tick,
        );
        let stream_height = self.current_stream_height();
        let plan = plan_line_commit(
            &rendered,
            self.projection.committed_line_count,
            stream_height,
        );

        let mut history_inserted = true;
        if !plan.newly_committed.is_empty()
            && let Some(terminal) = self.terminal.as_mut()
            && let Err(err) = terminal.insert_history(plan.newly_committed)
        {
            tracing::warn!(error = %err, "failed to insert finalized output into terminal history");
            history_inserted = false;
        }

        let visible_tail = if history_inserted {
            self.projection.committed_line_count = plan.next_committed_line_count;
            plan.visible_tail
        } else {
            rendered
                .lines
                .get(self.projection.committed_line_count..)
                .unwrap_or(&[])
                .to_vec()
        };

        let next_live_text = Self::rendered_lines_to_safe_text(&visible_tail);

        if self.projection.live_text.as_str() != next_live_text.as_str() {
            self.projection.live_text = next_live_text.clone();
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::Text(Text::from(visible_tail)),
            );
        }
    }

    fn current_stream_height(&self) -> u16 {
        let Some(terminal) = self.terminal.as_ref() else {
            return u16::MAX;
        };

        let terminal_height = terminal.size().map(|(_, height)| height).unwrap_or(24);
        Self::layout_metrics(
            self.composer_line_count(),
            terminal_height,
            self.activity_visible(),
        )
        .stream_height
    }

    fn current_stream_width(&self) -> u16 {
        self.terminal
            .as_ref()
            .and_then(|terminal| terminal.size().ok().map(|(width, _)| width))
            .unwrap_or(0)
    }

    fn rendered_lines_to_safe_text(rendered: &[ratatui::text::Line<'static>]) -> SafeText {
        let text = rendered
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        SafeText::from_raw(&text)
    }

    pub fn update(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::SubmitComposer(text) => self.submit_composer(text),
            UiMsg::Tick => self.tick(),
            UiMsg::ComposerChanged(line_count) => self.composer_changed(line_count),
            UiMsg::Redraw => self.redraw = true,
            UiMsg::Interrupt => self.interrupt(),
            UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
                self.turn = Self::turn_from_session(&session);
                self.apply_session_snapshot(session);
                self.refresh_activity();
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::Error(err)) => {
                self.turn = TurnSummary::Error(err.to_string());
                self.refresh_activity();
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Quit => self.quit = true,
        }
    }

    fn submit_composer(&mut self, text: String) {
        if text.trim().is_empty() {
            self.redraw = true;
            return;
        }
        self.last_interrupt = None;
        self.send_agent_command(Command::Enqueue(UserMessage::new(text)));
        self.clear_composer();
        self.turn = TurnSummary::Streaming;
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    fn tick(&mut self) {
        self.cursor_tick = self.cursor_tick.wrapping_add(1);
        if self.cursor_tick.is_multiple_of(2) {
            self.cursor_visible = !self.cursor_visible;
            self.refresh_cursor_style();
        }
        if matches!(self.turn, TurnSummary::Streaming) {
            self.status_tick = self.status_tick.wrapping_add(1);
            self.replan_latest_session();
        }
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    fn composer_changed(&mut self, line_count: usize) {
        self.last_interrupt = None;
        self.composer_line_count = line_count.max(1);
        self.replan_latest_session();
        self.redraw = true;
    }

    fn interrupt(&mut self) {
        let was_streaming = matches!(self.turn, TurnSummary::Streaming);
        if was_streaming {
            self.send_agent_command(Command::Cancel);
            self.turn = TurnSummary::Interrupted;
            self.last_interrupt = None;
        } else if !self.composer_text().is_empty() {
            self.clear_composer();
            self.last_interrupt = None;
        } else {
            let now = Instant::now();
            let should_quit = self
                .last_interrupt
                .map(|last| now.duration_since(last) < Duration::from_millis(500))
                .unwrap_or(false);
            if should_quit {
                self.quit = true;
            } else {
                self.last_interrupt = Some(now);
            }
        }
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    pub fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
        for msg in messages {
            self.update(msg);
        }
    }

    pub fn run(&mut self) -> io::Result<()> {
        let result = self.run_loop();
        let restore_result = self.restore_terminal();

        match (result, restore_result) {
            (Err(err), Err(restore_err)) => {
                tracing::error!(error = %restore_err, "terminal restore failed after run loop error");
                Err(err)
            }
            (Err(err), Ok(())) => Err(err),
            (Ok(()), Err(err)) => Err(err),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn run_loop(&mut self) -> io::Result<()> {
        self.insert_startup_banner_once();
        self.view()?;

        while !self.quit {
            self.drain_agent_events();
            let messages = self
                .app
                .tick(Self::poll_strategy())
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.process_realm_messages(messages);

            if self.redraw {
                self.view()?;
            }
        }

        Ok(())
    }

    fn insert_startup_banner_once(&mut self) {
        if self.startup_banner_inserted {
            return;
        }

        let Some(terminal) = self.terminal.as_mut() else {
            self.startup_banner_inserted = true;
            return;
        };

        let lines = Self::startup_banner_lines(&self.startup_metadata);
        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to insert startup banner into terminal history");
        }

        self.startup_banner_inserted = true;
    }

    fn startup_banner_lines(
        metadata: &StartupSelectionMetadata,
    ) -> Vec<ratatui::text::Line<'static>> {
        const BANNER_ART: [&str; 6] = [
            "███╗   ███╗██╗███████╗ ██████╗",
            "████╗ ████║██║██╔════╝██╔═══██╗",
            "██╔████╔██║██║███████╗██║   ██║",
            "██║╚██╔╝██║██║╚════██║██║   ██║",
            "██║ ╚═╝ ██║██║███████║╚██████╔╝",
            "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝",
        ];
        let details = [
            format!("version: {}", env!("CARGO_PKG_VERSION")),
            format!("provider: {}", metadata.provider_profile),
            format!("model: {}", metadata.current_model),
            format!("cwd: {}", metadata.current_working_directory),
            format!("theme: {}", metadata.current_theme),
            String::new(),
        ];

        let mut lines = BANNER_ART
            .into_iter()
            .zip(details)
            .map(|(art, detail)| {
                let text = if detail.is_empty() {
                    format!("{art:<31}  │")
                } else {
                    format!("{art:<31}  │  {detail}")
                };
                ratatui::text::Line::from(text)
            })
            .collect::<Vec<_>>();
        lines.insert(0, ratatui::text::Line::default());
        lines.push(ratatui::text::Line::default());
        lines
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        self.flush_stable_uncommitted_lines();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.restore()?;
        }

        Ok(())
    }

    fn flush_stable_uncommitted_lines(&mut self) {
        let Some(session) = &self.latest_session else {
            return;
        };

        let rendered = render_session_lines_with_style_and_tick(
            session,
            &self.theme,
            self.current_stream_width(),
            self.status_tick,
        );
        let flush_until = rendered.stable_line_count.min(rendered.lines.len());
        let committed = self.projection.committed_line_count.min(flush_until);
        if committed >= flush_until {
            return;
        }

        let lines = rendered.lines[committed..flush_until].to_vec();
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };

        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to flush stable output into terminal history");
            return;
        }

        self.projection.committed_line_count = flush_until;
    }

    pub fn view(&mut self) -> io::Result<()> {
        let composer_line_count = self.composer_line_count();
        let activity_visible = self.activity_visible();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };

        let terminal_size = terminal.size().unwrap_or((24, 24));
        let terminal_height = terminal_size.1;
        let metrics = Self::layout_metrics(composer_line_count, terminal_height, activity_visible);

        let app = &mut self.app;
        terminal.draw_with_height(metrics.viewport_height, |frame| {
            let areas = Self::layout_areas(frame.area(), metrics);

            app.view(&Id::Stream, frame, areas.stream);
            app.view(&Id::Activity, frame, areas.activity);
            app.view(&Id::Composer, frame, areas.composer);
            app.view(&Id::Status, frame, areas.status);
        })?;
        self.redraw = false;
        Ok(())
    }

    fn composer_line_count(&self) -> usize {
        self.composer_line_count
    }

    fn activity_visible(&self) -> bool {
        matches!(self.turn, TurnSummary::Streaming)
    }

    fn composer_height(line_count: usize, terminal_height: u16, activity_visible: bool) -> u16 {
        let preferred_height = u16::try_from(line_count)
            .unwrap_or(u16::MAX)
            .saturating_add(COMPOSER_BORDER_HEIGHT)
            .max(MIN_COMPOSER_HEIGHT);
        let reserved_height = MIN_STREAM_HEIGHT
            + STREAM_COMPOSER_GAP_HEIGHT
            + STATUS_HEIGHT
            + if activity_visible { ACTIVITY_HEIGHT } else { 0 };
        let max_height = terminal_height
            .saturating_sub(reserved_height)
            .max(MIN_COMPOSER_HEIGHT);

        preferred_height.min(max_height)
    }

    fn layout_metrics(
        line_count: usize,
        terminal_height: u16,
        activity_visible: bool,
    ) -> LayoutMetrics {
        let activity_height = if activity_visible { ACTIVITY_HEIGHT } else { 0 };
        let composer_height = Self::composer_height(line_count, terminal_height, activity_visible);
        let desired_height = MIN_STREAM_HEIGHT
            + STREAM_COMPOSER_GAP_HEIGHT
            + activity_height
            + STATUS_HEIGHT
            + composer_height;
        let viewport_height = desired_height.min(terminal_height);
        let stream_height = viewport_height
            .saturating_sub(STATUS_HEIGHT)
            .saturating_sub(STREAM_COMPOSER_GAP_HEIGHT)
            .saturating_sub(activity_height)
            .saturating_sub(composer_height)
            .max(MIN_STREAM_HEIGHT.min(viewport_height));

        LayoutMetrics {
            viewport_height,
            stream_height,
            stream_composer_gap_height: STREAM_COMPOSER_GAP_HEIGHT,
            activity_height,
            composer_height,
            status_height: STATUS_HEIGHT,
        }
    }

    fn layout_areas(area: ratatui::layout::Rect, metrics: LayoutMetrics) -> LayoutAreas {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(metrics.stream_height),
                Constraint::Length(metrics.stream_composer_gap_height),
                Constraint::Length(metrics.activity_height),
                Constraint::Length(metrics.composer_height),
                Constraint::Length(metrics.status_height),
            ])
            .split(area);

        LayoutAreas {
            stream: chunks[0],
            activity: chunks[2],
            composer: chunks[3],
            status: chunks[4],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::agent::types::{
        AssistantTurn, ContentBlock, Item, ResponseItem, Session, ThinkingItem, ThinkingItemStatus,
        ToolItem, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurn,
    };
    use crate::ui::realm::projection::render_session_lines_with_style;
    use crate::ui::realm::types::{Id, UiMsg};
    use ratatui::Frame;
    use ratatui::text::Line;

    struct FakeTerminal {
        inserted: Vec<Vec<Line<'static>>>,
        fail_draw: bool,
        fail_insert: bool,
        restored: bool,
        width: u16,
        last_height: u16,
    }

    impl Default for FakeTerminal {
        fn default() -> Self {
            Self {
                inserted: Vec::new(),
                fail_draw: false,
                fail_insert: false,
                restored: false,
                width: 80,
                last_height: 0,
            }
        }
    }

    impl MisoTerminal for FakeTerminal {
        fn draw<F>(&mut self, _render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            if self.fail_draw {
                return Err(io::Error::other("draw failed"));
            }
            Ok(())
        }

        fn draw_with_height<F>(&mut self, height: u16, _render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.last_height = height;
            self.draw(_render)
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            Ok((self.width, self.last_height))
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            if self.fail_insert {
                return Err(io::Error::other("insert failed"));
            }
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            self.restored = true;
            Ok(())
        }
    }

    fn status_text(model: &Model) -> String {
        model
            .app
            .state(&Id::Status)
            .unwrap()
            .unwrap_single()
            .unwrap_string()
    }

    fn activity_text(model: &Model) -> String {
        model
            .app
            .state(&Id::Activity)
            .unwrap()
            .unwrap_single()
            .unwrap_string()
    }

    fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    fn normalize_rendered_text(text: &str) -> String {
        text.split('\n')
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn first_span_style(line: &Line<'static>) -> ratatui::style::Style {
        line.spans
            .first()
            .map(|span| span.style)
            .unwrap_or_default()
    }

    fn buffer_row_string(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
        let area = buffer.area();
        let width = usize::from(area.width);
        let start = usize::from(row) * width;
        buffer.content()[start..start + width]
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    }

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::<RealmTerminal>::validation_app().unwrap();

        assert!(app.mounted(&Id::Activity));
        assert!(app.mounted(&Id::Composer));
        assert!(app.mounted(&Id::Stream));
        assert!(app.mounted(&Id::Status));
        assert!(app.mounted(&Id::GlobalEvents));
        assert_eq!(app.focus(), Some(&Id::Composer));
    }

    #[test]
    fn runtime_polling_processes_one_event_at_a_time() {
        assert!(matches!(
            Model::<RealmTerminal>::poll_strategy(),
            PollStrategy::Once(_)
        ));
    }

    #[test]
    fn run_restores_terminal_when_initial_view_fails() {
        let terminal = FakeTerminal {
            fail_draw: true,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        let result = model.run();

        assert!(result.is_err());
        assert!(model.terminal.as_ref().unwrap().restored);
    }

    #[test]
    fn startup_banner_is_inserted_once_before_first_view() {
        let terminal = FakeTerminal {
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.insert_startup_banner_once();
        model.insert_startup_banner_once();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        let inserted = line_texts(&terminal.inserted[0]);
        assert_eq!(inserted[0], "");
        assert!(inserted[1].contains("version: 0.1.0"));
        assert!(inserted[2].contains("provider: openai_oauth"));
        assert!(inserted[4].contains("cwd: ."));
        assert!(inserted[5].contains("theme: default"));
        assert_eq!(inserted.last().cloned(), Some(String::new()));
    }

    #[test]
    fn update_handles_tick_redraw_and_quit() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Tick);
        assert!(model.redraw);

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Redraw);
        assert!(model.redraw);

        model.update(crate::ui::realm::types::UiMsg::Quit);
        assert!(model.quit);
    }

    #[test]
    fn status_changes_on_submit_snapshot_interrupt_and_error() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");

        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("done", TurnStatus::Finalized));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert_eq!(status_text(&model), "");

        model.turn = TurnSummary::Streaming;
        model.update(UiMsg::Interrupt);
        assert_eq!(activity_text(&model), "");
        assert_eq!(status_text(&model), "interrupted");

        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("boom".to_string()),
        )));
        assert_eq!(status_text(&model), "error: boom");
    }

    #[test]
    fn activity_text_spins_while_streaming() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::SubmitComposer("hello".to_string()));
        let first = activity_text(&model);

        model.update(UiMsg::Tick);
        let second = activity_text(&model);

        assert_eq!(first, "⠋ working...");
        assert_eq!(second, "⠙ working...");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn model_dispatches_existing_agent_command_protocol() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.send_agent_command(Command::Enqueue(UserMessage::new("hello")));
        model.send_agent_command(Command::Cancel);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    }

    #[test]
    fn drain_agent_events_updates_model_from_session_snapshot() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("", TurnStatus::Streaming));
        tx.try_send(AgentEvent::SessionSnapshot(session.clone()))
            .unwrap();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_agent_events(AgentEventSource::new(rx)),
        )
        .unwrap();
        model.redraw = false;

        let drained = model.drain_agent_events();

        assert_eq!(drained, 1);
        assert_eq!(model.projection.live_text.as_str(), "");
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");
        assert!(model.redraw);
    }

    #[test]
    fn drain_agent_events_quits_when_agent_channel_disconnects() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        drop(tx);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_agent_events(AgentEventSource::new(rx)),
        )
        .unwrap();

        let drained = model.drain_agent_events();

        assert_eq!(drained, 0);
        assert!(model.quit);
    }

    fn user_turn(text: &str) -> Turn {
        Turn::User(UserTurn {
            id: uuid::Uuid::new_v4(),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        })
    }

    fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: uuid::Uuid::new_v4(),
            items: vec![Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: text.to_string(),
            })],
            status,
        })
    }

    fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: uuid::Uuid::new_v4(),
            items,
            status,
        })
    }

    #[test]
    fn streaming_snapshot_updates_live_projection_without_committed_history() {
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        session
            .turns
            .push(assistant_turn("partial", TurnStatus::Streaming));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "> hello\n\n⏺ partial"
        );
        assert_eq!(
            normalize_rendered_text(
                &model
                    .app
                    .state(&Id::Stream)
                    .unwrap()
                    .unwrap_single()
                    .unwrap_string()
            ),
            "> hello\n\n⏺ partial"
        );
    }

    #[test]
    fn streaming_snapshot_sanitizes_live_projection() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            "safe\u{1b}[31munsafe",
            TurnStatus::Streaming,
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "⏺ safeunsafe"
        );
    }

    #[test]
    fn finalized_assistant_snapshot_without_terminal_keeps_visible_projection() {
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        session
            .turns
            .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "> hello\n\n⏺ hi\n  there"
        );
    }

    #[test]
    fn finalized_snapshot_commits_history_through_terminal() {
        let terminal = FakeTerminal::default();
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 2);
        assert_eq!(model.projection.committed_line_count, 2);
    }

    #[test]
    fn finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails() {
        let terminal = FakeTerminal {
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hi", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "⏺ hi"
        );
    }

    #[test]
    fn snapshot_handling_uses_terminal_width_for_stream_lines() {
        let terminal = FakeTerminal {
            width: 10,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.live_text.as_str(), "> hello   ");
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String("> hello   ".to_string())
        );
    }

    #[test]
    fn flush_stable_uncommitted_lines_use_same_projection_params_as_live_render() {
        let theme = crate::ui::theme::dracula_theme();
        let terminal = FakeTerminal {
            width: 10,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        let mut model =
            Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

        model.apply_session_snapshot(session);
        let live_lines = model
            .projection
            .live_text
            .as_str()
            .split('\n')
            .map(str::to_string)
            .collect::<Vec<_>>();

        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(line_texts(&terminal.inserted[0]), live_lines);
        assert_eq!(terminal.inserted[0][0].style, theme.user_block);
        assert_eq!(
            first_span_style(&terminal.inserted[0][0]),
            theme.user_block_text
        );
    }

    #[test]
    fn representative_session_history_matches_previously_streamed_stable_lines() {
        let theme = crate::ui::theme::dracula_theme();
        let terminal = FakeTerminal {
            width: 60,
            last_height: 24,
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn(
            "Fix the failing auth tests and explain what changed.",
        ));
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Thinking(ThinkingItem::new(
                    "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                    ThinkingItemStatus::Completed,
                )),
                Item::Tool(ToolItem {
                    id: uuid::Uuid::new_v4(),
                    name: "bash".to_string(),
                    status: ToolItemStatus::Failed,
                    input: "pnpm test auth".to_string(),
                    output: Some("FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string()),
                }),
                Item::Tool(ToolItem {
                    id: uuid::Uuid::new_v4(),
                    name: "apply_patch".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "session guard".to_string(),
                    output: Some("- reject before optional auth\n+ allow optional auth routes\n context line".to_string()),
                }),
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: "Fixed. Optional-session routes no longer reject requests before checking auth.".to_string(),
                }),
            ],
        ));
        let mut model =
            Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

        model.apply_session_snapshot(session.clone());
        let streamed_stable_lines =
            line_texts(&render_session_lines_with_style(&session, &theme, 60).lines);

        model.terminal.as_mut().unwrap().fail_insert = false;
        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(line_texts(&terminal.inserted[0]), streamed_stable_lines);
    }

    #[test]
    fn composer_changed_replans_latest_session_without_new_snapshot() {
        let terminal = FakeTerminal {
            last_height: 8,
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            "one\ntwo\nthree\nfour\nfive",
            TurnStatus::Finalized,
        ));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        assert_eq!(model.projection.committed_line_count, 0);

        model.terminal.as_mut().unwrap().fail_insert = false;

        model.update(UiMsg::ComposerChanged(4));

        assert_eq!(model.projection.committed_line_count, 4);
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 4);
    }

    #[test]
    fn composer_changed_does_not_commit_streaming_partial_tail() {
        let terminal = FakeTerminal {
            last_height: 5,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.update(UiMsg::ComposerChanged(3));

        assert_eq!(model.projection.committed_line_count, 1);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "  partial"
        );
    }

    #[test]
    fn restore_flushes_stable_uncommitted_lines() {
        let terminal = FakeTerminal {
            fail_insert: true,
            last_height: 8,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("one\ntwo", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.terminal.as_mut().unwrap().fail_insert = false;

        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 2);
        assert!(terminal.restored);
    }

    #[test]
    fn restore_does_not_flush_unstable_streaming_partial() {
        let terminal = FakeTerminal {
            fail_insert: true,
            last_height: 8,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.terminal.as_mut().unwrap().fail_insert = false;

        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 1);
        assert_eq!(
            terminal.inserted[0]
                .iter()
                .map(|line| line.to_string().trim_end().to_string())
                .collect::<Vec<_>>(),
            vec!["⏺ stable".to_string()]
        );
    }

    #[test]
    fn interrupted_session_snapshot_sets_interrupted_status() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("partial", TurnStatus::Interrupted));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.turn, TurnSummary::Interrupted);
        assert_eq!(status_text(&model), "interrupted");
    }

    #[test]
    fn submit_composer_sends_enqueue_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert!(model.redraw);
    }

    #[test]
    fn submit_composer_ignores_empty_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("   \n".to_string()));

        assert!(rx.try_recv().is_err());
        assert_eq!(model.turn, TurnSummary::Idle);
    }

    #[test]
    fn submit_clears_and_refocuses_composer() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::SubmitComposer("a".to_string()));

        assert_eq!(model.composer_text(), "");
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(
            model
                .app
                .query(&Id::Composer, Attribute::Focus)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap_flag()
        );
    }

    #[test]
    fn interrupt_sends_cancel_when_work_is_active() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.turn = TurnSummary::Streaming;

        model.update(UiMsg::Interrupt);

        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.turn, TurnSummary::Interrupted);
        assert!(model.redraw);
    }

    #[test]
    fn interrupt_idle_empty_sets_timestamp_then_quits_on_second_press() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::Interrupt);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.turn, TurnSummary::Idle);
        assert!(model.last_interrupt.is_some());
        assert!(!model.quit);
        assert!(model.redraw);

        model.update(UiMsg::Interrupt);

        assert!(model.quit);
    }

    #[test]
    fn interrupt_idle_non_empty_composer_clears_text() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::Interrupt);

        assert_eq!(model.composer_text(), "");
        assert!(!model.quit);
    }

    #[test]
    fn validation_model_can_hold_command_sink_and_agent_events_together() {
        let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("", TurnStatus::Streaming));
        event_tx
            .try_send(AgentEvent::SessionSnapshot(session))
            .unwrap();

        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_command_sink(command_tx)
                .with_agent_events(AgentEventSource::new(event_rx)),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert_eq!(
            command_rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("hello"))
        );
        assert_eq!(model.drain_agent_events(), 1);
        assert_eq!(model.turn, TurnSummary::Streaming);
    }

    #[test]
    fn process_realm_messages_updates_model_without_old_msg_channel() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.process_realm_messages(vec![UiMsg::Tick, UiMsg::Quit]);

        assert!(model.redraw);
        assert!(model.quit);
    }

    #[test]
    fn idle_status_is_blank() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.refresh_activity();
        model.refresh_status();

        assert_eq!(activity_text(&model), "");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn composer_height_tracks_text_line_count() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, false),
            3
        );
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, false),
            4
        );
    }

    #[test]
    fn composer_height_uses_available_layout_space() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 24, false), 21);
    }

    #[test]
    fn composer_height_keeps_minimum_for_small_viewports() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 4, false), 3);
    }

    #[test]
    fn layout_metrics_use_full_terminal_height_cap() {
        let metrics = Model::<RealmTerminal>::layout_metrics(30, 10, false);

        assert_eq!(metrics.viewport_height, 10);
        assert_eq!(metrics.stream_height, 1);
        assert_eq!(metrics.stream_composer_gap_height, 1);
        assert_eq!(metrics.activity_height, 0);
        assert_eq!(metrics.status_height, 1);
        assert_eq!(metrics.composer_height, 7);
    }

    #[test]
    fn layout_areas_order_stream_composer_status() {
        let metrics = Model::<RealmTerminal>::layout_metrics(2, 10, false);
        let areas = Model::<RealmTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
            metrics,
        );

        assert_eq!(areas.stream.y, 0);
        assert_eq!(areas.activity.height, 0);
        assert_eq!(areas.composer.y, areas.stream.bottom() + 1);
        assert_eq!(areas.status.y, areas.composer.bottom());
        assert_eq!(areas.status.bottom(), metrics.viewport_height);
    }

    #[test]
    fn layout_areas_insert_activity_row_while_streaming() {
        let metrics = Model::<RealmTerminal>::layout_metrics(2, 10, true);
        let areas = Model::<RealmTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
            metrics,
        );

        assert_eq!(areas.stream.y, 0);
        assert_eq!(areas.activity.height, 1);
        assert_eq!(areas.activity.y, areas.stream.bottom() + 1);
        assert_eq!(areas.composer.y, areas.activity.bottom());
        assert_eq!(areas.status.y, areas.composer.bottom());
    }

    #[test]
    fn cursor_visibility_toggles_every_second_tick_for_blinking() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        assert!(model.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(model.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(!model.cursor_visible);
    }

    /// A terminal backed by `ratatui::TestBackend` so that the render closure
    /// is actually invoked in tests.
    struct TestBackendTerminal {
        terminal: ratatui::Terminal<ratatui::backend::TestBackend>,
        inserted: Vec<Vec<Line<'static>>>,
        last_height: u16,
    }

    impl TestBackendTerminal {
        fn new(width: u16, height: u16) -> Self {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
            Self {
                terminal,
                inserted: Vec::new(),
                last_height: height,
            }
        }
    }

    impl MisoTerminal for TestBackendTerminal {
        fn draw<F>(&mut self, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.terminal
                .draw(render)
                .map(|_frame| ())
                .map_err(|e| io::Error::other(e.to_string()))
        }

        fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.last_height = height;
            self.draw(render)
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            let size = self
                .terminal
                .size()
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok((size.width, size.height))
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn view_calls_draw_with_height_for_exact_height() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        // Height = 1 (stream) + 1 (gap) + 3 (composer minimum) + 1 (status) = 6
        assert_eq!(terminal.last_height, 6);
    }

    #[test]
    fn view_height_grows_with_composer_lines() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        // Insert 3 lines into composer
        for _ in 0..3 {
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
        }

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        // Height = 1 (stream) + 1 (gap) + 6 (composer: 4 lines + separators) + 1 (status) = 9
        assert_eq!(terminal.last_height, 9);
    }

    #[test]
    fn view_height_caps_at_terminal_height() {
        let terminal = TestBackendTerminal::new(80, 10);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        // Insert many lines into composer
        for _ in 0..10 {
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
        }

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 10);
    }

    #[test]
    fn render_smoke_test_exercises_view_path() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        // The terminal backend should have rendered something; we verify by
        // checking the backend buffer is not empty.
        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        assert!(
            !buffer.content().is_empty(),
            "render buffer should contain rendered output"
        );
    }

    #[test]
    fn run_loop_inserts_startup_banner_before_rendering() {
        let terminal = FakeTerminal {
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.quit = true;

        model.run_loop().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        let inserted = line_texts(&terminal.inserted[0]);
        assert_eq!(inserted[0], "");
        assert!(inserted[1].contains("version: 0.1.0"));
    }

    #[test]
    fn render_includes_stream_status_and_composer_areas() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        let area = buffer.area();

        // Verify layout: stream at top, then one blank spacer row, then streaming
        // activity, then separator Composer, then plain status.
        assert_eq!(area.width, 80);
        assert_eq!(area.height, 24);

        let spacer_row = buffer_row_string(buffer, 1);
        let activity_row = buffer_row_string(buffer, 2);
        let composer_top_separator_row = buffer_row_string(buffer, 3);

        assert!(spacer_row.trim().is_empty(), "spacer row should be blank");
        assert!(activity_row.contains("working..."));
        assert!(
            composer_top_separator_row
                .trim()
                .chars()
                .all(|ch| ch == '─')
        );
    }

    #[test]
    fn main_view_stays_panel_less_with_separator_composer_and_plain_status() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let buffer = terminal.terminal.backend().buffer();

        let stream_row = buffer_row_string(buffer, 0);
        let spacer_row = buffer_row_string(buffer, 1);
        let composer_top_separator_row = buffer_row_string(buffer, 2);
        let status_row = buffer_row_string(buffer, 5);

        assert!(!stream_row.contains('┌'));
        assert!(!stream_row.contains('│'));
        assert!(spacer_row.trim().is_empty());
        assert!(
            composer_top_separator_row
                .trim()
                .chars()
                .all(|ch| ch == '─')
        );
        assert!(!status_row.contains('┌'));
        assert!(!status_row.contains('│'));
        assert!(!status_row.contains('─'));
    }
}
