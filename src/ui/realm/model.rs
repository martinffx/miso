use std::io;
use std::time::{Duration, Instant};

use crate::agent::protocol::{AgentEvent, Command};
use crate::agent::types::{Session, UserMessage};
use crate::ui::realm::agent_events::{AgentEventReceiver, AgentEventSource};
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, COMPOSER_CMD_PICKER_ACTIVE, COMPOSER_CMD_PICKER_INACTIVE,
    COMPOSER_THEME_ATTR, Composer, GlobalEvents, StatusLine, StreamView,
};
use crate::ui::realm::projection::{plan_line_commit, render_session_lines};
use crate::ui::realm::slash::{
    PickerItem, PickerKind, PickerState, SlashOutcome, commands, dispatch, model_catalog,
    render_picker_inline, theme_catalog,
};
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
const STATUS_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;
const MAX_PICKER_STATUS_HEIGHT: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutMetrics {
    viewport_height: u16,
    stream_height: u16,
    composer_height: u16,
    status_height: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutAreas {
    stream: ratatui::layout::Rect,
    composer: ratatui::layout::Rect,
    status: ratatui::layout::Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupSelectionMetadata {
    pub provider_profile: String,
    pub current_model: String,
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
    selection_metadata: StartupSelectionMetadata,
    pending_model: Option<String>,
    picker: Option<PickerState>,
}

struct ModelOpts<T = RealmTerminal> {
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    terminal: Option<T>,
    theme: UiTheme,
    selection_metadata: StartupSelectionMetadata,
}

impl ModelOpts<RealmTerminal> {
    fn runtime(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            command_sink: Some(command_sink),
            agent_events: Some(AgentEventSource::new(agent_events)),
            terminal: Some(RealmTerminal::new()?),
            theme,
            selection_metadata,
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
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "openai/gpt-5.5".to_string(),
            },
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
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Self::new(ModelOpts::runtime(
            command_sink,
            agent_events,
            theme,
            selection_metadata,
        )?)
    }
}

impl<T: MisoTerminal> Model<T> {
    fn new(opts: ModelOpts<T>) -> io::Result<Self> {
        let mut model = Self {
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
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            picker: None,
        };
        model.refresh_themed_components();
        Ok(model)
    }

    #[cfg(test)]
    fn new_test(opts: ModelOpts<T>) -> ApplicationResult<Self> {
        let mut model = Self {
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
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            picker: None,
        };
        model.refresh_themed_components();
        Ok(model)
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

    fn status_text(&self) -> String {
        const SPINNER: [&str; 4] = ["-", "\\", "|", "/"];

        match &self.turn {
            TurnSummary::Idle => String::new(),
            TurnSummary::Streaming => {
                format!("{} streaming", SPINNER[self.status_tick % SPINNER.len()])
            }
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

    pub fn send_agent_command(&self, command: Command) -> bool {
        if let Some(command_sink) = &self.command_sink {
            return command_sink.send(command).is_ok();
        }

        false
    }

    fn send_agent_command_or_quit(&mut self, command: Command) -> bool {
        let sent = self.send_agent_command(command);
        if !sent && self.command_sink.is_some() {
            self.quit = true;
        }
        sent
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
        let is_new_session = self
            .latest_session
            .as_ref()
            .is_some_and(|latest| latest.id() != session.id());

        if is_new_session {
            self.projection = RenderProjection::default();
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::Text(Text::default()),
            );
        }

        if self
            .pending_model
            .as_deref()
            .is_some_and(|model| model == session.settings.model)
        {
            self.pending_model = None;
        }
        self.latest_session = Some(session.clone());
        self.replan_session(&session);
    }

    fn replan_latest_session(&mut self) {
        if let Some(session) = self.latest_session.clone() {
            self.replan_session(&session);
        }
    }

    fn replan_session(&mut self, session: &Session) {
        let rendered = render_session_lines(session);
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
            self.picker.as_ref(),
        )
        .stream_height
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
            UiMsg::OpenPicker(kind) => self.open_picker(kind),
            UiMsg::PickerAppend(ch) => self.picker_append(ch),
            UiMsg::PickerBackspace => self.picker_backspace(),
            UiMsg::PickerMoveNext => self.picker_move_next(),
            UiMsg::PickerMovePrevious => self.picker_move_previous(),
            UiMsg::PickerSelect => self.picker_select(),
            UiMsg::PickerClose => self.close_picker(),
            UiMsg::Redraw => self.redraw = true,
            UiMsg::Interrupt => self.interrupt(),
            UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
                self.turn = Self::turn_from_session(&session);
                self.apply_session_snapshot(session);
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::Error(err)) => {
                self.turn = TurnSummary::Error(err.to_string());
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Quit => self.quit = true,
        }
    }

    fn submit_composer(&mut self, text: String) {
        if let Some(outcome) = dispatch(&text) {
            self.clear_composer();
            self.apply_slash_outcome(outcome);
            self.redraw = true;
            return;
        }

        if text.trim().is_empty() {
            self.redraw = true;
            return;
        }
        self.last_interrupt = None;
        if self.command_sink.is_some()
            && !self.send_agent_command_or_quit(Command::Enqueue(UserMessage::new(text)))
        {
            self.redraw = true;
            return;
        }
        self.clear_composer();
        self.turn = TurnSummary::Streaming;
        self.refresh_status();
        self.redraw = true;
    }

    fn open_picker(&mut self, kind: PickerKind) {
        let items = match kind {
            PickerKind::Commands => commands()
                .iter()
                .map(|command| {
                    PickerItem::new(
                        command.name,
                        format!("/{}", command.name),
                        command.description,
                    )
                })
                .collect(),
            PickerKind::Help => Vec::new(),
            PickerKind::Models => model_catalog(
                &self.selection_metadata.provider_profile,
                self.current_model_name(),
            ),
            PickerKind::Themes => theme_catalog(self.current_theme_name()),
        };

        self.picker = Some(PickerState::new(kind, items));
        self.set_composer_picker_active(true);
        self.redraw = true;
    }

    fn close_picker(&mut self) {
        self.picker = None;
        self.set_composer_picker_active(false);
        self.redraw = true;
    }

    fn picker_append(&mut self, ch: char) {
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.append_query(ch);
        }
        self.redraw = true;
    }

    fn picker_backspace(&mut self) {
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.pop_query();
        }
        self.redraw = true;
    }

    fn picker_move_next(&mut self) {
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_next();
        }
        self.redraw = true;
    }

    fn picker_move_previous(&mut self) {
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_previous();
        }
        self.redraw = true;
    }

    fn picker_select(&mut self) {
        let kind = self.picker.as_ref().map(PickerState::kind);
        let selected = self
            .picker
            .as_ref()
            .and_then(|picker| picker.selected_item())
            .cloned();

        match (kind, selected) {
            (Some(PickerKind::Commands), Some(item)) => {
                self.close_picker();
                if let Some(outcome) = dispatch(&format!("/{}", item.value)) {
                    self.apply_slash_outcome(outcome);
                }
            }
            (Some(PickerKind::Commands), None) => {
                let query = self
                    .picker
                    .as_ref()
                    .map(|picker| picker.query().to_string())
                    .unwrap_or_default();
                self.close_picker();
                if !query.is_empty() {
                    self.submit_composer(format!("/{query}"));
                }
            }
            (Some(PickerKind::Models), Some(item)) => {
                self.close_picker();
                let model = item.value;
                if self.send_agent_command_or_quit(Command::SetModel(model.clone())) {
                    self.pending_model = Some(model);
                }
            }
            (Some(PickerKind::Themes), Some(item)) => {
                self.apply_theme(&item.value);
                self.close_picker();
            }
            (Some(PickerKind::Help), _) => self.close_picker(),
            (Some(PickerKind::Models), None) | (Some(PickerKind::Themes), None) | (None, _) => {}
        }
        self.redraw = true;
    }

    fn apply_slash_outcome(&mut self, outcome: SlashOutcome) {
        match outcome {
            SlashOutcome::OpenPicker(kind) => self.open_picker(kind),
            SlashOutcome::NewSession => {
                let _ = self.send_agent_command_or_quit(Command::NewSession);
            }
            SlashOutcome::Quit => self.quit = true,
        }
    }

    fn set_composer_picker_active(&mut self, active: bool) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let command = if active {
                COMPOSER_CMD_PICKER_ACTIVE
            } else {
                COMPOSER_CMD_PICKER_INACTIVE
            };
            let _ = composer.perform(Cmd::Custom(command));
        }
    }

    fn refresh_themed_components(&mut self) {
        let theme_name = self.current_theme_name().to_string();
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(COMPOSER_THEME_ATTR),
            AttrValue::String(theme_name),
        );
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Style,
            AttrValue::Style(self.theme.secondary),
        );
        let _ = self.app.attr(
            &Id::Stream,
            Attribute::Style,
            AttrValue::Style(self.theme.primary_bold),
        );
        self.refresh_cursor_style();
    }

    fn apply_theme(&mut self, theme_name: &str) {
        self.theme = crate::ui::theme::resolve(theme_name);
        self.refresh_themed_components();
    }

    fn current_model_name(&self) -> &str {
        if let Some(model) = self.pending_model.as_deref() {
            return model;
        }

        self.latest_session
            .as_ref()
            .map(|session| session.settings.model.as_str())
            .unwrap_or(&self.selection_metadata.current_model)
    }

    fn current_theme_name(&self) -> &str {
        if self.theme == crate::ui::theme::resolve("catppuccin") {
            "catppuccin"
        } else {
            "default"
        }
    }

    fn tick(&mut self) {
        self.cursor_tick = self.cursor_tick.wrapping_add(1);
        if self.cursor_tick.is_multiple_of(2) {
            self.cursor_visible = !self.cursor_visible;
            self.refresh_cursor_style();
        }
        if matches!(self.turn, TurnSummary::Streaming) {
            self.status_tick = self.status_tick.wrapping_add(1);
        }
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
            if self.command_sink.is_some() && !self.send_agent_command_or_quit(Command::Cancel) {
                self.redraw = true;
                return;
            }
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

        let rendered = render_session_lines(session);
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
        let picker = self.picker.clone();
        let theme = self.theme.clone();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };

        let terminal_size = terminal.size().unwrap_or((24, 24));
        let terminal_height = terminal_size.1;
        let metrics = Self::layout_metrics(composer_line_count, terminal_height, picker.as_ref());

        let app = &mut self.app;
        terminal.draw_with_height(metrics.viewport_height, |frame| {
            let areas = Self::layout_areas(frame.area(), metrics);

            app.view(&Id::Stream, frame, areas.stream);
            app.view(&Id::Composer, frame, areas.composer);
            if let Some(picker) = picker.as_ref() {
                render_picker_inline(frame, areas.status, picker, &theme);
            } else {
                app.view(&Id::Status, frame, areas.status);
            }
        })?;
        self.redraw = false;
        Ok(())
    }

    fn composer_line_count(&self) -> usize {
        self.composer_line_count
    }

    fn composer_height(line_count: usize, terminal_height: u16, status_height: u16) -> u16 {
        let preferred_height = u16::try_from(line_count)
            .unwrap_or(u16::MAX)
            .saturating_add(COMPOSER_BORDER_HEIGHT)
            .max(MIN_COMPOSER_HEIGHT);
        let reserved_height = MIN_STREAM_HEIGHT + status_height;
        let max_height = terminal_height
            .saturating_sub(reserved_height)
            .max(MIN_COMPOSER_HEIGHT);

        preferred_height.min(max_height)
    }

    fn picker_status_height(terminal_height: u16, picker: Option<&PickerState>) -> u16 {
        let Some(picker) = picker else {
            return STATUS_HEIGHT;
        };

        let desired_height = match picker.kind() {
            PickerKind::Help => 4,
            _ => u16::try_from(picker.visible_items().len().max(1))
                .unwrap_or(u16::MAX)
                .min(MAX_PICKER_STATUS_HEIGHT),
        };
        let max_height = terminal_height
            .saturating_sub(MIN_STREAM_HEIGHT)
            .saturating_sub(MIN_COMPOSER_HEIGHT)
            .max(STATUS_HEIGHT);

        desired_height.min(max_height)
    }

    fn layout_metrics(
        line_count: usize,
        terminal_height: u16,
        picker: Option<&PickerState>,
    ) -> LayoutMetrics {
        let status_height = Self::picker_status_height(terminal_height, picker);
        let composer_height = Self::composer_height(line_count, terminal_height, status_height);
        let desired_height = MIN_STREAM_HEIGHT + status_height + composer_height;
        let viewport_height = desired_height.min(terminal_height);
        let stream_height = viewport_height
            .saturating_sub(status_height)
            .saturating_sub(composer_height)
            .max(MIN_STREAM_HEIGHT.min(viewport_height));

        LayoutMetrics {
            viewport_height,
            stream_height,
            composer_height,
            status_height,
        }
    }

    fn layout_areas(area: ratatui::layout::Rect, metrics: LayoutMetrics) -> LayoutAreas {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(metrics.stream_height),
                Constraint::Length(metrics.composer_height),
                Constraint::Length(metrics.status_height),
            ])
            .split(area);

        LayoutAreas {
            stream: chunks[0],
            composer: chunks[1],
            status: chunks[2],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::agent::types::{
        AssistantTurn, CallSettings, ContentBlock, Item, ResponseItem, Session, Turn, TurnStatus,
        UserMessage, UserTurn,
    };
    use crate::ui::realm::types::{Id, UiMsg};
    use chrono::{DateTime, Utc};
    use ratatui::Frame;
    use ratatui::text::Line;

    #[derive(Default)]
    struct FakeTerminal {
        inserted: Vec<Vec<Line<'static>>>,
        fail_draw: bool,
        fail_insert: bool,
        restored: bool,
        last_height: u16,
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
            Ok((80, self.last_height))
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

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::<RealmTerminal>::validation_app().unwrap();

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
        assert!(status_text(&model).contains("streaming"));

        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("done", TurnStatus::Finalized));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert_eq!(status_text(&model), "");

        model.turn = TurnSummary::Streaming;
        model.update(UiMsg::Interrupt);
        assert_eq!(status_text(&model), "interrupted");

        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("boom".to_string()),
        )));
        assert_eq!(status_text(&model), "error: boom");
    }

    #[test]
    fn spinner_advances_on_tick_while_streaming() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::SubmitComposer("hello".to_string()));
        let first = status_text(&model);

        model.update(UiMsg::Tick);
        let second = status_text(&model);

        assert_ne!(first, second);
        assert!(second.contains("streaming"));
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
        assert!(status_text(&model).contains("streaming"));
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
            started_at: timestamp(),
            ended_at: timestamp(),
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        })
    }

    fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
        Turn::Assistant(AssistantTurn {
            id: uuid::Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
            items: vec![Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: text.to_string(),
            })],
            status,
        })
    }

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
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
        assert_eq!(model.projection.live_text.as_str(), "hello\npartial");
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String("hello\npartial".to_string())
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

        assert_eq!(model.projection.live_text.as_str(), "safeunsafe");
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
        assert_eq!(model.projection.live_text.as_str(), "hello\nhi\nthere");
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
    fn new_session_snapshot_resets_stale_committed_cursor_state() {
        let mut old_session = Session::default();
        old_session
            .turns
            .push(assistant_turn("old", TurnStatus::Finalized));
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("fresh", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(old_session);
        model.projection.committed_line_count = 5;
        model.projection.live_text = SafeText::from_raw("stale");

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(model.projection.live_text.as_str(), "fresh");
    }

    #[test]
    fn empty_new_session_clears_previous_stream_content() {
        let mut old_session = Session::default();
        old_session
            .turns
            .push(assistant_turn("old", TurnStatus::Finalized));
        let new_session = Session::default();
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(old_session);
        model.apply_session_snapshot(new_session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(model.projection.live_text.as_str(), "");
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
        assert_eq!(model.projection.live_text.as_str(), "hi");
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
        assert_eq!(model.projection.live_text.as_str(), "partial");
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
        assert_eq!(terminal.inserted[0][0].to_string(), "stable");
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
    fn submit_composer_quits_when_agent_channel_is_closed() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));

        assert!(model.quit);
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

        model.refresh_status();

        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn composer_height_tracks_text_line_count() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, 1),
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
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, 1),
            4
        );
    }

    #[test]
    fn composer_height_uses_available_layout_space() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 24, 1), 22);
    }

    #[test]
    fn composer_height_keeps_minimum_for_small_viewports() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 4, 1), 3);
    }

    #[test]
    fn layout_metrics_use_full_terminal_height_cap() {
        let metrics = Model::<RealmTerminal>::layout_metrics(30, 10, None);

        assert_eq!(metrics.viewport_height, 10);
        assert_eq!(metrics.stream_height, 1);
        assert_eq!(metrics.status_height, 1);
        assert_eq!(metrics.composer_height, 8);
    }

    #[test]
    fn layout_areas_order_stream_composer_status() {
        let metrics = Model::<RealmTerminal>::layout_metrics(2, 10, None);
        let areas = Model::<RealmTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
            metrics,
        );

        assert_eq!(areas.stream.y, 0);
        assert_eq!(areas.composer.y, areas.stream.bottom());
        assert_eq!(areas.status.y, areas.composer.bottom());
        assert_eq!(areas.status.bottom(), metrics.viewport_height);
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
        // Height = 1 (stream) + 1 (status) + 3 (composer minimum) = 5
        assert_eq!(terminal.last_height, 5);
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
        // Height = 1 (stream) + 1 (status) + 6 (composer: 4 lines + border) = 8
        assert_eq!(terminal.last_height, 8);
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

        // Verify layout: composer at bottom (height 3), status above it (height 1),
        // stream fills the rest.
        assert_eq!(area.width, 80);
        assert_eq!(area.height, 24);

        // The composer area should be at the bottom (height 3). We verify by
        // checking that the last row has the composer border.
        let last_row = buffer.content().iter().skip(area.width as usize * 21);
        let has_composer_content = last_row.clone().any(|cell| !cell.symbol().is_empty());
        assert!(has_composer_content, "composer area should have content");
    }

    #[test]
    fn rendering_with_picker_replaces_status_area_without_changing_projection() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hello from stream", TurnStatus::Finalized));
        model.apply_session_snapshot(session);
        let before_projection = model.projection.clone();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        assert_eq!(model.projection, before_projection);
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 9);
        let buffer = &terminal.terminal.backend().buffer();
        let rendered = buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("/help"));
        assert!(rendered.contains("/clear"));
    }

    #[test]
    fn theme_picker_renders_inline_list_rows() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Themes));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 6);
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("default"));
        assert!(rendered.contains("catppuccin"));
    }

    #[test]
    fn picker_view_grows_status_area_height() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 9);
    }

    #[test]
    fn status_area_height_is_capped_and_clamped_by_terminal_space() {
        let items = (0..20)
            .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
            .collect::<Vec<_>>();
        let picker = PickerState::new(PickerKind::Commands, items);

        assert_eq!(
            Model::<RealmTerminal>::picker_status_height(24, Some(&picker)),
            8
        );
        assert_eq!(
            Model::<RealmTerminal>::picker_status_height(5, Some(&picker)),
            1
        );
    }

    #[test]
    fn active_picker_hides_status_text_rendering() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.turn = TurnSummary::Streaming;
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!rendered.contains("streaming"));
        assert!(rendered.contains("/help"));
    }

    #[test]
    fn startup_selection_metadata_is_stored_in_ui_model_state() {
        let model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENROUTER_PROVIDER.to_string(),
                current_model: "moonshotai/kimi-k2.6".to_string(),
            },
        })
        .unwrap();

        assert_eq!(
            model.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            model.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
    }

    #[test]
    fn model_catalog_includes_the_current_configured_model() {
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
            },
        })
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        assert!(
            model
                .picker
                .as_ref()
                .unwrap()
                .visible_items()
                .into_iter()
                .any(|item| item.value == "custom/model" && item.current)
        );
    }

    #[test]
    fn opening_command_picker_updates_model_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.redraw = false;

        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Commands)
        );
        assert!(model.redraw);
    }

    #[test]
    fn opening_help_picker_updates_model_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.redraw = false;

        model.update(UiMsg::OpenPicker(PickerKind::Help));

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Help)
        );
        assert!(model.redraw);
    }

    #[test]
    fn closing_picker_clears_picker_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.redraw = false;

        model.update(UiMsg::PickerClose);

        assert!(model.picker.is_none());
        assert!(model.redraw);
    }

    #[test]
    fn picker_state_changes_do_not_affect_projection_state() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hello", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(session);
        let before_projection = model.projection.clone();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.update(UiMsg::PickerClose);

        assert_eq!(model.projection, before_projection);
    }

    #[test]
    fn help_submission_opens_help_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/help".to_string()));

        assert!(rx.try_recv().is_err());
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Help)
        );
    }

    #[test]
    fn clear_submission_sends_new_session_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/clear".to_string()));

        assert_eq!(rx.try_recv().unwrap(), Command::NewSession);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn quit_and_exit_submission_set_quit_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut quit_model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        quit_model.update(UiMsg::SubmitComposer("/quit".to_string()));
        assert!(quit_model.quit);
        assert!(rx.try_recv().is_err());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut exit_model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        exit_model.update(UiMsg::SubmitComposer("/exit".to_string()));

        assert!(exit_model.quit);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn model_and_theme_submissions_open_secondary_pickers() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::SubmitComposer("/model".to_string()));
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Models)
        );

        model.update(UiMsg::SubmitComposer("/theme".to_string()));
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Themes)
        );
    }

    #[test]
    fn command_picker_selection_opens_model_picker_immediately() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['m', 'o', 'd'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Models)
        );
    }

    #[test]
    fn command_picker_selection_opens_theme_picker_immediately() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['t', 'h', 'e', 'm', 'e'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Themes)
        );
    }

    #[test]
    fn command_picker_selection_transitions_to_read_only_help_picker() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.update(UiMsg::PickerSelect);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Help);
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.query(), "");
        assert!(picker.visible_items().is_empty());

        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerAppend('m'));

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Help);
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.query(), "");
        assert!(picker.visible_items().is_empty());

        model.update(UiMsg::PickerSelect);
        assert!(model.picker.is_none());
    }

    #[test]
    fn help_picker_renders_minimal_shortcuts_only() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Help));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("! for bash mode"));
        assert!(rendered.contains("/ for commands"));
        assert!(rendered.contains("@ for file paths"));
        assert!(rendered.contains("? for help menu"));
        assert!(!rendered.contains("/clear"));
        assert!(!rendered.contains("/model"));
    }

    #[test]
    fn unknown_slash_submission_enqueues_as_ordinary_user_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/unknown".to_string()));

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("/unknown"))
        );
    }

    #[test]
    fn command_picker_unknown_query_falls_through_to_ordinary_enqueue() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['u', 'n', 'k', 'n', 'o', 'w', 'n'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue(UserMessage::new("/unknown"))
        );
        assert!(model.picker.is_none());
    }

    #[test]
    fn model_selection_sends_set_model() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SetModel("openai/gpt-5.5".to_string())
        );
        assert!(model.picker.is_none());
    }

    #[test]
    fn theme_selection_changes_live_theme_state() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
        assert!(model.picker.is_none());
    }

    #[test]
    fn current_selection_marker_appears_in_model_and_theme_row_data() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(Session::with_settings(CallSettings::with_model(
            "custom/model",
        )));

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        let model_picker = model.picker.as_ref().unwrap();
        let current_model = model_picker
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current_model.value, "custom/model");

        model.theme = crate::ui::theme::resolve("catppuccin");
        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        let theme_picker = model.picker.as_ref().unwrap();
        let current_theme = theme_picker
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current_theme.value, "catppuccin");
    }

    #[test]
    fn theme_selection_does_not_send_an_agent_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
    }

    #[test]
    fn theme_selection_updates_live_component_styles() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        let composer_borders = model
            .app
            .query(&Id::Composer, Attribute::Borders)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_borders();
        let status_style = model
            .app
            .query(&Id::Status, Attribute::Style)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_style();
        let stream_style = model
            .app
            .query(&Id::Stream, Attribute::Style)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_style();

        assert_eq!(composer_borders.color, model.theme.accent);
        assert_eq!(status_style, model.theme.secondary);
        assert_eq!(stream_style, model.theme.primary_bold);
    }

    #[test]
    fn model_picker_select_preserves_current_selection_by_default() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SetModel("custom/model".to_string())
        );
    }

    #[test]
    fn theme_picker_select_preserves_current_selection_by_default() {
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts::test(
            crate::ui::theme::resolve("catppuccin"),
        ))
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
    }

    #[test]
    fn reopening_model_picker_before_snapshot_uses_pending_selection() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        let current = model
            .picker
            .as_ref()
            .unwrap()
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current.value, "openai/gpt-5.5");
        assert_eq!(
            model
                .picker
                .as_ref()
                .and_then(PickerState::selected_item)
                .unwrap()
                .value,
            "openai/gpt-5.5"
        );
    }

    #[test]
    fn failed_model_send_does_not_set_pending_selection() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        let current = model
            .picker
            .as_ref()
            .unwrap()
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current.value, "custom/model");
    }
}
