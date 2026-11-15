use super::*;
use crate::agent::protocol::{Command, Decision, ProviderEntry};
use crate::agent::types::{
    AssistantTurn, AssistantTurnStatus, CallSettings, Item, ReasoningItem, ReasoningItemStatus,
    ResponseItem, Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurn,
    UserTurnStatus,
};
use crate::auth::CredentialStatus;
use crate::ui::realm::components::activity::ActivityRow;
use crate::ui::realm::components::config::ConfigTab;
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::types::{Id, InterruptSource, UiMsg};
use crate::ui::views::projection::render_session_lines_with_style;
use chrono::{DateTime, Utc};
use ratatui::Frame;
use ratatui::text::Line;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

struct FakeTerminal {
    inserted: Vec<Vec<Line<'static>>>,
    inspection: bool,
    draws: usize,
    inspection_transitions: Vec<bool>,
    fail_draw: bool,
    fail_insert: bool,
    restored: bool,
    width: u16,
    last_height: u16,
    screen_height: Option<u16>,
    buffer: Option<ratatui::buffer::Buffer>,
    /// How long each draw takes, on the clock the Model reads: a slow terminal or a large frame.
    draw_cost: Option<(FakeClock, Duration)>,
}

impl Default for FakeTerminal {
    fn default() -> Self {
        Self {
            inserted: Vec::new(),
            inspection: false,
            draws: 0,
            inspection_transitions: Vec::new(),
            fail_draw: false,
            fail_insert: false,
            restored: false,
            width: 80,
            last_height: 0,
            screen_height: None,
            buffer: None,
            draw_cost: None,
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

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.last_height = height;
        self.draws += 1;
        if let Some((clock, cost)) = &self.draw_cost {
            clock.advance(*cost);
        }
        if self.screen_height.is_some() && !self.fail_draw {
            let backend = ratatui::backend::TestBackend::new(self.width, height);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal.draw(render).unwrap();
            self.buffer = Some(terminal.backend().buffer().clone());
            Ok(())
        } else {
            self.draw(render)
        }
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        Ok((self.width, self.screen_height.unwrap_or(self.last_height)))
    }

    fn set_inspection(&mut self, active: bool) -> io::Result<()> {
        if self.inspection != active {
            self.inspection_transitions.push(active);
        }
        self.inspection = active;
        Ok(())
    }

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
        assert!(
            !self.inspection,
            "root history inserted into alternate screen"
        );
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

/// One row of a mounted-style component, as drawn at 80 columns.
fn row_of(component: &mut impl tuirealm::component::Component) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 1)).unwrap();
    terminal
        .draw(|frame| component.view(frame, frame.area()))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..80)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// A Status Bar over the Model's stores.
fn status_bar_of<T: MisoTerminal>(model: &Model<T>) -> StatusBar {
    StatusBar::new(
        model.agent.clone(),
        model.ui.clone(),
        model.selection_metadata.current_model.clone(),
        model.theme.clone(),
    )
}

/// A Mode Line over the Model's stores.
fn mode_line_of<T: MisoTerminal>(model: &Model<T>) -> ModeLine {
    ModeLine::new(
        model.agent.clone(),
        model.ui.clone(),
        model.selection_metadata.current_mode.clone(),
        model.clock.clone(),
        model.theme.clone(),
    )
}

fn status_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut status_bar_of(model))
}

/// Interrupt and error text lives in the Activity Row, never in the Status Bar.
fn assert_no_exception_in_status_bar<T: MisoTerminal>(model: &Model<T>) {
    let text = status_text(model);
    assert!(
        !text.contains("interrupted") && !text.contains("error:"),
        "status bar carries exception text: {text}"
    );
}

/// The Activity Row as drawn: the Model's facts through the Component.
fn activity_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut ActivityRow::new(
        model.agent.clone(),
        model.ui.clone(),
        model.session_turn.clone(),
    ))
}

fn write_file(root: &Path, relative: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "content").unwrap();
}

fn test_skills(root: &Path) -> Arc<crate::skills::SkillCatalog> {
    for (name, extra) in [
        ("review", "argument-hint: <path>\n"),
        ("help", ""),
        ("hidden", "user-invocable: false\n"),
        ("broken", "name: wrong\n"),
    ] {
        let package = root.join(".agents/skills").join(name);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Review code\n{extra}---\nBody"),
        )
        .unwrap();
    }
    Arc::new(crate::skills::SkillCatalog::discover(
        None,
        root,
        None,
        &crate::config::ToolLimits::default(),
    ))
}

#[test]
fn skill_picker_inserts_without_submitting_and_shows_hints_and_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    opts.agent = AgentStore::detached().with_sink(tx);
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Model::new_test(opts).unwrap();
    model.open_picker(PickerKind::Commands);
    // The ten built-ins fill the picker window, so narrow to the Skills first; every test
    // skill shares the description "Review code", so the negative checks can fail.
    for ch in "review code".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    let rows = rendered_picker(&mut model);
    let text = rows.join("\n");
    for _ in 0.."review code".len() {
        model.update(UiMsg::PickerBackspace);
    }
    assert!(text.contains("/skill:help"), "{text}");
    assert!(
        !text.contains("hidden") && !text.contains("broken"),
        "{text}"
    );
    // The built-ins and the first Skill fill the picker window; narrow to find the next.
    for ch in "review".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    let rows = rendered_picker(&mut model);
    for _ in 0.."review".len() {
        model.update(UiMsg::PickerBackspace);
    }
    let review_row = rows
        .iter()
        .find(|row| row.contains("/review"))
        .expect("skill in picker");
    assert!(review_row.contains("Review code"), "{review_row}");
    assert!(review_row.contains("<path>"), "{review_row}");
    for ch in "<path>".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    model.update(UiMsg::PickerSelect);
    assert_eq!(model.composer_text(), "/review ");
    assert!(
        !frame_text(&mut model).contains("/skill:help"),
        "selecting must close the picker"
    );
    assert!(
        rx.try_recv().is_err(),
        "selecting a Skill only edits the Composer"
    );
    let banner = line_texts(&Model::<RealmTerminal>::startup_banner_lines(
        &model.selection_metadata,
    ));
    assert!(
        banner
            .iter()
            .any(|line| line.contains("Skill") && line.contains("broken"))
    );
}

#[test]
fn skill_submissions_are_sent_raw_for_the_agent_to_resolve() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme());
    opts.agent = AgentStore::detached().with_sink(tx);
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Model::<RealmTerminal>::new_test(opts).unwrap();
    // Even a disabled Skill is sent: only the Agent decides, and rejects it there.
    for text in ["/hidden", "/skill:help @file arguments"] {
        model.submit_composer(text.into());
        let Command::SubmitComposer {
            submission_id,
            text: sent,
        } = rx.try_recv().unwrap()
        else {
            panic!("submission")
        };
        assert_eq!(sent, text);
        model.fail_published(
            submission_id,
            crate::agent::protocol::SubmissionError::SkillNotUserInvocable("hidden".into()).into(),
        );
    }
}

fn model_with_cwd(cwd: &Path) -> Model<FakeTerminal> {
    Model::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_working_directory: cwd.display().to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap()
}

fn send_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code,
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());
}

fn send_key_with_modifiers<T: MisoTerminal>(
    model: &mut Model<T>,
    code: tuirealm::event::Key,
    modifiers: tuirealm::event::KeyModifiers,
) {
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent { code, modifiers },
            ));
    model.process_realm_messages(msg.into_iter().collect());
}

fn type_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
    for ch in text.chars() {
        send_key(model, tuirealm::event::Key::Char(ch));
    }
}

fn paste_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
    let msg = model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste(text.to_string()));
    model.process_realm_messages(msg.into_iter().collect());
}

fn finish_file_search<T: MisoTerminal>(model: &mut Model<T>, files: &[&str]) {
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: model.file_reference_search_generation,
        files: files
            .iter()
            .copied()
            .map(FileReference::from_path)
            .collect(),
    });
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

/// Renders one frame of a `Model<FakeTerminal>` and returns it as plain
/// text, one row per line — the same view `UiHarness::frame` gives, for the
/// tests in this file that build a bare `Model` instead of a full harness.
fn frame_text(model: &mut Model<FakeTerminal>) -> String {
    model.draw();
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (0..buffer.area.height)
        .map(|row| buffer_row_string(buffer, row))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders one frame and returns the picker's status-area rows as plain
/// text, one row per line — the same area `render_picker_inline` draws to,
/// and no more (the composer gutter and transcript print similar text
/// elsewhere in the frame, so a whole-frame check would be ambiguous).
/// Reuses `Model::todo_layout_metrics`/`layout_areas`, the same layout math
/// `Model::view` itself uses, instead of reimplementing it. A picker's kind
/// is identified from its rows' content (`picker_title` is test-only and
/// never rendered): `/help` for Commands, `? for help menu` for Help, file
/// rows or `scanning files` for Files, a model-name row for Models, a theme
/// name like `catppuccin` for Themes, a mode row for Modes, `Enter inspect`
/// for Agents. The selected row is prefixed with
/// `crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL`.
fn rendered_picker(model: &mut Model<FakeTerminal>) -> Vec<String> {
    model.draw();
    // `terminal.size()` is the full terminal size `Model::view` itself feeds
    // into `todo_layout_metrics` (here always the fixed `screen_height` a
    // `FakeTerminal` is built with). The drawn buffer's own area is smaller
    // — it's sized to the *computed* `viewport_height` — so using it as the
    // height input here would feed a shrunk height back into the same
    // metrics call and compute the wrong areas.
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.todo_layout_metrics(width, height, model.stream.borrow().live_line_count());
    let areas = Model::<FakeTerminal>::layout_areas(
        ratatui::layout::Rect::new(0, 0, width, metrics.viewport_height),
        metrics,
    );
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.status.y..areas.status.y + areas.status.height)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

/// Renders one frame and returns the todo view's header row plus its first
/// content row (or fewer, if the view is empty/hidden) — the same area
/// `Model::view` draws `TodoView::lines()` into. Reuses
/// `Model::todo_layout_metrics`/`layout_areas` like `rendered_picker` does.
/// The header alone (`· Full · PgUp/PgDn` for the expanded view vs `· N
/// hidden` for the compact one) distinguishes full/compact; the first
/// content row is what "scrolled" vs "back at the top" looks like from
/// outside the component. Deliberately limited to these two rows rather
/// than the whole area: `TodoView::lines()` clamps `scroll` while
/// rendering, and the *number* of visible rows shifts with unrelated
/// layout changes (e.g. the activity row appearing/disappearing as a turn
/// starts streaming) even when scroll itself hasn't moved, so comparing
/// full snapshots would flag those as spurious differences. Not meaningful
/// while approval is active: `Model::view` then renders only the
/// `Approval` component over the whole frame, so there is no todos area to
/// read back.
fn rendered_todos(model: &mut Model<FakeTerminal>) -> Vec<String> {
    model.draw();
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.todo_layout_metrics(width, height, model.stream.borrow().live_line_count());
    let areas = Model::<FakeTerminal>::layout_areas(
        ratatui::layout::Rect::new(0, 0, width, metrics.viewport_height),
        metrics,
    );
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.todos.y..areas.todos.y + areas.todos.height)
        .take(2)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

fn send_focused_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
    let id = *model.app.focus().unwrap();
    let msg = model
        .app
        .get_component_mut(&id)
        .unwrap()
        .on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code,
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));
    model.process_realm_messages(msg.into_iter().collect());
}

/// Drives a `Model<FakeTerminal>` the way the real terminal and agent loop
/// would — through `UiMsg` and the published Session, key events routed by whichever
/// component has focus, and a live command channel — and observes it only
/// through what a viewer or the agent loop could observe: the rendered
/// frame, which component has focus, and commands sent. Setup that is not
/// itself under test (building a `Session`, resizing the terminal) still
/// reaches `model` directly, the same private-but-visible-to-tests surface
/// every other test in this file already uses; only the assertions this
/// harness exists to replace stop reading `Model`'s internal
/// `inspector`/`approval_*`/`child_*` bookkeeping fields.
struct UiHarness {
    model: Model<FakeTerminal>,
    commands_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    // The most recently applied root session id, so `approval()` can decide
    // whether a batch is the root's own (sent unscoped, matching
    // `send_approval_batch` in `loop_task.rs`) or a child's (sent scoped via
    // nested in the root's live state) without the caller having
    // to repeat it on every call.
    root: Option<uuid::Uuid>,
    /// The latest snapshot sent for each session, and the snapshot as it was before waiting
    /// calls were added to it.
    sessions: std::collections::HashMap<uuid::Uuid, Session>,
    bases: std::collections::HashMap<uuid::Uuid, Session>,
    /// The clock of a harness built by `new` or `with_terminal`, which the test moves by hand.
    fake_clock: Option<FakeClock>,
}

impl UiHarness {
    /// An 80x24 terminal with a live command channel, matching how the real
    /// UI is wired.
    fn new() -> Self {
        Self::with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        })
    }

    fn with_terminal(terminal: FakeTerminal) -> Self {
        let fake = FakeClock::new();
        let mut harness = Self::build(terminal, fake.clock());
        harness.fake_clock = Some(fake);
        harness
    }

    /// An 80x24 terminal whose every draw moves the harness clock by `cost`.
    fn with_draw_cost(cost: Duration) -> Self {
        let fake = FakeClock::new();
        let mut harness = Self::build(
            FakeTerminal {
                screen_height: Some(24),
                draw_cost: Some((fake.clone(), cost)),
                ..Default::default()
            },
            fake.clock(),
        );
        harness.fake_clock = Some(fake);
        harness
    }

    /// Moves the harness clock, which stands still otherwise.
    fn advance(&mut self, by: Duration) {
        self.fake_clock
            .as_ref()
            .expect("a harness built with its own clock moves that clock")
            .advance(by);
    }

    /// An 80x24 terminal whose time, and so the prompt's dwell, the test moves by hand.
    fn with_clock(clock: Clock) -> Self {
        Self::build(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
            clock,
        )
    }

    fn build(terminal: FakeTerminal, clock: Clock) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let model = Model::new_test(
            ModelOpts::test(UiTheme::default())
                .with_terminal(terminal)
                .with_command_sink(tx)
                .with_clock(clock),
        )
        .unwrap();
        Self {
            model,
            commands_rx: rx,
            root: None,
            sessions: Default::default(),
            bases: Default::default(),
            fake_clock: None,
        }
    }

    fn send(&mut self, msg: UiMsg) {
        self.model.update(msg);
    }

    /// A key event delivered to whichever component currently has focus, the
    /// same routing the real crossterm input listener performs.
    fn key(&mut self, code: tuirealm::event::Key) {
        self.key_with_modifiers(code, tuirealm::event::KeyModifiers::NONE);
    }

    fn key_with_modifiers(
        &mut self,
        code: tuirealm::event::Key,
        modifiers: tuirealm::event::KeyModifiers,
    ) {
        let id = *self.model.app.focus().unwrap();
        let msg =
            self.model
                .app
                .get_component_mut(&id)
                .unwrap()
                .on(&tuirealm::event::Event::Keyboard(
                    tuirealm::event::KeyEvent { code, modifiers },
                ));
        self.model.process_realm_messages(msg.into_iter().collect());
    }

    /// Publishes the root session, the way the real agent loop publishes its own.
    fn root(&mut self, session: Session) -> uuid::Uuid {
        let id = session.id();
        self.root = Some(id);
        self.sessions.insert(id, session.clone());
        self.model.publish(session);
        id
    }

    /// Opens the Config Panel on the Agents tab, the way `/agents` does.
    fn open_agents_tab(&mut self) {
        self.model.open_config(ConfigTab::Agents);
    }

    /// Opens the Agents tab and inspects its first agent, the way a user opens the inspector.
    fn inspect_first_agent(&mut self) {
        self.open_agents_tab();
        self.key(tuirealm::event::Key::Enter);
    }

    /// A child session as the root lists it in its published live state.
    fn child(&mut self, _root: uuid::Uuid, session: Session) -> uuid::Uuid {
        let id = session.id();
        self.sessions.insert(id, session.clone());
        self.model.publish_child(session);
        id
    }

    /// The child publishes a new version of its Session, changed by `f`.
    fn update_child(&mut self, id: uuid::Uuid, f: impl FnOnce(&mut Session)) {
        let mut session = self.sessions[&id].clone();
        f(&mut session);
        let root = self.root.unwrap();
        self.child(root, session);
    }

    /// Re-sends the snapshot of session `id` with a completed response whose `items` wait for
    /// approval, the way the owning loop would. The root is published, a child's Session is
    /// listed in the root's live state.
    fn waiting(&mut self, id: uuid::Uuid, items: Vec<Item>) {
        let base = self
            .bases
            .entry(id)
            .or_insert_with(|| self.sessions[&id].clone())
            .clone();
        let session = session_awaiting(base, items);
        match self.root {
            Some(root) if id != root => {
                self.child(root, session);
            }
            _ => {
                self.root(session);
            }
        }
    }

    /// A new child session of the current root whose response waits on `items`.
    fn waiting_child(&mut self, items: Vec<Item>) -> uuid::Uuid {
        let root = self.root.unwrap();
        let root_session = self.sessions[&root].clone();
        let child = self.child(root, viewport_child(&root_session, "Reviewer"));
        self.waiting(child, items);
        child
    }

    /// Re-sends session `id` as it was before `waiting`, so nothing waits any more.
    fn clear_waiting(&mut self, id: uuid::Uuid) {
        let base = self.bases.remove(&id).unwrap();
        match self.root {
            Some(root) if id != root => {
                self.child(root, base);
            }
            _ => {
                self.root(base);
            }
        }
    }

    /// The Agent publishes that it did not apply the decision or reply on `owner`'s `item`.
    fn fail_prompt(&mut self, owner: uuid::Uuid, item: uuid::Uuid, failure: PromptFailure) {
        self.model.update_published(|session| {
            session.live_mut().fail_prompt(
                crate::agent::types::PromptKey {
                    session_id: owner,
                    tool_item_id: item,
                },
                failure,
            );
        });
    }

    fn reject(&mut self, owner: uuid::Uuid, item: uuid::Uuid, reason: DecisionRejection) {
        self.fail_prompt(owner, item, PromptFailure::Decision(reason));
    }

    /// Commands sent to the agent loop since the last call, in order.
    fn commands(&mut self) -> Vec<Command> {
        std::iter::from_fn(|| self.commands_rx.try_recv().ok()).collect()
    }

    /// Types `/permissions` and delivers the Agent's acceptance, the round trip that opens the
    /// panel. The submission itself is the only command sent.
    fn open_config(&mut self) {
        self.open_config_with("/permissions", ConfigTab::Permissions);
    }

    /// Types `slash` and delivers the Agent's acceptance as `OpenConfig(tab)`.
    fn open_config_with(&mut self, slash: &str, tab: ConfigTab) {
        self.send(UiMsg::SubmitComposer(slash.into()));
        let sent = self.commands();
        let [
            Command::SubmitComposer {
                submission_id,
                text,
            },
        ] = sent.as_slice()
        else {
            panic!("expected one SubmitComposer, got {sent:?}");
        };
        assert_eq!(text, slash);
        let submission_id = *submission_id;
        self.model.accept_published(
            submission_id,
            crate::agent::protocol::AcceptedSubmission::Builtin(builtin_for_tab(tab)),
        );
        // Shim: no built-in opens the Status tab yet, so select it directly.
        self.model.open_config(tab);
    }

    /// Renders one frame and returns it as plain text, one row per line.
    fn frame(&mut self) -> String {
        self.model.draw();
        self.last_frame()
    }

    /// The text of the frame already on the fake terminal, without drawing.
    fn last_frame(&self) -> String {
        let buffer = self
            .model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap();
        (0..buffer.area.height)
            .map(|row| buffer_row_string(buffer, row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn focus(&self) -> Option<Id> {
        self.model.app.focus().copied()
    }
}

#[test]
fn root_approval_interrupt_sends_session_scoped_cancel() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();

    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));

    // An interrupt on the root's own approval cancels the root session,
    // routed through `SessionCommand` like every other approval command,
    // rather than a bare `Command::Cancel`.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::Cancel),
        }]
    );
}

#[test]
fn tool_progress_refreshes_the_childs_viewport_block() {
    let mut harness = UiHarness::new();
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    let item = uuid::Uuid::new_v4();
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item),
        )],
    ));
    let child_id = harness.child(root_id, child);

    let before = harness.frame();
    assert!(!before.contains("progress marker"));

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "progress marker".into(),
                data: None,
            },
        );
    });

    let after = harness.frame();
    assert!(
        after.contains("progress marker"),
        "ToolProgress must refresh the child's rendered viewport block:\n{after}"
    );
}

#[test]
fn viewport_orders_children_by_launch_not_picker_state() {
    let mut harness = UiHarness::new();
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut launched = Vec::new();
    for definition in ["Zed", "Mike", "Alpha"] {
        let child = viewport_child(&root, definition);
        harness.child(root_id, child);
        launched.push(definition);
    }
    // Sanity: launch order isn't already alphabetical, so a badge sorted by
    // name (or by UUID) wouldn't coincidentally match launch order either.
    let mut alphabetical = launched.clone();
    alphabetical.sort_unstable();
    assert_ne!(
        alphabetical, launched,
        "test fixture must not already be alphabetically ordered"
    );

    let frame = harness.frame();
    let positions: Vec<_> = launched
        .iter()
        .map(|definition| {
            frame
                .find(definition)
                .unwrap_or_else(|| panic!("{definition} badge visible in viewport"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "viewport must list children in launch order:\n{frame}"
    );
}

#[test]
fn a_later_owner_waits_behind_the_first_and_advances_when_it_clears() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let first = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "first")]);
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "second")]);

    // The first owner to have something waiting stays in front.
    let frame = harness.frame();
    assert!(frame.contains("first"), "{frame}");
    assert!(!frame.contains("second"), "{frame}");

    // Once its calls are decided, the next owner's prompt is shown.
    harness.clear_waiting(first);
    let frame = harness.frame();
    assert!(frame.contains("second"), "{frame}");
}

#[test]
fn an_approval_prompt_surfaces_from_the_first_root_snapshot() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    harness.root(root.clone());
    harness.waiting(
        root.id(),
        vec![simple_call(uuid::Uuid::new_v4(), "early call")],
    );

    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(
        frame.contains("early call") && frame.contains("1. Run once"),
        "a waiting call must surface:\n{frame}"
    );
}

#[test]
fn child_inspector_terminal_siblings_scroll_and_approval_restore_view() {
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
    };
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(12),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    // Numbered rather than repeated lines, so scrolling can be observed in
    // the rendered frame instead of by reading the inspector's private
    // `scroll` field: which transcript lines are visible pins down the
    // window, the same way a viewer would judge it.
    let transcript = (1..=30)
        .map(|line| format!("transcript line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    for (label, outcome) in [
        (
            "Completed child",
            RunOutcome::Completed {
                response: "done".into(),
            },
        ),
        (
            "Recovered child",
            RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            },
        ),
    ] {
        let mut child = Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                root.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect files".into(),
                },
                label.into(),
            )
            .settled(outcome),
        );
        child
            .turns_mut_for_test()
            .push(assistant_turn(&transcript, TurnStatus::Finalized));
        harness.child(root_id, child);
    }
    for ch in "draft stays".chars() {
        harness.key(Key::Char(ch));
    }
    harness.send(UiMsg::SubmitComposer("/agents".into()));
    let Command::SubmitComposer {
        submission_id: id, ..
    } = harness.commands_rx.try_recv().unwrap()
    else {
        panic!("expected SubmitComposer")
    };
    harness.model.accept_published(
        id,
        crate::agent::protocol::AcceptedSubmission::Builtin(builtin_for_tab(ConfigTab::Agents)),
    );
    assert_eq!(harness.model.composer_text(), "draft stays");

    // Down moves the picker selection off its initial ("Completed child")
    // entry, onto "Recovered child"; Enter opens the inspector on whichever
    // is selected.
    harness.key(Key::Down);
    harness.key(Key::Enter);

    let inspecting_second = harness.frame();
    assert!(inspecting_second.contains("Recovered child"));
    assert!(inspecting_second.contains("Assignment from agent"));
    assert!(inspecting_second.contains("Ctrl-C stop viewed agent"));
    assert!(!inspecting_second.contains("draft stays"));
    assert!(inspecting_second.contains("transcript line 1"));
    assert!(!inspecting_second.contains("transcript line 30"));

    harness.key(Key::PageDown);
    let scrolled = harness.frame();
    assert!(
        !scrolled.contains("Assignment from agent"),
        "PageDown must scroll past the assignment banner:\n{scrolled}"
    );

    harness.key(Key::End);
    let bottom = harness.frame();
    assert!(
        bottom.contains("transcript line 30"),
        "End must scroll to the bottom of the transcript:\n{bottom}"
    );

    harness.key(Key::Home);
    harness.key(Key::Left);
    let inspecting_first = harness.frame();
    assert!(inspecting_first.contains("Completed child"));
    assert!(!inspecting_first.contains("Recovered child"));

    harness.key(Key::Right);
    let back_to_second = harness.frame();
    assert!(back_to_second.contains("Recovered child"));

    harness.waiting(
        root_id,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    // The prompt takes the keyboard from the inspector.
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.model.terminal.as_mut().unwrap().screen_height = Some(8);
    // The prompt covers the foot of the inspector at the smaller size; render it once to
    // prove that doesn't panic.
    harness.frame();

    harness.clear_waiting(root_id);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    // The inspector must still be showing the sibling selected before the
    // approval interlude, at the new terminal size. (A single word, since at
    // width 40 the label may wrap between words.)
    let after_approval = harness.frame();
    assert!(after_approval.contains("Recovered"));

    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "draft stays");
    // Esc leaves the inspector for the Agents tab underneath; a second Esc closes the panel.
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Config));
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    // Only the `/agents` submission itself reached the Agent.
    assert!(harness.commands().is_empty());
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn child_inspector_root_transition_restores_composer_without_history_leak() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let inspecting = harness.frame();
    assert!(inspecting.contains("Ctrl-C stop viewed agent"));

    // A brand-new root session (a different id, i.e. `/clear`) must force the
    // inspector closed and hand focus back to the Agents tab underneath, which Esc closes.
    harness.root(Session::new());
    let after_new_session = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Config));
    assert!(!after_new_session.contains("Ctrl-C stop viewed agent"));
    harness.key(Key::Esc);
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn the_inspector_follows_a_child_publish_and_ignores_a_root_only_publish() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child
        .turns_mut_for_test()
        .push(assistant_turn("first words", TurnStatus::Finalized));
    let child_id = harness.child(root_id, child);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let before = harness.frame();
    assert!(before.contains("first words") && !before.contains("later words"));

    publish_unrelated_change(&mut harness.model);
    assert_eq!(harness.frame(), before);

    harness.update_child(child_id, |child| {
        child
            .turns_mut_for_test()
            .push(assistant_turn("later words", TurnStatus::Finalized));
    });
    let after = harness.frame();
    assert!(after.contains("first words") && after.contains("later words"));
}

/// An inspector open on a settled child with a 30-line transcript, in a `height`-row terminal.
fn inspector_on_a_long_transcript(height: u16) -> UiHarness {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(height),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let transcript = (1..=30)
        .map(|line| format!("transcript line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut child = viewport_child(&root, "Reviewer");
    child
        .turns_mut_for_test()
        .push(assistant_turn(&transcript, TurnStatus::Finalized));
    harness.child(root_id, child);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness
}

/// The inspector's body rows: everything between the title and the footer.
fn inspector_body(frame: &str) -> Vec<String> {
    let rows: Vec<_> = frame.lines().map(str::to_string).collect();
    rows[1..rows.len() - 1].to_vec()
}

#[test]
fn inspector_end_then_up_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();

    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());
    assert!(
        at_end.iter().any(|row| row.contains("transcript line 30")),
        "End shows the last line: {at_end:?}"
    );

    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
    assert_ne!(up_one[0], at_end[0]);
}

#[test]
fn inspector_end_and_up_in_one_wake_still_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.key(Key::Home);
    harness.frame();
    harness.key(Key::End);
    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
}

#[test]
fn inspector_end_before_the_first_draw_lands_at_the_bottom() {
    use tuirealm::event::Key;
    let bottom = |harness: &mut UiHarness| {
        inspector_body(&harness.frame())
            .iter()
            .any(|row| row.contains("transcript line 30"))
    };

    // End in the same frame as the Enter that opened the inspector.
    let mut harness = inspector_on_a_long_transcript(12);
    harness.key(Key::End);
    assert!(
        bottom(&mut harness),
        "End before any draw reaches the bottom"
    );

    // End in the same frame as a sibling switch, which starts a fresh view.
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::Right);
    harness.key(Key::End);
    assert!(
        bottom(&mut harness),
        "End after a switch reaches the bottom"
    );
}

#[test]
fn a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    harness.model.terminal.as_mut().unwrap().screen_height = Some(20);

    let before = harness.model.terminal.as_ref().unwrap().draws;
    let body = inspector_body(&harness.frame());
    assert_eq!(harness.model.terminal.as_ref().unwrap().draws - before, 1);
    assert!(
        body.iter().any(|row| row.contains("transcript line 30")),
        "the one draw is already anchored at the end: {body:?}"
    );
}

#[test]
fn reopening_the_inspector_starts_at_the_top() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());
    assert!(at_end.iter().any(|row| row.contains("transcript line 30")));

    // Closing and reopening the inspector starts at the top, not where it was left.
    harness.key(Key::Esc);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    let reopened = inspector_body(&harness.frame());
    assert!(
        reopened.iter().any(|row| row.contains("transcript line 1")),
        "reopened at the top: {reopened:?}"
    );
}

/// The key events in `keys` handled by the focused component before any of their messages is
/// processed, as the events queued within one frame.
fn key_batch(harness: &mut UiHarness, keys: &[tuirealm::event::Key]) {
    let id = *harness.model.app.focus().unwrap();
    let msgs: Vec<_> =
        keys.iter()
            .filter_map(|code| {
                harness.model.app.get_component_mut(&id).unwrap().on(
                    &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                        code: *code,
                        modifiers: tuirealm::event::KeyModifiers::NONE,
                    }),
                )
            })
            .collect();
    harness.model.process_realm_messages(msgs);
}

#[test]
fn the_inspector_at_the_end_does_not_follow_a_growing_transcript() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    let child_id = harness
        .sessions
        .iter()
        .find(|(_, session)| session.delegation().is_some())
        .map(|(id, _)| *id)
        .unwrap();
    harness.update_child(child_id, |child| {
        child
            .turns_mut_for_test()
            .push(assistant_turn("later words", TurnStatus::Finalized));
    });
    assert_eq!(inspector_body(&harness.frame()), at_end);
}

#[test]
fn shrinking_the_terminal_after_end_keeps_the_first_row() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.model.terminal.as_mut().unwrap().screen_height = Some(8);
    let shrunk = inspector_body(&harness.frame());
    assert_eq!(shrunk[0], at_end[0], "the scroll is a row, not the end");
}

#[test]
fn down_past_the_bottom_then_up_in_one_wake_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.key(Key::Down);
    harness.key(Key::Down);
    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
}

/// An inspector open on a 30-line child with a 60-line sibling, so the two extents differ.
fn inspector_with_a_longer_sibling() -> UiHarness {
    let mut harness = inspector_on_a_long_transcript(12);
    let root_id = harness.root.unwrap();
    let root = harness.sessions[&root_id].clone();
    let transcript = (1..=60)
        .map(|line| format!("other line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut other = viewport_child(&root, "Other");
    other
        .turns_mut_for_test()
        .push(assistant_turn(&transcript, TurnStatus::Finalized));
    harness.child(root_id, other);
    harness.frame();
    harness
}

fn shows(body: &[String], text: &str) -> bool {
    body.iter().any(|row| row.contains(text))
}

#[test]
fn end_after_a_sibling_key_in_one_batch_still_reaches_the_bottom() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();

    key_batch(&mut harness, &[Key::Right, Key::End]);
    let body = inspector_body(&harness.frame());
    assert!(
        shows(&body, "other line 60"),
        "End after Right reaches the sibling's bottom: {body:?}"
    );
}

#[test]
fn a_sibling_key_opens_the_sibling_at_its_top_not_the_scroll_of_the_last_child() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();
    harness.key(Key::PageDown);
    harness.key(Key::PageDown);
    let scrolled = inspector_body(&harness.frame());
    assert!(
        shows(&scrolled, "transcript line 17"),
        "paged: {scrolled:?}"
    );

    harness.key(Key::Right);
    let body = inspector_body(&harness.frame());
    assert!(shows(&body, "other line 1"), "sibling at its top: {body:?}");
    assert!(!shows(&body, "other line 17"), "not scrolled: {body:?}");
}

#[test]
fn a_sibling_key_in_the_same_batch_as_paging_opens_the_sibling_at_its_top() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();

    key_batch(&mut harness, &[Key::PageDown, Key::PageDown, Key::Right]);
    let body = inspector_body(&harness.frame());
    assert!(shows(&body, "other line 1"), "sibling at its top: {body:?}");
    assert!(!shows(&body, "other line 17"), "not scrolled: {body:?}");
}

#[test]
fn inspector_scroll_stays_consistent_with_the_drawn_frame_after_a_resize() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    harness.frame();

    harness.model.terminal.as_mut().unwrap().screen_height = Some(20);
    let taller = inspector_body(&harness.frame());
    assert!(
        taller.iter().any(|row| row.contains("transcript line 30")),
        "still anchored at the end after growing: {taller:?}"
    );

    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], taller[..taller.len() - 1]);
}

#[test]
fn child_inspector_renders_owned_live_tool_progress() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    let item = uuid::Uuid::new_v4();
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item),
        )],
    ));
    let child_id = harness.child(root_id, child);

    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "child live output".into(),
                data: None,
            },
        );
    });

    // Closing the inspector shows the same live output in the compact
    // viewport block underneath the composer, once the Agents tab closes too.
    harness.key(Key::Esc);
    harness.key(Key::Esc);
    let viewport = harness.frame();
    assert!(viewport.contains("child live output"));

    // Reopening the inspector on the same child shows it there too.
    harness.open_agents_tab();
    harness.key(Key::Enter);
    let inspector = harness.frame();
    assert!(inspector.contains("child live output"));
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn child_inspector_resize_does_not_recommit_existing_root_history() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "Already committed long root response with many words wrapping after a resize",
        TurnStatus::Finalized,
    ));
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    let before = harness.model.terminal.as_ref().unwrap().inserted.clone();

    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.model.terminal.as_mut().unwrap().width = 20;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.model.terminal.as_ref().unwrap().inserted, before);
}

/// A shell call waiting for approval, as a snapshot carries it.
fn awaiting_item(
    id: uuid::Uuid,
    title: &str,
    details: serde_json::Value,
    shell: Option<crate::tool::ShellApproval>,
) -> Item {
    Item::Tool(
        ToolItem::fixture_gated(
            "shell",
            "{}",
            ToolItemStatus::AwaitingApproval,
            serde_json::json!({}),
            crate::tool::ApprovalRequest {
                shell,
                title: title.into(),
                details,
            },
        )
        .with_id(id),
    )
}

fn simple_call(id: uuid::Uuid, title: &str) -> Item {
    awaiting_item(id, title, serde_json::json!({}), None)
}

/// `session` with a completed response whose `items` wait for the user.
fn session_awaiting(mut session: Session, items: Vec<Item>) -> Session {
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::AwaitingToolResponse,
        items,
    ));
    session
}

fn viewport_child(root: &Session, name: &str) -> Session {
    viewport_child_labeled(
        root,
        name,
        Some(crate::agent::types::AgentColor::Purple),
        "Reviewing Authentication".into(),
    )
}

fn viewport_child_labeled(
    root: &Session,
    name: &str,
    color: Option<crate::agent::types::AgentColor>,
    label: String,
) -> Session {
    Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            name.into(),
            color,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            label,
        ),
    )
}

/// Has the agent blocks select their props for a `width`-column terminal, as the layout does.
fn sync_agent_blocks<T: MisoTerminal>(model: &mut Model<T>, width: u16) {
    let props = crate::ui::realm::components::agent_blocks::agent_blocks_props(
        &model.agent,
        &model.agents,
        model.phase(),
        width,
        &model.theme,
    );
    model.agent_blocks.borrow_mut().desired_height(&props, 10);
}

/// The rows the agent blocks would draw in a `width` x `height` area.
fn agent_viewport_lines<T: MisoTerminal>(
    model: &mut Model<T>,
    width: u16,
    height: u16,
) -> Vec<ratatui::text::Line<'static>> {
    sync_agent_blocks(model, width);
    model.agent_blocks.borrow().lines(height)
}

#[test]
fn agent_render_cache_reused_across_calls_and_invalidated_on_new_snapshot() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    let root = Session::default();
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());

    sync_agent_blocks(&mut model, 80);
    let first = model.agent_blocks.borrow().rendered_for_test(child.id());
    let first = first.expect("a running child is rendered");
    sync_agent_blocks(&mut model, 80);
    let second = model.agent_blocks.borrow().rendered_for_test(child.id());
    assert!(
        Arc::ptr_eq(&first, &second.unwrap()),
        "unchanged content must reuse the render"
    );

    // A new snapshot for the same child must never leave a stale render visible.
    let mut updated = child.clone();
    updated.start_assistant_turn().unwrap();
    updated.append_response_text("distinctive marker text");
    model.publish_child(updated);

    sync_agent_blocks(&mut model, 80);
    let third = model.agent_blocks.borrow().rendered_for_test(child.id());
    assert!(!Arc::ptr_eq(&first, &third.unwrap()));
    let lines = agent_viewport_lines(&mut model, 80, 10);
    assert!(
        lines
            .iter()
            .any(|line| line.to_string().contains("distinctive marker text")),
        "the render after invalidation must reflect the updated session"
    );
}

#[test]
fn opening_and_closing_the_inspector_keeps_the_agent_blocks_projection() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    harness.root(root.clone());
    let mut child = viewport_child(&root, "general");
    child
        .turns_mut_for_test()
        .push(assistant_turn("first turn", TurnStatus::Finalized));
    harness.model.publish_child(child.clone());
    let model = &mut harness.model;
    sync_agent_blocks(model, 80);
    let before = model
        .agent_blocks
        .borrow()
        .rendered_for_test(child.id())
        .unwrap();

    // The inspector projects the child at full width, with the banner.
    harness.inspect_first_agent();
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);
    harness.frame();
    let model = &mut harness.model;

    let mut updated = child.clone();
    updated
        .turns_mut_for_test()
        .push(assistant_turn("second turn", TurnStatus::Streaming));
    model.publish_child(updated);
    sync_agent_blocks(model, 80);
    let after = model
        .agent_blocks
        .borrow()
        .rendered_for_test(child.id())
        .unwrap();
    assert!(!Arc::ptr_eq(&before, &after));
    assert!(
        Arc::ptr_eq(&before.segments()[0], &after.segments()[0]),
        "the unchanged turn's viewport segment must survive the inspector"
    );
}

#[test]
fn agent_visibility_badges_and_completion_follow_events_without_runtime_commands() {
    use crate::agent::types::RunOutcome;
    use ratatui::style::{Color, Modifier};
    use tuirealm::event::Key;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(UiTheme::default())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();
    let mut root = Session::new();
    // A streaming root prevents the compact result from entering scrollback yet.
    root.turns_mut_for_test()
        .push(assistant_turn("Root still working", TurnStatus::Streaming));
    model.publish(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child.turns_mut_for_test().push(assistant_turn(
        "Old line\nFirst finding\nSecond finding\nFinal finding",
        TurnStatus::Streaming,
    ));
    model.publish_child(child.clone());
    model.draw();
    let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    let dot = screen
        .content()
        .iter()
        .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
        .unwrap();
    assert_eq!(dot.fg, Color::Magenta);
    assert!(dot.modifier.contains(Modifier::BOLD));
    let badge = screen
        .content()
        .iter()
        .find(|cell| cell.bg == Color::Magenta)
        .unwrap()
        .style();
    clock.advance(Duration::from_millis(500));
    model.draw();
    assert!(
        model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .iter()
            .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
            .unwrap()
            .modifier
            .contains(Modifier::DIM)
    );
    model.open_config(ConfigTab::Agents);
    model.draw();
    assert!(
        model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .iter()
            .filter(|cell| cell.bg == Color::Magenta)
            .count()
            >= " Reviewer ".len()
    );
    let listed = frame_text(&mut model);
    assert_eq!(
        listed
            .lines()
            .filter(|row| row.contains("Reviewer"))
            .count(),
        1,
        "the Agents tab must list the one Reviewer row:\n{listed}"
    );
    send_focused_key(&mut model, Key::Char(' '));
    let toggled: Vec<String> = frame_text(&mut model).lines().map(String::from).collect();
    assert!(
        toggled
            .iter()
            .any(|row| row.contains("Reviewer") && row.contains("hidden")),
        "Space must toggle the selected Reviewer row to hidden:\n{toggled:?}"
    );
    assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
    send_focused_key(&mut model, Key::Enter);
    model.draw();
    assert!(
        model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .iter()
            .any(|cell| cell.bg == badge.bg.unwrap())
    );
    send_focused_key(&mut model, Key::Esc);
    assert!(rx.try_recv().is_err());
    // Hidden children still produce durable compact results.
    child
        .settle_delegation(RunOutcome::Completed {
            response: "Old line\nFirst finding\nSecond finding\nFinal finding".into(),
        })
        .unwrap();
    root.import_child_result(&child);
    root.test_select_child_results(true);
    root.test_accept_child_results();
    // Root attribution wins even before a terminal child snapshot arrives.
    model.publish(root.clone());
    // Un-hide the child (through the same picker toggle used to hide it
    // above) so the emptiness check below is provably about delivered
    // attribution, not merely about the child still being hidden.
    model.open_config(ConfigTab::Agents);
    send_focused_key(&mut model, Key::Char(' '));
    model.close_config();
    assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
    model.draw();
    assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    if let Turn::Assistant(turn) = &mut root.turns_mut_for_test()[0] {
        turn.set_status_for_test(AssistantTurnStatus::Finalized {
            ended_at: chrono::Utc::now(),
        });
    }
    model.publish(root.clone());
    let history = model.terminal.as_ref().unwrap().inserted.clone();
    let lines: Vec<_> = history.iter().flatten().collect();
    let text = lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches("Reviewer").count(), 1);
    assert!(text.contains("completed"));
    assert!(!text.contains("Old line"));
    assert!(text.contains("First finding"));
    let header = lines
        .iter()
        .find(|line| line.to_string().contains("Reviewer"))
        .unwrap();
    assert_eq!(header.spans[0].style.fg, Some(Color::Green));
    assert_eq!(header.spans[1].style.bg, badge.bg);
    assert_eq!(header.spans[1].style.fg, badge.fg);
    // Repeated delivery, theme changes and resize cannot recommit a compact block.
    model.publish(root);
    model.terminal.as_mut().unwrap().width = 20;
    model.apply_theme("catppuccin");
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().inserted, history);
}

#[test]
fn terminal_agent_outcome_remains_readable_with_long_labels_in_view_and_history() {
    use crate::agent::types::RunOutcome;
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        widgets::{Paragraph, Widget},
    };
    use tuirealm::event::Key;
    for width in [80, 24, 17, 9] {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                width,
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        let mut root = Session::new();
        model.publish(root.clone());
        let mut child = viewport_child_labeled(
            &root,
            "検証ReviewerWithALongName",
            None,
            "検証 Authentication and session expiry handling ".repeat(5),
        );
        model.publish_child(child.clone());
        child
            .settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
            .unwrap();
        model.publish_child(child.clone());
        let full_badge_background = agent_viewport_lines(&mut model, 120, 10)[0].spans[1]
            .style
            .bg
            .unwrap();
        model.draw();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        assert!(
            (0..screen.area.height).any(|row| buffer_row_string(screen, row).contains("completed")),
            "viewport width {width}"
        );
        if width >= 17 {
            assert!(
                screen
                    .content()
                    .iter()
                    .any(|cell| cell.bg == full_badge_background)
            );
        }
        model.open_config(ConfigTab::Agents);
        send_focused_key(&mut model, Key::Enter);
        model.draw();
        assert!(
            buffer_row_string(model.terminal.as_ref().unwrap().buffer.as_ref().unwrap(), 0)
                .contains("completed"),
            "inspector width {width}"
        );
        send_focused_key(&mut model, Key::Esc);
        root.import_child_result(&child);
        root.test_select_child_results(true);
        root.test_accept_child_results();
        model.publish(root);
        let lines: Vec<_> = model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .cloned()
            .collect();
        assert!(lines[0].width() <= usize::from(width));
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, lines.len() as u16));
        Paragraph::new(lines).render(buffer.area, &mut buffer);
        assert!(
            buffer_row_string(&buffer, 0).contains("completed"),
            "history width {width}"
        );
    }
}

#[test]
fn terminal_child_waits_for_durable_result_and_recovered_children_stay_out_of_viewport() {
    use crate::agent::types::RunOutcome;
    for (outcome, label, color) in [
        (
            RunOutcome::Completed {
                response: "done".into(),
            },
            "completed",
            UiTheme::default().badge_ok.fg,
        ),
        (
            RunOutcome::Failed {
                error: "failed provider".into(),
                incomplete_response: "partial".into(),
            },
            "failed",
            UiTheme::default().badge_bad.fg,
        ),
        (
            RunOutcome::Cancelled {
                incomplete_response: "partial".into(),
            },
            "canceled",
            UiTheme::default().muted.fg,
        ),
        (
            RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            },
            "interrupted",
            UiTheme::default().muted.fg,
        ),
    ] {
        let mut model = Model::new_test(
            ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        let mut root = Session::new();
        model.publish(root.clone());
        let mut child = viewport_child(&root, "Reviewer");
        let unsettled = child.clone();
        model.publish_child(child.clone());
        child.settle_delegation(outcome).unwrap();
        model.publish_child(child.clone());
        let pending = agent_viewport_lines(&mut model, 80, 10);
        assert!(pending[0].to_string().contains(label));
        assert_eq!(pending[0].spans[0].style.fg, color);
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
        root.import_child_result(&child);
        root.test_select_child_results(true);
        root.test_accept_child_results();
        model.publish(root.clone());
        assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
        let stale = unsettled;
        model.publish_child(stale);
        model.publish_child(child.clone());
        let mut compacted = root.clone();
        compacted.turns_mut_for_test().clear();
        model.publish(compacted);
        // With the durable `DelegatedResult` turn now gone, the viewport
        // would show this child again (`pending && !delivered`, see
        // `agent_viewport_lines`) unless the durable-arrival step above
        // actually cleared its "waiting for attribution" bookkeeping rather
        // than leaving it stuck pending forever. This assertion is the
        // observable proof of that, not just of `delivered`.
        assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
        // A fresh UI receives persisted terminal snapshots, without showing them as live.
        let mut recovered = Model::new_test(
            ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        recovered.publish(root.clone());
        recovered.publish_child(child);
        assert!(agent_viewport_lines(&mut recovered, 80, 10).is_empty());
    }
}

#[test]
fn viewport_shrinks_tails_before_headers_and_protects_controls_on_small_screens() {
    let mut model =
        Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()))
            .unwrap();
    let root = Session::new();
    model.publish(root.clone());
    for name in ["First", "Second", "Third"] {
        let mut child = viewport_child(&root, name);
        child
            .turns_mut_for_test()
            .push(assistant_turn("one\ntwo\nthree", TurnStatus::Streaming));
        model.publish_child(child);
    }
    let full = agent_viewport_lines(&mut model, 80, 12);
    assert_eq!(full.len(), 12);
    let short = agent_viewport_lines(&mut model, 80, 6);
    assert_eq!(short.len(), 6);
    assert_eq!(
        short
            .iter()
            .filter(|line| line.to_string().contains("⏺"))
            .count(),
        3
    );
    assert_eq!(
        short
            .iter()
            .filter(|line| line.to_string().trim() == "three")
            .count(),
        3
    );
    let tiny = agent_viewport_lines(&mut model, 80, 2);
    assert_eq!(tiny.len(), 2);
    assert_eq!(tiny[0], full[0]);
    assert!(tiny[1].to_string().contains("+2 more agents"));
    for height in 1..=24 {
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        let metrics = model.todo_layout_metrics(80, height, 0);
        assert!(
            metrics.agents_height
                <= height.saturating_sub(metrics.composer_height + metrics.status_height) / 2
        );
        model.draw();
        assert!(model.terminal.as_ref().unwrap().last_height <= height);
    }
}

#[test]
fn running_agent_is_visible_and_pulses_while_root_idle() {
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(UiTheme::default())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    let root = Session::new();
    model.publish(root.clone());
    let mut child = Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "Reviewer".into(),
            None,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            "Reviewing Authentication".into(),
        ),
    );
    child.turns_mut_for_test().push(assistant_turn(
        "Old line\nRead auth.rs\nRead session.rs\nChecking expiry",
        TurnStatus::Streaming,
    ));
    model.publish_child(child.clone());
    model.draw();
    let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    let text: String = screen.content().iter().map(|cell| cell.symbol()).collect();
    assert!(text.contains("Reviewer"));
    assert!(text.contains("Checking expiry"));
    assert!(!text.contains("Old line"));
    assert!(!text.contains("Assignment banner"));
    let before = model.phase();
    clock.advance(Duration::from_millis(250));
    model.draw();
    clock.advance(Duration::from_millis(250));
    model.draw();
    assert_eq!(model.phase(), before + 2);
    assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    let automatic = agent_viewport_lines(&mut model, 80, 10)[0].spans[1]
        .style
        .bg;
    model.apply_theme("catppuccin");
    let themed = agent_viewport_lines(&mut model, 80, 10)[0].spans[1]
        .style
        .bg;
    assert_ne!(automatic, themed);
    // A fresh model renders the same definition with the same theme color.
    let mut restarted = Model::new_test(
        ModelOpts::test(crate::ui::theme::resolve("catppuccin"))
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    restarted.publish(root.clone());
    restarted.publish_child(child);
    assert_eq!(
        agent_viewport_lines(&mut restarted, 80, 10)[0].spans[1]
            .style
            .bg,
        themed
    );
}

#[test]
fn child_inspector_navigation_preserves_root_and_commits_once() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Child assignment".into(),
            },
            "Inspect".into(),
        ),
    );
    child
        .turns_mut_for_test()
        .push(assistant_turn("Child only", TurnStatus::Finalized));
    let child_id = harness.child(root_id, child);

    harness.key(Key::Down);
    let picker_frame = harness.frame();
    assert!(
        picker_frame.contains("Inspect") && picker_frame.contains("Enter inspect"),
        "Down must open the Agents tab listing the child:\n{picker_frame}"
    );
    harness.key(Key::Enter);
    let inspecting = harness.frame();
    assert!(inspecting.contains("Child only"));
    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    assert!(harness.commands().is_empty());

    root.turns_mut_for_test()
        .push(assistant_turn("Root accumulated", TurnStatus::Finalized));
    harness.root(root);
    harness.frame();
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());

    harness.key_with_modifiers(Key::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child_id,
            command: Box::new(Command::Cancel)
        }]
    );

    harness.key(Key::Esc);
    harness.key(Key::Esc);
    harness.frame();
    let after_close = harness.frame();
    let history = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(history.matches("Root accumulated").count(), 1);
    assert!(!history.contains("Child"));
    assert!(!after_close.contains("Ctrl-C stop viewed agent"));
    assert_eq!(
        harness
            .model
            .terminal
            .as_ref()
            .unwrap()
            .inspection_transitions,
        [true, false]
    );
}

#[test]
fn attributed_child_snapshot_never_replaces_root() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "general");
    harness.child(root_id, child);

    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    // The child's own session must be retained and rendered, not merged into
    // (or dropped in favor of) the root.
    let frame = harness.frame();
    assert!(frame.contains("Reviewing Authentication"), "{frame}");
}

#[test]
fn attributed_progress_and_errors_are_isolated_and_stale_events_ignored() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let item = uuid::Uuid::new_v4();
    let mut child = viewport_child(&root, "general");
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item),
        )],
    ));
    let child_id = harness.child(root_id, child.clone());

    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    harness.update_child(child_id, |child| {
        child
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            ));
    });
    let with_error = harness.frame();
    assert!(with_error.contains("child failed"), "{with_error}");
    assert_eq!(harness.model.turn_summary(), TurnSummary::Idle);

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "child only".into(),
                data: None,
            },
        );
    });
    let with_progress = harness.frame();
    assert!(with_progress.contains("child only"), "{with_progress}");

    // A brand-new root session starts with no children.
    harness.root(Session::default());
    let before_reopen = harness.frame();
    harness.open_agents_tab();
    assert_eq!(
        harness.frame(),
        before_reopen,
        "no children must remain after the root changed, so opening the agent picker is a no-op"
    );
}

#[test]
fn child_errors_clear_on_next_advancing_snapshot_for_that_child() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "general");
    let child_id = harness.child(root_id, child.clone());

    harness.open_agents_tab();
    harness.key(Key::Enter);
    harness.update_child(child_id, |child| {
        child
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            ));
    });
    let with_error = harness.frame();
    assert!(with_error.contains("child failed"), "{with_error}");

    // The next version of the SAME child that no longer reports the error clears it rather
    // than leaving it around indefinitely.
    harness.model.publish_child(child);
    let after_snapshot = harness.frame();
    assert!(!after_snapshot.contains("child failed"), "{after_snapshot}");
}

#[test]
fn agents_sort_by_launch_order_not_uuid() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    // Fixed, deliberately-unsorted ids rather than `Uuid::new_v4()`: random
    // ids only caught a uuid-order regression when they happened not to
    // already be sorted, which is a ~23/24 chance with 4 draws — the other
    // ~1/24 of runs the "must not already be UUID-sorted" sanity check below
    // itself failed regardless of the code under test (miso-c3o). These four
    // are fixed and, by construction, never in launch order when sorted by
    // value.
    let ids = [
        uuid::Uuid::from_u128(0x40),
        uuid::Uuid::from_u128(0x10),
        uuid::Uuid::from_u128(0x30),
        uuid::Uuid::from_u128(0x20),
    ];
    let names = ["Agent-D", "Agent-A", "Agent-C", "Agent-B"];
    let mut children = Vec::new();
    for (id, name) in ids.into_iter().zip(names) {
        let mut child = viewport_child(&root, name);
        child.set_id_for_test(id);
        harness.child(root_id, child.clone());
        children.push(child);
    }
    // Sanity: launch order isn't UUID order, so a badge sorted by uuid
    // (instead of launch order) wouldn't coincidentally match either.
    let mut by_uuid = children.clone();
    by_uuid.sort_by_key(Session::id);
    assert_ne!(
        by_uuid.iter().map(Session::id).collect::<Vec<_>>(),
        children.iter().map(Session::id).collect::<Vec<_>>(),
        "test fixture must not already be UUID-sorted"
    );

    harness.open_agents_tab();
    let rows: Vec<String> = harness.frame().lines().map(String::from).collect();
    let positions: Vec<_> = names
        .iter()
        .map(|name| {
            rows.iter()
                .position(|row| row.contains(name))
                .unwrap_or_else(|| panic!("{name} row visible on the Agents tab:\n{rows:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "the Agents tab must list agents in launch order, not uuid order:\n{rows:?}"
    );
}

#[test]
fn down_in_an_empty_composer_without_children_does_not_open_the_agents_tab() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(Session::default());
    let before = frame_text(&mut model);

    model.update(UiMsg::HistoryNewer {
        agents_shortcut: true,
    });

    assert!(!model.config_open());
    assert_eq!(
        frame_text(&mut model),
        before,
        "Down with no children must be a no-op"
    );
}

#[test]
fn slash_agents_opens_the_panel_on_the_agents_tab() {
    use crate::ui::realm::components::config::ConfigTab;
    let mut harness = harness_with_a_child();

    harness.open_config_with("/agents", ConfigTab::Agents);

    assert_eq!(harness.focus(), Some(Id::Config));
    let frame = harness.frame();
    assert!(
        frame.contains("Reviewer") && frame.contains("running ·"),
        "{frame}"
    );
}

#[test]
fn enter_inspects_the_selected_agent_and_esc_returns_to_the_agents_tab() {
    use tuirealm::event::Key;
    let mut harness = harness_with_a_child();
    harness.open_agents_tab();

    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    harness.key(Key::Esc);
    assert_eq!(harness.focus(), Some(Id::Config));
    assert!(harness.frame().contains("running ·"));
}

#[test]
fn space_on_the_agents_tab_hides_and_shows_the_selected_agent() {
    use tuirealm::event::Key;
    let mut harness = harness_with_a_child();
    harness.open_agents_tab();
    assert!(harness.frame().contains("running · visible"));

    harness.key(Key::Char(' '));
    assert!(harness.frame().contains("running · hidden"));

    harness.key(Key::Char(' '));
    assert!(harness.frame().contains("running · visible"));
}

#[test]
fn the_agents_tab_without_children_shows_a_no_agents_row() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());

    harness.open_agents_tab();

    assert!(harness.frame().contains("No agents"));
}

#[test]
fn attributed_approvals_queue_route_and_restore_focus() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let other_item = uuid::Uuid::new_v4();
    let first = harness.waiting_child(vec![simple_call(item, "test")]);
    let second = harness.waiting_child(vec![simple_call(other_item, "test")]);

    let frame = harness.frame();
    assert!(frame.contains("Approve · Reviewing"), "{frame}");

    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: first,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Approve { note: None },
            })
        }]
    );
    // The decision takes effect on its own: there is no confirm step. The first session keeps
    // its place at the head while its decision is on its way, so the next owner waits.
    let frame = harness.frame();
    assert!(frame.contains("1 of 2"), "{frame}");
    harness.clear_waiting(first);
    let frame = harness.frame();
    assert!(frame.contains("Approve · Reviewing"), "{frame}");
    assert!(!frame.contains("1 of"), "{frame}");

    // Esc/Ctrl-C on a queued child's approval denies its waiting calls rather
    // than cancelling the child outright.
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: second,
            command: Box::new(Command::ToolApproval {
                tool_item_id: other_item,
                decision: Decision::Deny { note: None },
            })
        }]
    );
    harness.clear_waiting(second);
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn interrupt_on_child_approval_while_viewing_root_denies_all_without_cancelling() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![
        simple_call(first, "first"),
        simple_call(second, "second"),
    ]);
    let displaying_child = harness.frame();
    assert!(
        displaying_child.contains("Approve · Reviewing"),
        "{displaying_child}"
    );

    // Ctrl-C and Esc both dispatch UiMsg::Interrupt (approval.rs); the source is irrelevant here.
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));

    let commands = harness.commands();
    assert_eq!(
        commands.len(),
        2,
        "no Cancel or extra command sent: {commands:?}"
    );
    let mut denied = [false; 2];
    for command in commands {
        match command {
            Command::SessionCommand {
                session_id,
                command,
            } => {
                assert_eq!(
                    session_id, child,
                    "denial must target the child, not cancel it"
                );
                match *command {
                    Command::ToolApproval {
                        tool_item_id,
                        decision,
                    } => {
                        assert_eq!(decision, Decision::Deny { note: None });
                        if tool_item_id == first {
                            denied[0] = true;
                        } else if tool_item_id == second {
                            denied[1] = true;
                        } else {
                            panic!("unexpected tool_item_id");
                        }
                    }
                    other => panic!("expected a denial, got {other:?}"),
                }
            }
            other => panic!("expected a scoped denial, got {other:?}"),
        }
    }
    assert_eq!(denied, [true, true]);
    // Both denials are in flight: the prompt waits for the child's snapshot to reflect them
    // and is not cleared as it would be on Cancel.
    harness.clear_waiting(child);
    assert!(!harness.frame().contains("Tool approval"));
}

#[test]
fn a_child_error_offers_the_rejected_decision_again() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);

    // The decision is sent, so the call shows as sent until a snapshot reflects it.
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting for the agent"));

    // The child rejects it (for example it could not save): the call still waits, so it returns.
    harness.update_child(child, |session| {
        let session_id = session.id();
        session.live_mut().fail_prompt(
            crate::agent::types::PromptKey {
                session_id,
                tool_item_id: item,
            },
            PromptFailure::Decision(crate::agent::protocol::DecisionRejection::NotWaiting),
        );
    });
    let offered_again = harness.frame();
    assert!(offered_again.contains("Approve"), "{offered_again}");
    assert!(offered_again.contains("child call"), "{offered_again}");
    assert!(!offered_again.contains("Sent; waiting"), "{offered_again}");
}

#[test]
fn a_root_rejection_offers_the_call_again() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    harness.reject(root, item, DecisionRejection::NotWaiting);

    let frame = harness.frame();
    assert!(frame.contains("root call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
}

#[test]
fn a_rejected_decision_reopens_the_prompt_exactly_once_across_many_frames() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();
    harness.reject(root, item, DecisionRejection::NotWaiting);
    assert!(!harness.frame().contains("Sent; waiting"));

    // The user decides again; the old entry is still published, but it is not applied again.
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    assert_eq!(harness.commands().len(), 1);
    for _ in 0..5 {
        publish_unrelated_change(&mut harness.model);
        let frame = harness.frame();
        assert!(frame.contains("Sent; waiting"), "{frame}");
    }

    // A second rejection is a new entry and reopens the prompt once more.
    harness.reject(root, item, DecisionRejection::NotWaiting);
    assert!(!harness.frame().contains("Sent; waiting"));
}

#[test]
fn a_childs_refused_decision_reopens_its_prompt() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();
    assert!(harness.frame().contains("Sent; waiting for the agent"));

    // The root could not deliver it: its refusal is published under the child's session id.
    harness.reject(child, item, DecisionRejection::NotWaiting);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
}

#[test]
fn root_approval_queues_behind_a_displayed_child_without_misrouting() {
    let mut harness = UiHarness::new();
    let root_id = harness.root(Session::default());
    let child_item = uuid::Uuid::new_v4();
    let root_item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(child_item, "child call")]);
    let displaying_child = harness.frame();
    assert!(
        displaying_child.contains("Approve · Reviewing"),
        "{displaying_child}"
    );

    // The root's own call starts waiting while the child's prompt is displayed.
    harness.waiting(root_id, vec![simple_call(root_item, "root call")]);

    // The child's prompt must still be the one displayed and targeted: the
    // root's arrival must not silently retarget decisions to the child, nor
    // overwrite the display while still routing to the child's session.
    let still_displaying_child = harness.frame();
    assert!(
        still_displaying_child.contains("Approve · Reviewing"),
        "{still_displaying_child}"
    );
    assert!(still_displaying_child.contains("child call"));
    assert!(!still_displaying_child.contains("root call"));

    harness.send(UiMsg::Decide(child_item, Decision::Approve { note: None }));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: child_item,
                decision: Decision::Approve { note: None },
            })
        }]
    );

    // Once the child's call is decided, the root's queued prompt becomes current.
    harness.clear_waiting(child);
    let displaying_root = harness.frame();
    assert!(
        displaying_root.contains("Approve") && !displaying_root.contains("Approve ·"),
        "{displaying_root}"
    );
    assert!(displaying_root.contains("root call"), "{displaying_root}");
}

/// A frame is drawn so the selected call is on screen, which is when the surface accepts a
/// decision key.
#[test]
fn two_keys_handled_in_one_batch_decide_only_one_call() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(
        root,
        vec![
            simple_call(uuid::Uuid::new_v4(), "first root call"),
            simple_call(uuid::Uuid::new_v4(), "second root call"),
        ],
    );
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let shown = harness.frame();
    assert!(shown.contains("Approve"), "{shown}");

    // Two keystrokes queued in the same tick are handled before the next frame: the second
    // must not reach a call that was never drawn, whoever owns it.
    harness.key(tuirealm::event::Key::Enter);
    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn a_second_enter_a_frame_after_the_first_decides_nothing_until_the_dwell_passes() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    harness.waiting(
        root,
        vec![
            simple_call(first, "first root call"),
            simple_call(second, "second root call"),
        ],
    );
    harness.frame();
    clock.advance(Duration::from_millis(300));

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);

    // The real loop draws between events, so the second call is on screen for one frame...
    harness.frame();
    clock.advance(Duration::from_millis(16));
    // ...which is not long enough to have read it.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);

    clock.advance(Duration::from_millis(300));
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn the_poll_takes_one_event_per_tick_whether_or_not_a_prompt_is_on_screen() {
    assert_eq!(
        Model::<RealmTerminal>::POLL_STRATEGY,
        PollStrategy::BlockCollectUpTo(1)
    );
}

#[test]
fn an_inspector_whose_child_is_gone_derives_to_the_config_panel() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::new());
    let child = harness.child(root, viewport_child(&Session::new(), "Reviewer"));
    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    assert_eq!(
        harness.model.screen().base,
        crate::ui::store::screen::Base::Inspector(child)
    );

    // The root no longer lists the child.
    harness
        .model
        .update_published(|session| session.live_mut().reset_for_new_session());

    // The Agents tab it was opened from is still mounted underneath.
    assert_eq!(
        harness.model.screen().base,
        crate::ui::store::screen::Base::Config
    );
    assert_eq!(harness.focus(), Some(Id::Config));
    assert!(
        !harness.frame().contains("Ctrl-C stop viewed agent"),
        "the inspector is not drawn"
    );
}

#[test]
fn a_question_over_an_open_config_panel_is_one_screen() {
    use crate::ui::store::screen::{Base, Keys, PromptKind};
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_config();

    present_question(&mut harness.model);

    let screen = harness.model.screen();
    assert_eq!(screen.base, Base::Config);
    assert_eq!(
        screen.prompt.map(|band| band.kind),
        Some(PromptKind::Question)
    );
    assert_eq!(screen.keys, Keys::Prompt(PromptKind::Question));
    assert_eq!(harness.focus(), Some(Id::Question));
    let frame = harness.frame();
    assert!(frame.contains("── Question "), "{frame}");
}

#[test]
fn keys_batched_behind_a_closing_permissions_key_follow_it_into_the_composer() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_config();
    assert_eq!(harness.focus(), Some(Id::Config));

    // One event per tick: the Esc closes the panel and the keys behind it follow the keyboard.
    for code in [Key::Esc, Key::Char('d'), Key::Char('x')] {
        harness.key_with_modifiers(code, KeyModifiers::NONE);
    }

    assert!(!harness.model.config_open());
    assert_eq!(harness.model.composer_text(), "dx");
    assert_eq!(
        harness.commands(),
        vec![],
        "no rule is removed by keys that arrive after the panel closed"
    );
}

#[test]
fn a_permissions_key_that_sends_no_message_still_shows_on_screen() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *", "cargo *"]));
    harness.open_config();
    harness.model.draw();
    let before = harness.last_frame();

    harness.key(Key::Down);
    harness.model.draw();

    assert_ne!(
        harness.last_frame(),
        before,
        "the selection moved on screen"
    );
}

#[test]
fn a_permissions_message_after_the_panel_closed_is_dropped() {
    let mut harness = UiHarness::new();
    harness.root(session_with_rules(&["make *"]));
    harness.open_config();
    harness.key(tuirealm::event::Key::Esc);
    assert!(!harness.model.config_open());

    harness
        .model
        .process_realm_messages(vec![UiMsg::ConfigClose]);

    assert_eq!(harness.model.composer_text(), "");
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(harness.commands(), vec![]);
}

/// Thirty Session rules, `rule00` to `rule29`, with the selection moved to `rule29`.
fn permissions_at_the_last_of_thirty_rules() -> UiHarness {
    let mut harness = UiHarness::new();
    let rules: Vec<_> = (0..30).map(|n| format!("rule{n:02}")).collect();
    let rules: Vec<_> = rules.iter().map(String::as_str).collect();
    harness.root(session_with_rules(&rules));
    harness.open_config();
    for _ in 0..29 {
        harness.key(tuirealm::event::Key::Down);
    }
    harness
}

fn resize_terminal_height(harness: &mut UiHarness, height: u16) {
    harness.model.terminal.as_mut().unwrap().screen_height = Some(height);
}

#[test]
fn the_selected_permission_row_stays_visible_after_a_resize() {
    let mut harness = permissions_at_the_last_of_thirty_rules();
    assert!(harness.frame().contains("> rule29"));

    resize_terminal_height(&mut harness, 12);
    let frame = harness.frame();
    assert!(frame.contains("> rule29"), "{frame}");

    resize_terminal_height(&mut harness, 40);
    let frame = harness.frame();
    assert!(frame.contains("> rule29"), "{frame}");

    // Back up to the first rule at the smaller size: the view follows the selection upwards.
    resize_terminal_height(&mut harness, 12);
    for _ in 0..29 {
        harness.key(tuirealm::event::Key::Up);
    }
    let frame = harness.frame();
    assert!(frame.contains("> rule00"), "{frame}");
}

#[test]
fn a_redraw_does_not_reset_the_permissions_scroll() {
    let first_visible = |frame: &str| {
        frame
            .lines()
            .find_map(|row| row.find("rule").map(|at| row[at..at + 6].to_string()))
            .unwrap()
    };
    let mut harness = permissions_at_the_last_of_thirty_rules();
    let at_the_end = harness.frame();
    let top = first_visible(&at_the_end);
    assert_ne!(top, "rule00", "{at_the_end}");

    // Moving the selection up inside the window leaves the window where it is, however many
    // frames are drawn.
    for _ in 0..3 {
        harness.key(tuirealm::event::Key::Up);
    }
    for _ in 0..3 {
        let frame = harness.frame();
        assert!(frame.contains("> rule26"), "{frame}");
        assert_eq!(first_visible(&frame), top, "{frame}");
    }
}

#[test]
fn shrinking_then_growing_the_session_rules_does_not_move_the_permission_selection_back() {
    let mut harness = permissions_at_the_last_of_thirty_rules();
    let root = harness.root.unwrap();
    assert!(harness.frame().contains("> rule29"));

    let mut shrunk = session_with_rules(&["rule00", "rule01"]);
    shrunk.set_id_for_test(root);
    harness.model.publish(shrunk);
    let frame = harness.frame();
    assert!(frame.contains("> rule01"), "{frame}");

    let rules: Vec<_> = (0..30).map(|n| format!("rule{n:02}")).collect();
    let rules: Vec<_> = rules.iter().map(String::as_str).collect();
    let mut grown = session_with_rules(&rules);
    grown.set_id_for_test(root);
    harness.model.publish(grown);
    let frame = harness.frame();
    assert!(frame.contains("> rule01"), "{frame}");
    assert!(!frame.contains("> rule29"), "{frame}");
}

#[test]
fn control_modified_decision_keys_send_no_command() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, proposing_batch(item, &["cargo publish *"]));
    let shown = harness.frame();
    assert!(shown.contains("Approve"), "{shown}");

    for key in ['a', 'd', 'r', '1', '2'] {
        harness.key_with_modifiers(
            tuirealm::event::Key::Char(key),
            tuirealm::event::KeyModifiers::CONTROL,
        );
    }

    assert_eq!(harness.commands(), vec![]);
}

#[test]
fn a_prompt_arriving_mid_draft_takes_the_keys_and_sends_no_composer_text() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('x'));

    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "late call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.key(tuirealm::event::Key::Char('a'));
    harness.key(tuirealm::event::Key::Char('d'));
    harness.key(tuirealm::event::Key::Enter);

    assert_eq!(harness.model.composer_text(), "x");
    assert_eq!(harness.commands(), vec![]);
}

fn proposing_batch_for(command: &str) -> Vec<Item> {
    vec![awaiting_item(
        uuid::Uuid::new_v4(),
        "Run shell command",
        serde_json::json!({
            "command": command,
            "timeout_ms": 1000,
            "workspace_root": "/workspace",
            "shell": "/bin/sh",
        }),
        Some(crate::tool::ShellApproval {
            command: command.into(),
            offer: Vec::new(),
        }),
    )]
}

fn proposing_batch(item: uuid::Uuid, propose: &[&str]) -> Vec<Item> {
    vec![awaiting_item(
        item,
        "Run shell command",
        serde_json::json!({
            "command": "cargo publish --dry-run",
            "timeout_ms": 1000,
            "workspace_root": "/workspace",
            "shell": "/bin/sh",
        }),
        Some(crate::tool::ShellApproval {
            command: "cargo publish --dry-run".into(),
            offer: propose.iter().map(|text| permission_rule(text)).collect(),
        }),
    )]
}

#[test]
fn remember_on_a_child_approval_is_one_command_scoped_to_the_child() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(proposing_batch(item, &["cargo publish *"]));

    let frame = harness.frame();
    // The rule wraps at the panel width, so look for its tail.
    assert!(frame.contains("publish *"), "{frame}");
    assert!(frame.contains("2. Run and always allow"), "{frame}");

    // Real key presses, routed to the focused prompt.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    // The rules are not in the command: the agent reads the call's own offer, and no separate
    // AddSessionShellRules is sent.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Remember { note: None },
            }),
        }]
    );
}

#[test]
fn rejected_command_approval_offers_no_remember() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let root = harness.root.unwrap();
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, proposing_batch(item, &[]));

    let frame = harness.frame();
    assert!(!frame.contains("always allow"), "{frame}");
    // With no rules offered, the second option is Deny, not a remembered approval.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    let [Command::SessionCommand { command, .. }] = sent.as_slice() else {
        panic!("expected one command, got {sent:?}");
    };
    assert_eq!(
        **command,
        Command::ToolApproval {
            tool_item_id: item,
            decision: Decision::Deny { note: None },
        }
    );
}

fn permission_rule(text: &str) -> crate::agent::shell_permissions::PermissionRule {
    crate::agent::shell_permissions::PermissionRule::try_from(text.to_owned()).unwrap()
}

fn session_with_rules(rules: &[&str]) -> Session {
    let mut session = Session::default();
    let rules: Vec<_> = rules.iter().map(|text| permission_rule(text)).collect();
    session.add_shell_rules(&rules).unwrap();
    session
}

fn harness_with_startup_rules() -> UiHarness {
    let mut harness = UiHarness::new();
    harness.model.selection_metadata.permissions = PermissionsOverview {
        defaults: vec![permission_rule("ls *"), permission_rule("pwd")],
        config: vec![permission_rule("cargo test *")],
        config_path: std::path::PathBuf::from("/home/u/.config/miso/miso.toml"),
        read_roots: vec![std::path::PathBuf::from("/home/u/code/other-repo")],
    };
    harness
}

#[test]
fn permissions_command_opens_the_panel_with_startup_sources() {
    let mut harness = harness_with_startup_rules();
    harness.root(session_with_rules(&["make *"]));

    harness.open_config();

    assert!(harness.model.config_open());
    assert_eq!(harness.focus(), Some(Id::Config));
    let frame = harness.frame();
    for shown in [
        "Session rules (editable)",
        "make *",
        "Config rules (read-only, from /home/u/.config/miso/miso.toml)",
        "cargo test *",
        "Default rules (read-only)",
        "ls *",
        "pwd",
    ] {
        assert!(frame.contains(shown), "{shown} missing from\n{frame}");
    }
    assert!(
        harness.commands().is_empty(),
        "opening the panel sends nothing beyond the submission"
    );
}

#[test]
fn panel_refreshes_on_root_snapshot() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(session_with_rules(&["make *"]));
    harness.open_config();
    assert!(harness.frame().contains("make *"));

    // The agent applies a change and reports the root Session again.
    let mut changed = session_with_rules(&["just build"]);
    changed.set_id_for_test(root);
    harness.model.publish(changed);
    let frame = harness.frame();
    assert!(frame.contains("just build"), "{frame}");
    assert!(!frame.contains("make *"), "{frame}");

    // A child's snapshot is not the root's rules and must not touch the panel.
    harness.child(root, session_with_rules(&[]));
    let frame = harness.frame();
    assert!(frame.contains("just build"), "{frame}");
}

#[test]
fn panel_add_and_remove_send_unscoped_root_commands() {
    let mut harness = harness_with_startup_rules();
    harness.root(session_with_rules(&["make *", "just build"]));
    harness.open_config();

    // Remove the second Session rule with real key presses.
    harness.key(tuirealm::event::Key::Down);
    harness.key(tuirealm::event::Key::Char('d'));
    assert_eq!(
        harness.commands(),
        vec![Command::RemoveSessionShellRule(permission_rule(
            "just build"
        ))]
    );

    // Add one: typed text is parsed in the panel, then sent unscoped to the root.
    harness.key(tuirealm::event::Key::Char('a'));
    for ch in "npm run *".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![Command::AddSessionShellRules(vec![permission_rule(
            "npm run *"
        )])]
    );
}

#[test]
fn escape_closes_the_panel_and_returns_focus_to_the_composer() {
    let mut harness = harness_with_startup_rules();
    harness.root(Session::default());
    harness.open_config();
    assert_eq!(harness.focus(), Some(Id::Config));

    harness.key(tuirealm::event::Key::Esc);

    assert!(!harness.model.config_open());
    assert!(!harness.model.app.mounted(&Id::Config));
    assert_eq!(harness.focus(), Some(Id::Composer));
    let frame = harness.frame();
    assert!(!frame.contains("Session rules (editable)"), "{frame}");
}

#[test]
fn an_approval_shows_over_the_permissions_panel_and_takes_its_keyboard() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(Session::default());
    harness.open_config();

    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(frame.contains("Approve"), "{frame}");
    assert!(frame.contains("Session rules (editable)"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");

    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Config));
    assert!(harness.frame().contains("Session rules (editable)"));
}

#[test]
fn a_prompt_arriving_mid_rule_entry_takes_the_keys_and_the_entry_survives() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(Session::default());
    harness.open_config();
    harness.key(tuirealm::event::Key::Char('a'));
    harness.key(tuirealm::event::Key::Char('x'));
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.key(tuirealm::event::Key::Char('z'));
    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Config));

    // The entry is as it was left: "x" plus what is typed now.
    harness.key(tuirealm::event::Key::Char('y'));
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![Command::AddSessionShellRules(vec![permission_rule("xy")])]
    );
}

#[test]
fn a_key_typed_through_over_the_permissions_page_is_dropped_not_given_to_the_rules() {
    let mut harness = harness_with_startup_rules();
    let root = harness.root(session_with_rules(&["make *"]));
    harness.open_config();
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    harness.key_with_modifiers(
        tuirealm::event::Key::Char('o'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    // 'd' removes the selected rule on the permissions page. Here it was meant for neither.
    harness.key(tuirealm::event::Key::Char('d'));

    assert_eq!(harness.commands(), vec![]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert_eq!(harness.model.composer_text(), "");
}

#[test]
fn a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());

    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(root);
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn permissions_panel_is_available_while_streaming() {
    let mut harness = harness_with_startup_rules();
    harness.root(Session::default());
    harness.model.write_turn(TurnSummary::Streaming);
    harness.open_config();
    assert!(harness.model.config_open());
}

#[test]
fn validation_app_mounts_initial_components() {
    let app = Model::<RealmTerminal>::validation_app().unwrap();

    assert!(app.mounted(&Id::Composer));
    assert!(app.mounted(&Id::GlobalEvents));
    assert_eq!(app.focus(), Some(&Id::Composer));
}

#[test]
fn run_restores_terminal_when_initial_view_fails() {
    let terminal = FakeTerminal {
        fail_draw: true,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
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
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.insert_startup_banner_once();
    model.insert_startup_banner_once();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    let inserted = line_texts(&terminal.inserted[0]);
    assert_eq!(inserted[0], "");
    assert!(inserted[1].contains("version: 0.1.0"));
    assert!(
        inserted
            .iter()
            .any(|line| line.contains("run unsandboxed with full OS authority"))
    );
    assert!(inserted[2].contains("provider: openai_oauth"));
    assert!(inserted[4].contains("cwd: ."));
    assert!(inserted[5].contains("theme: default"));
    assert_eq!(inserted.last().cloned(), Some(String::new()));
}

#[test]
fn current_theme_name_tracks_configured_theme() {
    let model = Model::<RealmTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::dracula_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_theme: "dracula".to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap();

    assert_eq!(model.current_theme_name(), "dracula");
}

#[test]
fn apply_theme_updates_current_theme_name() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.apply_theme("solarized");

    assert_eq!(model.current_theme_name(), "solarized");
}

#[test]
fn update_handles_quit() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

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
    assert_no_exception_in_status_bar(&model);

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    model.publish(session);
    assert_no_exception_in_status_bar(&model);

    model.write_turn(TurnSummary::Streaming);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_visible());
    assert_no_exception_in_status_bar(&model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");
    assert!(model.activity_visible());
    assert_no_exception_in_status_bar(&model);
}

#[test]
fn error_text_in_the_activity_row_is_sanitized() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "bo\u{1b}[31mom".to_string(),
            ))
    });

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn activity_row_hides_after_the_next_submit() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");

    model.update(UiMsg::SubmitComposer("again".to_string()));

    assert_eq!(activity_text(&model), "⠋ working...");
    assert!(!activity_text(&model).contains("error"));
}

#[test]
fn activity_text_spins_while_streaming() {
    let clock = FakeClock::new();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_clock(clock.clock()),
    )
    .unwrap();
    model.update(UiMsg::SubmitComposer("hello".to_string()));
    let first = activity_text(&model);

    clock.advance(Duration::from_millis(249));
    model.begin_frame();
    let inside = activity_text(&model);
    clock.advance(Duration::from_millis(1));
    model.begin_frame();
    let second = activity_text(&model);

    assert_eq!(first, "⠋ working...");
    assert_eq!(inside, "⠋ working...");
    assert_eq!(second, "⠙ working...");
}

#[test]
fn model_dispatches_existing_agent_command_protocol() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.send_agent_command(Command::SubmitComposer {
        submission_id: uuid::Uuid::nil(),
        text: "hello".into(),
    });
    model.send_agent_command(Command::Cancel);

    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer {
            submission_id: uuid::Uuid::nil(),
            text: "hello".into(),
        }
    );
    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
}

#[test]
fn observe_agent_updates_model_from_the_published_session() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("", TurnStatus::Streaming));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.publish_unsynced(session.clone());

    model.observe_agent();

    assert_eq!(live_text(&model), "");
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn disconnect_after_submission_failure_keeps_draft_available() {
    let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(command_tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("keep me".into()));
    model.update(UiMsg::SubmitComposer("keep me".into()));
    let Command::SubmitComposer { submission_id, .. } = command_rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("disk full".into()),
    );
    model.disconnect_agent();
    drop(command_rx);
    model.observe_agent();
    assert!(!model.quit);
    assert_eq!(model.composer_text(), "keep me");
    assert_eq!(activity_text(&model), "error: disk full");
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("!".into()));
    assert_eq!(model.composer_text(), "keep me!");
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(model.composer_text(), "");
}

#[test]
fn agent_closed_quits_when_the_agent_is_gone() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.disconnect_agent();

    assert!(model.quit);
}

fn user_turn(text: &str) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        timestamp(),
        &[text],
        UserTurnStatus::Done,
    ))
}

fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
    assistant_turn_with_items(status, vec![Item::Response(ResponseItem::for_test(text))])
}

fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

fn assistant_turn_with_thinking(thinking: &str, response: &str, status: TurnStatus) -> Turn {
    assistant_turn_with_items(
        status,
        vec![
            Item::Reasoning(ReasoningItem::new(thinking, ReasoningItemStatus::Running)),
            Item::Response(ResponseItem::for_test(response)),
        ],
    )
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn todo_session(count: usize) -> Session {
    use crate::agent::todo::{TodoItem, TodoStatus};
    Session::with_todos_for_test(
        (0..count)
            .map(|index| TodoItem {
                content: format!("Task {index:02}: {}", "description ".repeat(10)),
                status: if index == 0 {
                    TodoStatus::InProgress
                } else {
                    TodoStatus::Todo
                },
            })
            .collect(),
    )
}

fn todo_model() -> Model<FakeTerminal> {
    Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            width: 40,
            screen_height: Some(16),
            ..Default::default()
        }),
    )
    .unwrap()
}

#[test]
fn a_draw_after_an_applied_publish_shows_the_new_checklist_with_a_matching_layout() {
    let mut model = todo_model();
    model.publish(Session::default());
    model.draw();
    model.update_published(|session| *session = todo_session(3));

    let rows = rendered_todos(&mut model);

    assert!(
        rows.iter().any(|row| row.contains("Task 00")),
        "the layout leaves room for the new checklist, and it is drawn: {rows:?}"
    );
}

#[test]
fn a_publish_is_applied_by_the_frame_that_draws_so_layout_and_rows_show_the_new_checklist() {
    let mut model = todo_model();
    model.publish(todo_session(3));
    let before = rendered_todos(&mut model);
    assert!(before.iter().any(|row| row.contains("Task 00")));

    // The Agent publishes again; the UI has not observed it until the next frame.
    model.update_published_unsynced(|session| {
        session
            .replace_todos(vec![crate::agent::todo::TodoItem {
                content: "Unapplied".into(),
                status: crate::agent::todo::TodoStatus::Todo,
            }])
            .unwrap();
    });
    assert_eq!(
        model.agent.borrow().select(|session| session.todos().len()),
        Some(3),
        "the pinned root is the one the last frame observed"
    );

    let after = rendered_todos(&mut model);
    assert_ne!(after, before);
    assert!(after.iter().any(|row| row.contains("Unapplied")));
}

#[test]
fn todo_identical_replacement_resets_scroll_once() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    model.update(UiMsg::ToggleTodos);
    let top_of_full = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let scrolled = rendered_todos(&mut model);
    assert_ne!(
        scrolled, top_of_full,
        "PageDown must move away from the top"
    );

    let (id, snapshot) = start_identical_todo_replacement(&mut session);
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        scrolled,
        "a snapshot while the todo tool is still running must not reset scroll"
    );

    settle_todo_replacement(&mut session, id, snapshot);
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        top_of_full,
        "settling the (even identical) todo replacement must reset scroll once, while staying expanded"
    );

    model.update(UiMsg::PageTodos(true));
    let scrolled_again = rendered_todos(&mut model);
    session.append_response_text("continuation");
    model.publish(session);
    assert_eq!(
        rendered_todos(&mut model),
        scrolled_again,
        "an ordinary continuation update must not reset scroll"
    );
}

/// Starts a todo-tool call whose snapshot equals the current todos: an identical replacement.
fn start_identical_todo_replacement(
    session: &mut Session,
) -> (crate::agent::types::ItemId, serde_json::Value) {
    session.start_assistant_turn().unwrap();
    let snapshot = serde_json::json!({"todos": session.todos()});
    let id = session
        .append_provider_tool_call("p", "c", "todo", snapshot.to_string())
        .unwrap();
    session
        .prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
        .unwrap();
    session.start_provider_tool_item(id).unwrap();
    (id, snapshot)
}

fn settle_todo_replacement(
    session: &mut Session,
    id: crate::agent::types::ItemId,
    snapshot: serde_json::Value,
) {
    session
        .settle_provider_tool(
            id,
            crate::tool::ToolResult::from_execution(
                Ok(crate::tool::ToolOutput {
                    text: "Checklist updated.".into(),
                    data: Some(Box::new(snapshot)),
                    ..Default::default()
                }),
                true,
            ),
        )
        .unwrap();
}

/// Settles a todo-tool call whose snapshot equals the current todos: an identical replacement.
fn settle_identical_todo_replacement(session: &mut Session) {
    let (id, snapshot) = start_identical_todo_replacement(session);
    settle_todo_replacement(session, id, snapshot);
}

/// A model with an expanded checklist paged to the end, then a terminal grown tall enough to
/// show every todo, not yet drawn. Returns the model, the rows at the top and the rows paged
/// to the end.
fn model_with_a_paged_checklist_in_a_taller_terminal()
-> (Model<FakeTerminal>, Vec<String>, Vec<String>) {
    let mut model = todo_model();
    model.publish(todo_session(6));
    model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut model);
    for _ in 0..20 {
        model.update(UiMsg::PageTodos(true));
        model.draw();
    }
    let bottom = rendered_todos(&mut model);
    assert_ne!(bottom, top);
    model.terminal.as_mut().unwrap().screen_height = Some(100);
    (model, top, bottom)
}

#[test]
fn a_draw_clamps_the_checklist_scroll_itself_so_a_resize_back_does_not_drift() {
    let (mut model, top, bottom) = model_with_a_paged_checklist_in_a_taller_terminal();

    // One draw in the taller terminal shows every todo from the top, and drawing again changes
    // nothing.
    model.read_terminal_size();
    model.prepare_frame();
    model.view().unwrap();
    let first = row_strings_of_todos(&model);
    model.view().unwrap();
    assert_eq!(
        row_strings_of_todos(&model),
        first,
        "drawing twice shows the same rows"
    );
    assert_eq!(first, top, "the taller draw shows every todo from the top");

    // The shorter terminal comes back: the taller draw clamped the scroll, so it stays at the top.
    model.terminal.as_mut().unwrap().screen_height = Some(16);
    model.read_terminal_size();
    model.prepare_frame();
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&model), top);
    assert_ne!(row_strings_of_todos(&model), bottom);
}

fn row_strings_of_todos(model: &Model<FakeTerminal>) -> Vec<String> {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.todo_layout_metrics(width, height, model.stream.borrow().live_line_count());
    let areas = Model::<FakeTerminal>::layout_areas(
        ratatui::layout::Rect::new(0, 0, width, metrics.viewport_height),
        metrics,
    );
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.todos.y..areas.todos.y + areas.todos.height)
        .take(2)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

#[test]
fn one_draw_shows_a_resized_checklist_clamped_and_the_next_draw_changes_nothing() {
    let (mut model, top, _) = model_with_a_paged_checklist_in_a_taller_terminal();

    let before = model.terminal.as_ref().unwrap().draws;
    model.draw();
    assert_eq!(
        model.terminal.as_ref().unwrap().draws - before,
        1,
        "the draw clamps the scroll itself, so it needs no second draw"
    );
    assert_eq!(row_strings_of_todos(&model), top);

    let settled = model.terminal.as_ref().unwrap().draws;
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().draws - settled, 1);
    model.view().unwrap();
    let drawn = row_strings_of_todos(&model);
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&model), drawn);

    // Shrinking back after the grow does not drift to the old scroll: PgUp stays at the top.
    model.terminal.as_mut().unwrap().screen_height = Some(16);
    model.update(UiMsg::PageTodos(false));
    assert_eq!(rendered_todos(&mut model), top);
}

#[test]
fn replaced_todos_reset_the_scroll_once_at_the_publish_not_at_the_draw() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let scrolled = rendered_todos(&mut model);
    assert_ne!(scrolled, top);

    settle_identical_todo_replacement(&mut session);
    model.publish(session);
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&model), top, "reset by the publish");
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&model), top);
}

/// The rows the checklist is given at the model's current size.
fn todo_rows_given(model: &Model<FakeTerminal>) -> usize {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    usize::from(model.todo_layout_metrics(width, height, 0).todo_height)
}

#[test]
fn page_todos_moves_exactly_one_page_at_the_height_drawn_including_after_a_resize() {
    use crate::agent::todo::{TodoItem, TodoStatus};
    const TODOS: usize = 20;
    let mut model = todo_model();
    model.publish(Session::with_todos_for_test(
        (0..TODOS)
            .map(|index| TodoItem {
                content: format!("Task {index:02}"),
                status: TodoStatus::Todo,
            })
            .collect(),
    ));
    model.update(UiMsg::ToggleTodos);
    // The scroll after a page, which moves the rows drawn less the header from the clamped row.
    let mut scroll = 0;
    for screen_height in [16, 12, 30, 11] {
        model.terminal.as_mut().unwrap().screen_height = Some(screen_height);
        rendered_todos(&mut model);
        let rows = todo_rows_given(&model);
        assert!(
            rows > 2,
            "the checklist needs room to page at {screen_height}"
        );
        let page = rows - 1;
        let max = TODOS.saturating_sub(page);
        scroll = (scroll.min(max) + page).min(max);
        model.update(UiMsg::PageTodos(true));
        let shown = rendered_todos(&mut model);
        assert!(
            shown[1].contains(&format!("Task {scroll:02}")),
            "at {screen_height} rows ({rows} for the checklist) expected Task {scroll:02}: {shown:?}"
        );
    }
}

#[test]
fn paging_does_nothing_while_the_expanded_checklist_has_no_rows() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 40,
        screen_height: Some(16),
        ..Default::default()
    });
    harness.root(todo_session(20));
    harness.send(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut harness.model);

    // A terminal this short squeezes the checklist to zero rows.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(7);
    harness.frame();
    harness.key(Key::PageDown);
    harness.key(Key::PageDown);
    harness.key(Key::PageUp);
    harness.key(Key::PageDown);
    harness.frame();

    harness.model.terminal.as_mut().unwrap().screen_height = Some(16);
    assert_eq!(
        rendered_todos(&mut harness.model),
        top,
        "paging an invisible checklist must not move it"
    );
}

#[test]
fn a_child_only_publish_leaves_the_todo_rows_unchanged() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 40,
        screen_height: Some(16),
        ..Default::default()
    });
    let session = todo_session(20);
    let root = harness.root(session.clone());
    harness.model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut harness.model);
    harness.model.update(UiMsg::PageTodos(true));
    let before = rendered_todos(&mut harness.model);
    assert!(before[0].contains("Full"), "{before:?}");
    assert_ne!(before, top, "PageTodos must move the rows");

    let child = harness.child(root, viewport_child(&session, "Reviewer"));
    harness.update_child(child, |session| session.append_response_text("working"));
    assert_eq!(rendered_todos(&mut harness.model), before);
}

#[test]
fn todo_keys_keep_composer_focus_draft_and_cursor() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    model.publish(todo_session(20));
    type_text(&mut model, "abc");
    send_key(&mut model, Key::Left);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let top_of_full_view = frame_text(&mut model);
    assert!(
        !top_of_full_view.contains("hidden"),
        "Ctrl-T must expand the todo view past its compact \"N hidden\" summary:\n{top_of_full_view}"
    );
    send_key(&mut model, Key::PageDown);
    let scrolled = frame_text(&mut model);
    assert_ne!(
        scrolled, top_of_full_view,
        "PageDown must scroll the todo view"
    );
    assert_eq!(model.composer_text(), "abc");
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    send_key(&mut model, Key::PageUp);
    assert_eq!(
        frame_text(&mut model),
        top_of_full_view,
        "PageUp must return to the top of the todo view"
    );
    type_text(&mut model, "X");
    paste_text(&mut model, "Y");
    assert_eq!(model.composer_text(), "abXYc");
    send_key(&mut model, Key::Esc);
    assert!(
        !frame_text(&mut model).contains("hidden"),
        "Esc retains Composer behavior and leaves the todo view expanded"
    );
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    assert!(frame_text(&mut model).contains("hidden"));
    assert_eq!(model.composer_text(), "");
}

#[test]
fn todo_view_resets_only_for_session_clear_approval_or_replacement() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    model.update(UiMsg::ToggleTodos);
    let top_of_full = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let scrolled = rendered_todos(&mut model);
    assert_ne!(
        scrolled, top_of_full,
        "PageDown must move away from the top"
    );

    session.start_assistant_turn().unwrap();
    session.append_response_text("streaming");
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        scrolled,
        "a streaming update with unchanged todos must not reset scroll"
    );

    session.todos_mut_for_test()[1].content = "replacement".into();
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        top_of_full,
        "a todos replacement must reset scroll while staying expanded"
    );

    // An incoming approval interrupts and force-collapses the todo view. It
    // takes over the whole frame while active (see `rendered_todos`'s doc
    // comment), but nothing resets the view when the approval ends, so the
    // collapsed state is observable right after clearing it.
    let base = session.clone();
    let waiting = || {
        session_awaiting(
            base.clone(),
            vec![awaiting_item(
                uuid::Uuid::new_v4(),
                "Run command",
                serde_json::json!({"command":"pwd"}),
                None,
            )],
        )
    };
    let cleared = || base.clone();
    model.publish(waiting());
    assert_eq!(model.app.focus(), Some(&Id::Approval));
    model.publish(cleared());
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(
        !rendered_todos(&mut model)[0].contains("Full"),
        "an incoming approval must force-collapse the todo view"
    );

    // Compact now: a toggle sent during an approval must be ignored.
    model.publish(waiting());
    model.update(UiMsg::ToggleTodos);
    model.publish(cleared());
    assert!(
        !rendered_todos(&mut model)[0].contains("Full"),
        "ToggleTodos must be ignored while approval is active"
    );

    model.update(UiMsg::ToggleTodos);
    session.todos_mut_for_test().clear();
    model.publish(session);
    assert!(
        rendered_todos(&mut model).is_empty(),
        "clearing the todos must collapse and hide the view"
    );

    model.publish(todo_session(1));
    let fresh_session = rendered_todos(&mut model);
    assert!(
        !fresh_session.is_empty() && !fresh_session[0].contains("Full"),
        "a new session must start with the todo view compact:\n{fresh_session:?}"
    );
    model.update(UiMsg::ToggleTodos);
    model.publish(todo_session(2));
    let another_new_session = rendered_todos(&mut model);
    assert!(
        !another_new_session.is_empty() && !another_new_session[0].contains("Full"),
        "another new session must reset the todo view to compact:\n{another_new_session:?}"
    );
}

#[test]
fn toggling_the_checklist_pages_from_the_top_even_with_no_draw_between_toggles() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let paged = rendered_todos(&mut model);
    assert_ne!(paged, top);

    // Collapse and expand again with no draw between: the scroll starts over.
    model.update(UiMsg::ToggleTodos);
    model.update(UiMsg::ToggleTodos);
    assert_eq!(rendered_todos(&mut model), top);

    // PgDn straight after Ctrl-T pages from the top by one page.
    model.update(UiMsg::PageTodos(true));
    model.update(UiMsg::ToggleTodos);
    model.update(UiMsg::ToggleTodos);
    model.update(UiMsg::PageTodos(true));
    assert_eq!(rendered_todos(&mut model), paged);
}

#[test]
fn todo_picker_precedence_and_resize_preserve_usable_layout() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    model.publish(todo_session(20));
    let compact = rendered_todos(&mut model);
    assert!(!compact[0].contains("Full"), "{compact:?}");

    model.update(UiMsg::OpenPicker(PickerKind::Help));
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(
        rendered_todos(&mut model),
        compact,
        "Ctrl-T must be ignored while a picker is open"
    );

    send_key(&mut model, Key::Esc);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let top_of_full = rendered_todos(&mut model);
    assert!(top_of_full[0].contains("Full"), "{top_of_full:?}");
    for _ in 0..100 {
        send_key(&mut model, Key::PageDown);
    }
    assert_ne!(
        rendered_todos(&mut model),
        top_of_full,
        "100 PageDowns must scroll away from the top"
    );

    model.terminal.as_mut().unwrap().width = 120;
    model.terminal.as_mut().unwrap().screen_height = Some(100);
    let after_resize = rendered_todos(&mut model);
    // A deterministic "scroll 0, full" baseline at the *current* (post-resize)
    // width: comparing directly against `top_of_full` (rendered at the old,
    // narrower width) would fail on wrapping differences alone, regardless of
    // whether resize actually clamped scroll back to the top.
    model.update(UiMsg::ToggleTodos);
    model.update(UiMsg::ToggleTodos);
    assert_eq!(
        after_resize,
        rendered_todos(&mut model),
        "a much taller viewport must clamp scroll back to the top on its own"
    );
    paste_text(&mut model, "first\nsecond\nthird");
    for height in 1..18 {
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        model.draw();
        assert!(model.terminal.as_ref().unwrap().last_height <= height);
        assert_eq!(model.composer_text(), "first\nsecond\nthird");
        let metrics = model.todo_layout_metrics(120, height, 100);
        let areas = Model::<FakeTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 120, height),
            metrics,
        );
        assert!(areas.todos.bottom() <= areas.composer.y);
        assert!(areas.composer.bottom() <= areas.status.y);
        if height >= 8 {
            assert!(areas.stream.height >= MIN_STREAM_HEIGHT);
            assert!(areas.composer.height >= MIN_COMPOSER_HEIGHT);
            assert!(areas.status.height >= STATUS_HEIGHT);
        }
    }
}

#[test]
fn todo_full_paging_reaches_last_description_and_focus_view_is_compact() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    let session = todo_session(20);
    model.publish(session);
    let compact = frame_text(&mut model);
    assert!(compact.contains("15 hidden"));
    assert!(!compact.contains("Task 05"));
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let mut seen_last = false;
    let mut frame = frame_text(&mut model);
    // Page down until the rendered frame stops changing (the view has
    // bottomed out), rather than reading the private scroll field: an
    // unchanged frame after PageDown is exactly what "can't scroll further"
    // looks like from outside the component.
    for _ in 0..100 {
        seen_last |= frame.contains("Task 19");
        send_key(&mut model, Key::PageDown);
        let next = frame_text(&mut model);
        if next == frame {
            break;
        }
        frame = next;
    }
    assert!(seen_last);
}

#[test]
fn streaming_snapshot_updates_live_projection_without_committed_history() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Streaming));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);
    assert_eq!(normalize_rendered_text(&live_text(&model)), "\n⏺ partial");
}

#[test]
fn streaming_snapshot_renders_thinking_items_in_live_projection() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn_with_thinking(
            "I think",
            "answer",
            TurnStatus::Streaming,
        ));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(live_text(&model), "⏺ Thought: I think\n\n⏺ answer");
}

#[test]
fn streaming_snapshot_sanitizes_live_projection() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "safe\u{1b}[31munsafe",
        TurnStatus::Streaming,
    ));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(normalize_rendered_text(&live_text(&model)), "⏺ safeunsafe");
}

#[test]
fn finalized_assistant_snapshot_without_terminal_commits_stable_projection() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.stream.borrow().committed_line_cursor(), 4);
    assert_eq!(live_text(&model), "");
}

#[test]
fn finalized_snapshot_commits_history_through_terminal() {
    let terminal = FakeTerminal::default();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 2);
    assert_eq!(model.stream.borrow().committed_line_cursor(), 2);
}

#[test]
fn new_session_snapshot_resets_stale_committed_cursor_state() {
    let mut old_session = Session::default();
    old_session
        .turns_mut_for_test()
        .push(assistant_turn("old", TurnStatus::Finalized));
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("fresh", TurnStatus::Finalized));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(old_session);
    model
        .stream
        .borrow_mut()
        .set_committed_line_cursor_for_test(5);

    model.publish(session);

    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);
    assert_eq!(live_text(&model), "");
}

#[test]
fn empty_new_session_clears_previous_stream_content() {
    let mut old_session = Session::default();
    old_session
        .turns_mut_for_test()
        .push(assistant_turn("old", TurnStatus::Finalized));
    let new_session = Session::default();
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(old_session);
    model.publish(new_session);

    assert_eq!(model.stream.borrow().committed_line_cursor(), 0);
    assert_eq!(live_text(&model), "");
}

#[test]
fn waiting_input_grows_scrolls_and_shrinks_the_rendered_viewport() {
    let terminal = FakeTerminal {
        screen_height: Some(12),
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("ok"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("Ready when you are.", TurnStatus::Finalized));
    model.publish(session.clone());
    model.draw();
    let minimum = model.terminal.as_ref().unwrap().last_height;
    let committed = model.stream.borrow().committed_line_cursor();
    let id = session
        .create_pending_user_turn(UserMessage::new("k"))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    session.select_ready_user_turns();
    model.publish(session.clone());
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert!(terminal.last_height > minimum);
    assert!(
        terminal
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .chunks(80)
            .any(|row| row
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .contains("> k"))
    );
    assert_eq!(model.stream.borrow().committed_line_cursor(), committed);

    let mut turns = session.turns_mut_for_test();
    let Turn::User(user) = turns.last_mut().unwrap() else {
        unreachable!()
    };
    std::sync::Arc::make_mut(&mut user.items_mut_for_test()[0]).set_text_for_test(
        (0..20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    model.publish(session.clone());
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 12);
    assert!(
        terminal
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .chunks(80)
            .any(|row| row
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .contains("> line 19"))
    );
    assert_eq!(model.stream.borrow().committed_line_cursor(), committed);

    session.mark_submitting_user_turns_done(&[id]).unwrap();
    model.publish(session);
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, minimum);
    let history: Vec<_> = terminal
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect();
    for n in 0..20 {
        assert_eq!(
            history
                .iter()
                .filter(|line| line.trim() == format!("> line {n}"))
                .count(),
            1
        );
    }
}

#[test]
fn waiting_viewport_reflows_on_resize_and_reserves_controls_until_rejection() {
    let terminal = FakeTerminal {
        screen_height: Some(24),
        width: 40,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("ok"));
    let id = session
        .create_pending_user_turn(UserMessage::new(
            "a long message that must wrap across several rows in a narrow terminal\nlast",
        ))
        .unwrap();
    session.start_user_turn_materialization(id).unwrap();
    model.publish(session.clone());
    model.draw();
    let wide_height = model.terminal.as_ref().unwrap().last_height;
    model.terminal.as_mut().unwrap().width = 20;
    model.draw();
    assert!(model.terminal.as_ref().unwrap().last_height > wide_height);
    assert!(live_text(&model).contains("> last"));

    model.terminal.as_mut().unwrap().screen_height = Some(12);
    model.composer_changed(3);
    model.open_picker(PickerKind::Help);
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().last_height, 12);
    assert!(live_text(&model).contains("> last"));
    assert!(activity_text(&model).contains("Reading files"));
    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);

    model.close_picker();
    model.composer_changed(1);
    session.reject_user_turn(id).unwrap();
    model.publish(session);
    model.draw();
    assert!(model.terminal.as_ref().unwrap().last_height < 12);
    assert!(live_text(&model).is_empty());
    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);
    let history: Vec<_> = model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].trim(), "> ok");
}

#[test]
fn finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails() {
    let terminal = FakeTerminal {
        fail_insert: true,
        screen_height: Some(12),
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi", TurnStatus::Finalized));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);

    assert_eq!(model.stream.borrow().committed_line_cursor(), 0);
    assert_eq!(normalize_rendered_text(&live_text(&model)), "⏺ hi");
    model.draw();
    assert_eq!(model.stream.borrow().committed_line_cursor(), 0);
    model.terminal.as_mut().unwrap().fail_insert = false;
    model.draw();
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().inserted.len(), 1);
    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);
}

#[test]
fn snapshot_handling_uses_terminal_width_for_stream_lines() {
    let terminal = FakeTerminal {
        width: 10,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);

    assert_eq!(live_text(&model), "");
}

#[test]
fn streaming_text_tick_updates_activity_without_replanning_projection() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Streaming));
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    let live_text_before = live_text(&model);
    let committed_before = model.stream.borrow().committed_line_cursor();
    model.prepare_frame();
    let rendered_before = Arc::clone(model.stream.borrow().rendered());

    clock.advance(Duration::from_millis(250));
    model.begin_frame();
    model.prepare_frame();

    assert!(
        Arc::ptr_eq(&rendered_before, model.stream.borrow().rendered()),
        "a tick with streaming text keeps the plan"
    );
    assert_eq!(activity_text(&model), "⠙ working...");
    assert_eq!(live_text(&model), live_text_before);
    assert_eq!(
        model.stream.borrow().committed_line_cursor(),
        committed_before
    );
}

#[test]
fn running_thinking_replans_the_projection_on_every_phase() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Reasoning(ReasoningItem::new(
            "checking files",
            ReasoningItemStatus::Running,
        ))],
    ));
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    model.prepare_frame();
    let mut previous = Arc::clone(model.stream.borrow().rendered());

    for _ in 0..3 {
        clock.advance(Duration::from_millis(250));
        model.begin_frame();
        model.prepare_frame();
        assert!(
            !Arc::ptr_eq(&previous, model.stream.borrow().rendered()),
            "a phase while reasoning runs replans"
        );
        previous = Arc::clone(model.stream.borrow().rendered());
    }
    assert!(live_text(&model).contains("checking files"));
}

#[test]
fn the_phase_replans_only_while_the_published_turns_have_running_reasoning() {
    let reasoning = |status| {
        assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Reasoning(ReasoningItem::new(
                "checking files",
                status,
            ))],
        )
    };
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                width: 80,
                last_height: 24,
                ..FakeTerminal::default()
            }),
    )
    .unwrap();
    let plan = |model: &Model<FakeTerminal>| Arc::clone(model.stream.borrow().rendered());
    // Whether the next 250 ms phase replans the Stream Section.
    let phase_replans = |model: &mut Model<FakeTerminal>| {
        let before = plan(model);
        clock.advance(Duration::from_millis(250));
        model.begin_frame();
        model.prepare_frame();
        !Arc::ptr_eq(&before, &plan(model))
    };

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Completed));
    model.publish(session.clone());
    model.prepare_frame();
    assert!(!phase_replans(&mut model), "finished reasoning is still");
    assert!(!phase_replans(&mut model), "finished reasoning is still");

    // The same number of turns, but the reasoning now runs.
    session.turns_mut_for_test().pop();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Running));
    model.publish(session.clone());
    model.prepare_frame();
    assert!(phase_replans(&mut model), "running reasoning animates");
    assert!(phase_replans(&mut model), "running reasoning animates");

    // And it finishes again.
    session.turns_mut_for_test().pop();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Completed));
    model.publish(session);
    model.prepare_frame();
    assert!(!phase_replans(&mut model), "finished reasoning is still");
    assert!(!phase_replans(&mut model), "finished reasoning is still");
}

#[test]
fn a_reasoning_turn_replans_the_stream_at_most_four_times_a_second() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Reasoning(ReasoningItem::new(
            "checking files",
            ReasoningItemStatus::Running,
        ))],
    ));
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();
    model.publish(session);
    model.prepare_frame();

    // A second of frames at the 16 ms frame clock (62 x 16 ms = 992 ms).
    let mut plans = vec![Arc::as_ptr(model.stream.borrow().rendered())];
    for _ in 0..62 {
        clock.advance(Duration::from_millis(16));
        model.begin_frame();
        model.prepare_frame();
        let plan = Arc::as_ptr(model.stream.borrow().rendered());
        if plans.last() != Some(&plan) {
            plans.push(plan);
        }
    }

    assert_eq!(plans.len() - 1, 3, "992 ms crosses three 250 ms phases");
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
    session.turns_mut_for_test().push(user_turn("hello"));
    let mut model =
        Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

    model.publish(session);
    model.restore_terminal().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(line_texts(&terminal.inserted[0]), ["> hello   "]);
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
    session.turns_mut_for_test().push(user_turn(
        "Fix the failing auth tests and explain what changed.",
    ));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Reasoning(ReasoningItem::new(
                "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                ReasoningItemStatus::Completed,
            )),
            Item::Tool(ToolItem::fixture(
                "bash",
                "pnpm test auth",
                ToolItemStatus::Failed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Failed,
                    "FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                "session guard",
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "- reject before optional auth\n+ allow optional auth routes\n context line".to_string(),
                )),
            )),
            Item::Response(ResponseItem::for_test("Fixed. Optional-session routes no longer reject requests before checking auth.")),
        ],
    ));
    let mut model =
        Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

    model.publish(session.clone());
    let streamed_stable_lines =
        line_texts(&render_session_lines_with_style(&session, &theme, 60).to_vec());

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
    session.turns_mut_for_test().push(assistant_turn(
        "one\ntwo\nthree\nfour\nfive",
        TurnStatus::Finalized,
    ));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);
    assert_eq!(model.stream.borrow().committed_line_cursor(), 0);

    model.terminal.as_mut().unwrap().fail_insert = false;

    model.update(UiMsg::ComposerChanged(4));
    model.prepare_frame();

    assert_eq!(model.stream.borrow().committed_line_cursor(), 5);
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 5);
}

#[test]
fn composer_changed_does_not_commit_streaming_partial_tail() {
    let terminal = FakeTerminal {
        last_height: 5,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);
    model.update(UiMsg::ComposerChanged(3));

    assert_eq!(model.stream.borrow().committed_line_cursor(), 1);
    assert_eq!(normalize_rendered_text(&live_text(&model)), "  partial");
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
        .turns_mut_for_test()
        .push(assistant_turn("one\ntwo", TurnStatus::Finalized));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);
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
        .turns_mut_for_test()
        .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.publish(session);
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
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Interrupted));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn pending_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();

    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn submitting_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.mark_user_turn_ready(turn_id).unwrap();
    session.select_ready_user_turns();

    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn awaiting_tool_response_snapshot_sets_active_waiting_status() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "assistant asks",
        TurnStatus::AwaitingToolResponse,
    ));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::AwaitingToolResponse);
    assert_eq!(activity_text(&model), "awaiting tool response");
}

#[test]
fn restoration_waits_for_acceptance_and_deduplicates_delivery() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("submitted".into()));
    model.update(UiMsg::SubmitComposer("submitted".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    for text in ["first", "second"] {
        let turn_id = restored
            .create_pending_user_turn(UserMessage::new(text))
            .unwrap();
        restored.reject_user_turn(turn_id).unwrap();
    }
    let session_id = restored.id();
    let turn_ids: Vec<_> = restored
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
        .collect();
    model.publish(restored.clone());
    // The Composer is global: delayed delivery still belongs to its original session.
    assert_eq!(model.composer_text(), "submitted");
    assert!(rx.try_recv().is_err());
    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "first\n\nsecond");
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids: turn_ids.clone()
        }
    );
    // The same restorations published again are neither inserted nor acknowledged twice.
    model.publish(restored);
    assert_eq!(model.composer_text(), "first\n\nsecond");
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_submission_preserves_draft_before_buffered_restoration() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("new draft".into()));
    model.update(UiMsg::SubmitComposer("new draft".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    let turn_id = restored
        .create_pending_user_turn(UserMessage::new("old"))
        .unwrap();
    restored.reject_user_turn(turn_id).unwrap();
    model.publish(restored);
    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("disk full".into()),
    );
    assert_eq!(model.composer_text(), "old\n\nnew draft");
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("!".into()));
    assert_eq!(model.composer_text(), "old\n\nnew draft!");
}

#[test]
fn materializing_after_provider_error_still_cancels_and_preserves_draft() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("@file"))
        .unwrap();
    let Turn::User(user) = &mut session.turns_mut_for_test()[0] else {
        panic!("user");
    };
    user.set_status_for_test(UserTurnStatus::Materializing);
    model.publish(session);
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("provider".into()))
    });
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("newer".into()));
    assert_eq!(activity_text(&model), "Reading files...");
    assert!(model.activity_visible());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.composer_text(), "newer");
}

#[test]
fn submission_waits_for_matching_acceptance() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("hello".into()));
    model.update(UiMsg::SubmitComposer("hello".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    assert_eq!(model.composer_text(), "hello");
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "previous provider failed".into(),
            ))
    });
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("ignored".into()));
    assert_eq!(model.composer_text(), "hello");
    model.update(UiMsg::SubmitComposer("duplicate".into()));
    assert!(rx.try_recv().is_err());
    model.accept_published(
        uuid::Uuid::new_v4(),
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "hello");
    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "");
}

#[test]
fn submit_composer_sends_raw_text() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));

    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "hello"
    ));
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn submit_composer_preserves_input_and_surfaces_error_when_agent_channel_is_closed() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(rx);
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

    assert!(!model.quit);
    assert_eq!(model.composer_text(), "a");
    assert_eq!(
        activity_text(&model),
        format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
    );
}

#[test]
fn accepted_submit_clears_and_refocuses_composer() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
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
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer")
    };

    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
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
    model.write_turn(TurnSummary::Streaming);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_sends_cancel_when_waiting_for_tool_response() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.write_turn(TurnSummary::AwaitingToolResponse);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_idle_empty_prompts_then_quits_on_second_press() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert!(rx.try_recv().is_err());
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert!(model.quit);
}

#[test]
fn a_ready_turn_retained_after_a_provider_failure_does_not_block_exit() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    let id = session
        .create_pending_user_turn(UserMessage::new("ok"))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    model.publish(session);
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("provider".into()))
    });

    model.update(ctrl_c());

    assert!(rx.try_recv().is_err());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit);

    model.update(ctrl_c());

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

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(model.composer_text(), "");
    assert!(!model.quit);
}

#[test]
fn validation_model_can_hold_command_sink_and_agent_view_together() {
    let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("", TurnStatus::Streaming));

    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(command_tx),
    )
    .unwrap();
    model.publish_unsynced(session);

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    assert!(matches!(
        command_rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "hello"
    ));
    model.observe_agent();
    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn process_realm_messages_updates_model_without_old_msg_channel() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.process_realm_messages(vec![UiMsg::Tick, UiMsg::Quit]);

    assert!(model.quit);
}

#[test]
fn idle_activity_is_blank_and_status_bar_shows_the_model() {
    let model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    assert_eq!(activity_text(&model), "");
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn composer_height_tracks_text_line_count() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    assert_eq!(
        Model::<RealmTerminal>::composer_height(
            model.composer_line_count,
            24,
            false,
            Model::<RealmTerminal>::footer_rows(24, false, None)
        ),
        3
    );
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());

    assert_eq!(
        Model::<RealmTerminal>::composer_height(
            model.composer_line_count,
            24,
            false,
            Model::<RealmTerminal>::footer_rows(24, false, None)
        ),
        4
    );
}

#[test]
fn composer_height_uses_available_layout_space() {
    assert_eq!(
        Model::<RealmTerminal>::composer_height(
            30,
            24,
            false,
            Model::<RealmTerminal>::footer_rows(24, false, None)
        ),
        20
    );
}

#[test]
fn composer_height_keeps_minimum_for_small_viewports() {
    assert_eq!(
        Model::<RealmTerminal>::composer_height(
            30,
            4,
            false,
            Model::<RealmTerminal>::footer_rows(4, false, None)
        ),
        3
    );
}

#[test]
fn layout_metrics_use_full_terminal_height_cap() {
    let metrics = Model::<RealmTerminal>::layout_metrics(30, 0, 10, false, None, 0, false);

    assert_eq!(metrics.viewport_height, 10);
    assert_eq!(metrics.stream_height, 1);
    assert_eq!(metrics.stream_composer_gap_height, 1);
    assert_eq!(metrics.activity_height, 0);
    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(metrics.composer_height, 6);
}

#[test]
fn layout_areas_order_stream_composer_status_mode_line() {
    let metrics = Model::<RealmTerminal>::layout_metrics(2, 0, 10, false, None, 0, false);
    let areas = Model::<RealmTerminal>::layout_areas(
        ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
        metrics,
    );

    assert_eq!(areas.stream.y, 0);
    assert_eq!(areas.activity.height, 0);
    assert_eq!(areas.composer.y, areas.stream.bottom() + 1);
    assert_eq!(areas.status.y, areas.composer.bottom());
    assert_eq!(areas.mode_line.y, areas.status.bottom());
    assert_eq!(areas.mode_line.height, 1);
    assert_eq!(areas.mode_line.bottom(), metrics.viewport_height);
}

#[test]
fn layout_areas_insert_activity_row_while_streaming() {
    let metrics = Model::<RealmTerminal>::layout_metrics(2, 0, 10, true, None, 0, false);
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

/// Whether the frame shows the composer's cursor: the cell drawn with the accent, reversed.
fn cursor_shown(model: &mut Model<FakeTerminal>) -> bool {
    model.draw();
    let want = crate::ui::theme::default_theme().accent_bold.reversed();
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    buffer.content().iter().any(|cell| {
        cell.fg == want.fg.unwrap() && cell.modifier.contains(ratatui::style::Modifier::REVERSED)
    })
}

#[test]
fn the_cursor_cell_alternates_every_500_ms_of_clock_time() {
    let mut harness = UiHarness::new();
    assert!(cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(!cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(!cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut harness.model));
}

#[test]
fn an_idle_run_draws_once_per_frame_tick() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let before = harness.model.terminal.as_ref().unwrap().draws;

    for _ in 0..62 {
        harness.advance(Duration::from_millis(16));
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    let draws = harness.model.terminal.as_ref().unwrap().draws - before;
    assert_eq!(draws, 62, "one draw per frame Tick, about 60 a second");
}

/// The fake terminal's draw count since the harness was built.
fn draws(harness: &UiHarness) -> usize {
    harness.model.terminal.as_ref().unwrap().draws
}

#[test]
fn ticks_queued_during_a_slow_draw_merge_into_it() {
    let mut harness = UiHarness::with_draw_cost(Duration::from_millis(50));
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // The Ticks sent at 16, 32 and 48 ms into the draw are dispatched the moment it ends.
    for _ in 0..3 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        draws(&harness) - before,
        0,
        "the frame is timed from its end"
    );
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1, "the next spaced Tick draws");
}

#[test]
fn a_tick_soon_after_a_frame_that_fits_the_interval_still_draws() {
    let mut harness = UiHarness::with_draw_cost(Duration::from_millis(12));
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // The next Tick comes 16 ms after the last, so 4 ms after its 12 ms frame ended.
    harness.advance(Duration::from_millis(4));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert_eq!(
        draws(&harness) - before,
        1,
        "every Tick draws while frames fit"
    );
}

#[test]
fn ticks_stacked_behind_a_slow_frame_draw_once() {
    let mut harness = UiHarness::new();
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // The listener queued Ticks while that frame ran; they arrive with no time between them.
    for _ in 0..10 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        draws(&harness) - before,
        0,
        "the backlog merges into the frame"
    );
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1, "the next spaced Tick draws");
}

#[test]
fn a_key_queued_behind_stacked_ticks_is_handled_and_drawn_by_the_next_frame() {
    let mut harness = UiHarness::new();
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    for _ in 0..5 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }
    for ch in "xyzzy".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    for _ in 0..5 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        harness.model.composer_text(),
        "xyzzy",
        "the keys are handled"
    );
    assert_eq!(
        draws(&harness) - before,
        0,
        "without a frame per queued Tick"
    );
    assert!(!harness.last_frame().contains("xyzzy"));
    harness.advance(Duration::from_millis(16));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1);
    assert!(
        harness.last_frame().contains("xyzzy"),
        "the next frame shows them"
    );
}

#[test]
fn a_streaming_run_draws_at_most_once_per_frame() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let before = harness.model.terminal.as_ref().unwrap().draws;

    for frame in 0..20 {
        // Events queued before the frame Tick are handled without drawing.
        for _ in 0..5 {
            harness
                .model
                .frame_or_wake(vec![UiMsg::ComposerChanged(1)])
                .unwrap();
            harness.model.update_published_unsynced(|session| {
                session
                    .turns_mut_for_test()
                    .push(assistant_turn("more", TurnStatus::Streaming))
            });
        }
        assert_eq!(
            harness.model.terminal.as_ref().unwrap().draws - before,
            frame,
            "no draw before the frame Tick"
        );
        harness.advance(Duration::from_millis(16));
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(harness.model.terminal.as_ref().unwrap().draws - before, 20);
}

#[test]
fn the_cursor_does_not_flicker_when_frames_come_faster_than_the_blink() {
    let mut harness = UiHarness::new();
    for _ in 0..30 {
        harness.advance(Duration::from_millis(16));
        assert!(cursor_shown(&mut harness.model), "inside the first period");
    }
    // 30 frames of 16 ms is 480 ms; the cursor hides only once 500 ms have passed.
    harness.advance(Duration::from_millis(20));
    assert!(!cursor_shown(&mut harness.model));
}

#[test]
fn a_cleared_composer_keeps_a_hidden_cursor_hidden() {
    let mut harness = UiHarness::new();
    harness.advance(Duration::from_millis(500));
    assert!(!cursor_shown(&mut harness.model));

    harness.model.clear_composer();

    assert!(!cursor_shown(&mut harness.model));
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
            .or_else(|e| match e {})
    }

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.last_height = height;
        self.draw(render)
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        let size = self.terminal.size().expect("TestBackend never fails");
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
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // Height = 1 (stream) + 1 (gap) + 3 (composer minimum) + 1 (status) + 1 (mode line) = 7
    assert_eq!(terminal.last_height, 7);
}

#[test]
fn view_height_grows_with_composer_lines() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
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

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // Height = 1 (stream) + 1 (gap) + 6 (composer: 4 lines + separators) + 1 (status) + 1 (mode line) = 10
    assert_eq!(terminal.last_height, 10);
}

#[test]
fn view_height_caps_at_terminal_height() {
    let terminal = TestBackendTerminal::new(80, 10);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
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

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 10);
}

#[test]
fn render_smoke_test_exercises_view_path() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    model.draw();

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
fn a_signal_quits_the_run_loop_despite_an_unsent_draft_and_an_open_question() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "a draft the signal must not wait for");
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    model.set_external_quit(flag.clone());
    flag.store(true, std::sync::atomic::Ordering::SeqCst);

    model.run_loop().unwrap();

    assert!(model.quit);
}

#[test]
fn run_loop_inserts_startup_banner_before_rendering() {
    let terminal = FakeTerminal {
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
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
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    model.draw();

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
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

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

#[test]
fn rendering_with_picker_replaces_status_area_without_changing_projection() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello from stream", TurnStatus::Finalized));
    model.publish(session);
    let before_projection = (
        model.stream.borrow().committed_line_cursor(),
        live_text(&model),
    );
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    assert_eq!(
        (
            model.stream.borrow().committed_line_cursor(),
            live_text(&model)
        ),
        before_projection
    );
    let terminal = model.terminal.as_ref().unwrap();
    // One row per builtin command (10 with /provider), the picker chrome and the Mode Line.
    assert_eq!(terminal.last_height, 16);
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
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Themes));

    model.draw();

    // The Modal replaces the 3-row Composer with a 1-row title.
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 9);
    let rendered = terminal
        .terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Themes"));
    assert!(rendered.contains("Esc to close"));
    assert!(rendered.contains("default"));
    assert!(rendered.contains("catppuccin"));
}

#[test]
fn picker_view_grows_status_area_height() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // One row per builtin command (10 with /provider), the picker chrome and the Mode Line.
    assert_eq!(terminal.last_height, 16);
}

#[test]
fn status_area_height_is_capped_and_clamped_by_terminal_space() {
    let items = (0..20)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    let picker = PickerState::new(PickerKind::Commands, items);

    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            24,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        10
    );
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            5,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        1
    );
}

#[test]
fn active_picker_hides_status_text_rendering() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.write_turn(TurnSummary::Streaming);
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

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

/// Rows of the rendered buffer as strings, trailing blank rows dropped.
fn rendered_rows(model: &Model<TestBackendTerminal>) -> Vec<String> {
    let buffer = model.terminal.as_ref().unwrap().terminal.backend().buffer();
    let mut rows = (0..buffer.area.height)
        .map(|y| buffer_row_string(buffer, y))
        .collect::<Vec<_>>();
    while rows.last().is_some_and(|row| row.trim().is_empty()) {
        rows.pop();
    }
    rows
}

#[test]
fn mode_line_is_the_bottom_row() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

    let rows = rendered_rows(&model);
    assert!(
        rows.last()
            .unwrap()
            .contains("code mode (shift+tab to cycle)")
    );
}

#[test]
fn mode_line_stays_visible_with_a_picker_open() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    let rows = rendered_rows(&model);
    assert!(
        rows.last()
            .unwrap()
            .contains("code mode (shift+tab to cycle)")
    );
    assert!(rows.iter().any(|row| row.contains("/help")));
}

#[test]
fn composer_height_cap_reserves_the_mode_line() {
    let metrics = Model::<RealmTerminal>::layout_metrics(30, 0, 10, false, None, 0, false);

    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        10
    );
}

#[test]
fn picker_height_leaves_room_for_the_composer_gap_and_mode_line() {
    let items = (0..20)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    let picker = PickerState::new(PickerKind::Commands, items);

    // 8 rows: stream 1 + gap 1 + Composer 3 + Mode Line 1 leaves 2 for the picker.
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            8,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        2
    );
    // 6 rows: too short for the Mode Line, which gives way; stream + gap + Composer leave 1.
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            6,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        1
    );
}

#[test]
fn startup_selection_metadata_is_stored_in_ui_model_state() {
    let model = Model::<RealmTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENROUTER_PROVIDER.to_string(),
            current_model: "moonshotai/kimi-k2.6".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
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
fn picker_marks_exactly_one_current_entry_for_the_default_model_of_each_provider() {
    use crate::config::{Config, ModelId, ProviderKind};

    let openrouter = ModelId::from_legacy(ProviderKind::OpenRouter, "moonshotai/kimi-k2.6");
    for (configured, expected) in [
        (Config::default().model, "openai/gpt-6.1-sol"),
        (openrouter, "moonshotai/kimi-k2.6"),
    ] {
        let current = StartupSelectionMetadata::picker_model_name(&configured);
        assert_eq!(current, expected);

        let catalog = model_catalog(&configured.provider().to_string(), &current);
        let marked: Vec<_> = catalog.iter().filter(|item| item.current).collect();
        assert_eq!(marked.len(), 1, "exactly one Current entry for {current}");
        assert_eq!(marked[0].label, expected);
    }

    // The OpenAI default is a real catalog entry, not an appended custom one.
    let default = Config::default().model;
    let provider = default.provider().to_string();
    assert_eq!(
        model_catalog(
            &provider,
            &StartupSelectionMetadata::picker_model_name(&default)
        )
        .len(),
        model_catalog(&provider, "").len(),
    );
}

#[test]
fn model_catalog_includes_the_current_configured_model() {
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Models));

    let frame = frame_text(&mut model);
    assert!(
        frame.contains("custom/model - Current session model [current]"),
        "the current model must appear in the picker, marked current:\n{frame}"
    );
}

#[test]
fn opening_command_picker_updates_model_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    // "/help" is a permanent builtin command, always present in the Commands
    // picker's catalog.
    assert!(frame_text(&mut model).contains("/help"));
}

#[test]
fn opening_help_picker_updates_model_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Help));

    // The Help picker's render path shows its fixed hint lines instead of a
    // catalog (see `render_picker_inline`'s `PickerKind::Help` special case).
    assert!(frame_text(&mut model).contains("? for help menu"));
}

#[test]
fn opening_file_picker_builds_results_from_current_working_directory() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "README.md");
    write_file(temp.path(), ".hidden.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["README.md", "src/main.rs"]);

    let rows = rendered_picker(&mut model);
    let readme = rows.iter().position(|row| row.contains("README.md"));
    let main_rs = rows.iter().position(|row| row.contains("src/main.rs"));
    assert!(
        readme.is_some() && main_rs.is_some() && readme < main_rs,
        "the file picker must list ranked results in order:\n{rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains(".hidden.rs")),
        "only the finished search's results must be listed:\n{rows:?}"
    );
}

#[test]
fn opening_file_picker_shows_loading_without_scan_completion() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("scanning files")),
        "the file picker must show a loading row before the scan completes:\n{rows:?}"
    );
}

#[test]
fn selecting_loading_file_picker_row_closes_without_inserting() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    let loading = rendered_picker(&mut model);
    assert!(
        loading.iter().any(|row| row.contains("scanning files")),
        "{loading:?}"
    );
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@");
    assert!(
        !frame_text(&mut model).contains("scanning files"),
        "selecting the loading row must close the picker without inserting"
    );
}

#[test]
fn file_reference_search_completion_populates_results() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![FileReference::from_path("src/main.rs")],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "the completed search result must be selected:\n{rows:?}"
    );
}

#[test]
fn closing_file_picker_ignores_late_search_completion() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::PickerClose);
    assert_eq!(
        model
            .active_file_reference_search_generation
            .load(Ordering::Acquire),
        0
    );
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![FileReference::from_path("src/main.rs")],
    });

    assert!(
        !frame_text(&mut model).contains("src/main.rs"),
        "a late search completion after close must not reopen the picker"
    );
}

#[test]
fn search_completion_preserves_current_file_query() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FilePickerAppend {
        ch: 't',
        line_count: 1,
    });
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![
            FileReference::from_path("src/main.rs"),
            FileReference::from_path("tests/main.rs"),
        ],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the query typed before the search finished must still rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn stale_file_reference_search_generation_is_ignored() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FilePickerAppend {
        ch: 't',
        line_count: 1,
    });
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 0,
        files: vec![FileReference::from_path("tests/main.rs")],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        !rows.iter().any(|row| row.contains("tests/main.rs")),
        "a stale generation's results must be ignored:\n{rows:?}"
    );

    // Ignoring the stale completion must leave the picker open with its
    // query intact: the current generation's results still arrive and rank.
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![
            FileReference::from_path("src/main.rs"),
            FileReference::from_path("tests/main.rs"),
        ],
    });
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the picker must still be open with query \"t\" after a stale completion:\n{rows:?}"
    );
}

#[test]
fn bare_file_picker_query_shows_results_after_scan_completion() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs"]);

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "the only scan result must start selected:\n{rows:?}"
    );
}

#[test]
fn file_picker_query_updates_ranked_results() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    for ch in "tests main".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the query must rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn pasting_file_reference_query_updates_picker_query_and_results() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    paste_text(&mut model, "tests main");

    assert_eq!(model.composer_text(), "@tests main");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "pasting the query must rank tests/main.rs first:\n{rows:?}"
    );

    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@tests/main.rs ");
}

#[test]
fn file_picker_append_message_updates_query_and_composer_line_count() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    model.update(UiMsg::FilePickerAppend {
        ch: 't',
        line_count: 2,
    });

    assert_eq!(model.composer_line_count, 2);
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the appended query must rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn file_picker_backspace_message_updates_query_and_composer_line_count() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs"]);
    model.update(UiMsg::FilePickerAppend {
        ch: 's',
        line_count: 1,
    });
    model.update(UiMsg::FilePickerBackspace {
        line_count: 1,
        trigger_removed: false,
        query_changed: true,
    });

    assert_eq!(model.composer_line_count, 1);
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "backspacing the query must re-select src/main.rs:\n{rows:?}"
    );
}

#[test]
fn deleting_bare_file_reference_trigger_closes_picker() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    assert!(
        rendered_picker(&mut model)
            .iter()
            .any(|row| row.contains("scanning files")),
        "the file picker must be open before Backspace closes it"
    );

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "");
    assert!(
        !frame_text(&mut model).contains("scanning files"),
        "deleting the bare @ trigger must close the picker"
    );
}

#[test]
fn deleting_newline_after_bare_file_reference_keeps_picker_open() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    assert_eq!(model.composer_text(), "@\n");

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@");
    assert!(
        rendered_picker(&mut model)
            .iter()
            .any(|row| row.contains("scanning files")),
        "the file picker must remain open after deleting only the newline"
    );
}

#[test]
fn deleting_newline_after_file_reference_query_preserves_picker_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/foo.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@foo");
    finish_file_search(&mut model, &["src/foo.rs"]);
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    assert_eq!(model.composer_text(), "@foo\n");

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@foo");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/foo.rs")
        }),
        "the query must survive deleting only the newline:\n{rows:?}"
    );
}

#[test]
fn backspacing_file_reference_query_with_spaces_updates_query_without_closing() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@tests main");
    finish_file_search(&mut model, &["tests/main.rs"]);

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@tests mai");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "backspacing a space within the query must not close the picker:\n{rows:?}"
    );
}

#[test]
fn file_picker_enter_with_no_match_closes_without_submit() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_working_directory: temp.path().display().to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    for ch in "zzzz".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    assert!(
        !rendered_picker(&mut model)
            .iter()
            .any(|row| row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)),
        "no row must be selected when the query has no match"
    );

    model.update(UiMsg::PickerSelect);

    assert_eq!(
        model
            .active_file_reference_search_generation
            .load(Ordering::Acquire),
        0,
        "PickerSelect with no match must close the Files picker"
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn agent_mentions_completion_prioritizes_agents_and_disambiguates_files() {
    let mut model = model_with_cwd(std::path::Path::new("."));
    model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
    model.file_references = vec![
        FileReference::from_path("general"),
        FileReference::from_path("general.rs"),
    ];
    let items = model.file_picker_items("gen");
    assert_eq!(items[0].agent_badge, Some(("general".into(), None)));
    assert!(items[1..].iter().all(|item| item.agent_badge.is_none()));
    assert_eq!(
        items
            .iter()
            .map(|item| (item.value.as_str(), item.description.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("general", "agent"),
            ("./general", "file"),
            ("general.rs", "file")
        ]
    );
    let forced = model.file_picker_items("./general");
    assert!(forced.iter().all(|item| item.description == "file"));
    assert!(forced.iter().any(|item| item.value == "./general"));
}

#[test]
fn typed_and_pasted_agent_mentions_submit_the_same_unnormalized_text() {
    for paste in [false, true] {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            agent: AgentStore::detached().with_sink(tx),
            clock: system_clock(),
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata::default(),
        })
        .unwrap();
        let catalog = Arc::new(crate::agent::definitions::AgentCatalog::default());
        model.set_agent_catalog(catalog.clone());
        let text = "Ask @general about @./general";
        if paste {
            paste_text(&mut model, text);
        } else {
            type_text(&mut model, text);
        }
        model.close_picker();
        send_key(&mut model, tuirealm::event::Key::Enter);
        let Command::SubmitComposer {
            text: submitted, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("expected parent submission")
        };
        assert_eq!(submitted, text);
        let references = crate::agent::file_reference::parse_file_references_with_catalog(
            &submitted,
            Some(&catalog),
        );
        assert!(
            matches!(references.as_slice(), [crate::agent::file_reference::ParsedFileReference::Reference(reference)] if reference.token == "@./general")
        );
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn typed_and_pasted_agent_mentions_select_without_launching() {
    for paste in [false, true] {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            agent: AgentStore::detached().with_sink(tx),
            clock: system_clock(),
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata::default(),
        })
        .unwrap();
        model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
        type_text(&mut model, "@");
        if paste {
            paste_text(&mut model, "gen");
        } else {
            type_text(&mut model, "gen");
        }
        finish_file_search(&mut model, &["general"]);
        model.update(UiMsg::PickerSelect);
        assert_eq!(model.composer_text(), "@general ");
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn selecting_file_reference_replaces_active_token_without_submitting() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let clock = FakeClock::new();
    let mut model = Model::<FakeTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: clock.clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_working_directory: temp.path().display().to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap();

    type_text(&mut model, "@sr");
    finish_file_search(&mut model, &["src/main.rs"]);
    clock.advance(Duration::from_millis(500));
    model.update(UiMsg::PickerSelect);
    // The blink restarts: shown, and a full period passes before it hides again.
    assert!(cursor_shown(&mut model));
    clock.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut model));

    assert_eq!(model.composer_text(), "@src/main.rs ");
    assert_eq!(
        model
            .active_file_reference_search_generation
            .load(Ordering::Acquire),
        0,
        "selecting a file reference must close the Files picker"
    );
    assert!(
        model
            .app
            .query(&Id::Composer, Attribute::Focus)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_flag()
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn selecting_file_reference_replaces_complete_multi_word_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "open @tests main");
    finish_file_search(&mut model, &["tests/main.rs"]);
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "open @tests/main.rs ");
}

#[test]
fn selecting_file_reference_quotes_whitespace_paths() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "path with space.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@path");
    finish_file_search(&mut model, &["path with space.rs"]);
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@\"path with space.rs\" ");
}

#[test]
fn closing_file_reference_picker_without_selection_leaves_query_unchanged() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@zzzz");
    assert!(
        !rendered_picker(&mut model)
            .iter()
            .any(|row| row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)),
        "no row must be selected when the query has no match"
    );
    model.update(UiMsg::PickerClose);

    assert_eq!(model.composer_text(), "@zzzz");
}

#[test]
fn closing_picker_clears_picker_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    assert!(
        frame_text(&mut model).contains("/help"),
        "the Commands picker must be showing before it is closed"
    );

    model.update(UiMsg::PickerClose);

    assert!(
        !frame_text(&mut model).contains("/help"),
        "PickerClose must clear the picker"
    );
}

#[test]
fn picker_state_changes_do_not_affect_projection_state() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Finalized));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.publish(session);
    let before_projection = (
        model.stream.borrow().committed_line_cursor(),
        live_text(&model),
    );

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerClose);

    assert_eq!(
        (
            model.stream.borrow().committed_line_cursor(),
            live_text(&model)
        ),
        before_projection
    );
}

fn sink_model() -> (
    Model<FakeTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx)
}

/// A `sink_model` whose clock the test moves, so successive frame Ticks each draw.
fn sink_model_with_clock() -> (
    Model<FakeTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
    FakeClock,
) {
    let clock = FakeClock::new();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx, clock)
}

/// One frame Tick, a frame interval after the last.
fn spaced_tick(model: &mut Model<FakeTerminal>, clock: &FakeClock) {
    clock.advance(Duration::from_millis(16));
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
}

/// Puts `text` in the Composer, presses Enter and returns the one submission
/// the model sent. The text must reach the Agent unchanged.
fn submit_pasted(
    model: &mut Model<FakeTerminal>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    text: &str,
) -> uuid::Uuid {
    paste_text(model, text);
    send_key(model, tuirealm::event::Key::Enter);
    let Command::SubmitComposer {
        submission_id,
        text: sent,
    } = rx.try_recv().expect("Enter sends a submission")
    else {
        panic!("expected SubmitComposer")
    };
    assert_eq!(sent, text);
    assert!(rx.try_recv().is_err(), "exactly one command per submission");
    submission_id
}

fn accept(
    model: &mut Model<FakeTerminal>,
    submission_id: uuid::Uuid,
    accepted: crate::agent::protocol::AcceptedSubmission,
) {
    model.accept_published(submission_id, accepted);
}

#[test]
fn builtin_submissions_open_pickers_only_after_the_agent_accepts() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    for (text, picker, marker) in [
        ("/help", UiPicker::Help, "? for help menu"),
        ("/model", UiPicker::Models, "openai/gpt-5.5"),
        ("/theme", UiPicker::Themes, "Catppuccin Mocha theme"),
        ("/mode", UiPicker::Modes, "prompt mode"),
    ] {
        let (mut model, mut rx) = sink_model();
        // The published Session carries the model the Status Bar and the picker show.
        model.update_published(|session| session.set_model("openai/gpt-5.5".parse().unwrap()));
        // The Status Bar already shows some of these markers (the model name), so
        // "nothing opened" is a status area unchanged from before the submission.
        let closed = rendered_picker(&mut model);
        let id = submit_pasted(&mut model, &mut rx, text);
        assert_eq!(
            rendered_picker(&mut model),
            closed,
            "{text}: nothing opens before the Agent answers"
        );
        assert_eq!(
            model.composer_text(),
            text,
            "{text}: draft stays until accepted"
        );

        accept(
            &mut model,
            id,
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)),
        );

        assert!(frame_text(&mut model).contains(marker), "{text}");
        assert_ne!(
            rendered_picker(&mut model),
            closed,
            "{text}: a picker opened"
        );
        assert_eq!(
            model.composer_text(),
            "",
            "{text}: accepted draft is cleared"
        );
        assert_eq!(
            model.turn_summary(),
            TurnSummary::Idle,
            "{text}: no stuck streaming status"
        );
        assert!(rx.try_recv().is_err(), "{text}: no further command");
    }
}

#[test]
fn clear_acceptance_clears_the_draft_without_a_new_session_command() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/clear");

    model.publish(Session::default());
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::NewSession),
    );

    assert_eq!(model.composer_text(), "");
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
    assert!(
        rx.try_recv().is_err(),
        "the UI no longer sends NewSession itself"
    );
}

#[test]
fn quit_and_exit_end_the_ui_only_after_exit_is_accepted() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    for text in ["/quit", "/exit"] {
        let (mut model, mut rx) = sink_model();
        let id = submit_pasted(&mut model, &mut rx, text);
        assert!(!model.quit, "{text}: not before the Agent shuts down");
        accept(&mut model, id, AcceptedSubmission::Builtin(Builtin::Exit));
        assert!(model.quit, "{text}");
    }
}

#[test]
fn failed_submission_keeps_the_text_unlocks_and_shows_the_error() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme())
        .with_command_sink(tx)
        .with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Model::new_test(opts).unwrap();

    // The UI no longer judges Skills: a disabled one is sent and rejected by the Agent.
    let id = submit_pasted(&mut model, &mut rx, "/hidden");
    model.fail_published(
        id,
        crate::agent::protocol::SubmissionError::SkillNotUserInvocable("hidden".into()).into(),
    );

    assert_eq!(model.composer_text(), "/hidden");
    assert!(activity_text(&model).contains("does not allow"));
    assert_no_exception_in_status_bar(&model);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(
        matches!(rx.try_recv(), Ok(Command::SubmitComposer { .. })),
        "the Composer is editable and submittable again"
    );
}

#[test]
fn results_for_other_submissions_change_nothing() {
    use crate::agent::protocol::AcceptedSubmission;
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    let stale = uuid::Uuid::new_v4();

    accept(&mut model, stale, AcceptedSubmission::UserTurn);
    model.fail_published(
        stale,
        crate::agent::protocol::AgentError::Other("late failure".into()),
    );

    assert_eq!(model.composer_text(), "hello");
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err(), "still awaiting the real answer");
    accept(&mut model, id, AcceptedSubmission::UserTurn);
    assert_eq!(model.composer_text(), "");
}

#[test]
fn mode_picker_includes_modes_and_starts_on_current_mode() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model
        .selection_metadata
        .modes
        .push(ModeCatalogEntry::new("review", "Review"));
    model.selection_metadata.current_mode = "plan".to_string();

    model.update(UiMsg::OpenPicker(PickerKind::Modes));

    let rows = rendered_picker(&mut model);
    let positions: Vec<_> = ["Code", "Plan", "Review"]
        .iter()
        .map(|label| {
            rows.iter()
                .position(|row| row.contains(label))
                .unwrap_or_else(|| panic!("{label} row visible in the picker:\n{rows:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "modes must list in catalog order:\n{rows:?}"
    );
    assert!(
        rows[positions[1]].starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "the current mode (plan) must start selected:\n{rows:?}"
    );
}

#[test]
fn mode_selection_sends_set_mode_and_waits_for_acknowledgement() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Modes));
    model.update(UiMsg::PickerMoveNext);

    model.update(UiMsg::PickerSelect);

    assert_eq!(rx.try_recv().unwrap(), Command::SetMode("plan".to_string()));
    assert!(
        !frame_text(&mut model).contains("prompt mode"),
        "PickerSelect must close the mode picker"
    );
    assert_eq!(model.current_mode(), "code");

    model.update_published(|session| session.live_mut().set_mode("plan"));

    assert_eq!(model.current_mode(), "plan");
}

#[test]
fn cycle_mode_sends_next_mode_without_submitting_composer_text() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::CycleMode);

    assert_eq!(rx.try_recv().unwrap(), Command::SetMode("plan".to_string()));
    assert!(rx.try_recv().is_err());
    assert_eq!(model.current_mode(), "code");
}

#[test]
fn cycle_mode_wraps_around_to_first_mode() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.selection_metadata.current_mode = "plan".to_string();

    model.update(UiMsg::CycleMode);

    assert_eq!(rx.try_recv().unwrap(), Command::SetMode("code".to_string()));
}

#[test]
fn cycle_mode_is_ignored_while_picker_is_open() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Modes));
    let before = frame_text(&mut model);

    model.update(UiMsg::CycleMode);

    assert!(rx.try_recv().is_err());
    assert_eq!(
        frame_text(&mut model),
        before,
        "CycleMode must be a no-op while the mode picker is open"
    );
}

#[test]
fn command_picker_runs_a_builtin_at_once_and_the_agent_opens_its_modal() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    for (query, text, picker, marker) in [
        ("mod", "/model", UiPicker::Models, "openai/gpt-5.5"),
        (
            "theme",
            "/theme",
            UiPicker::Themes,
            "Catppuccin Mocha theme",
        ),
    ] {
        let (mut model, mut rx) = sink_model();
        model.update_published(|session| session.set_model("openai/gpt-5.5".parse().unwrap()));
        let closed = rendered_picker(&mut model);
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in query.chars() {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        let Command::SubmitComposer {
            submission_id,
            text: sent,
        } = rx
            .try_recv()
            .expect("a built-in is submitted by the picker")
        else {
            panic!("submission")
        };
        assert_eq!(sent, text);
        assert!(rx.try_recv().is_err(), "exactly one command");
        assert_eq!(model.composer_text(), "", "{text}: no draft was typed");
        assert_eq!(
            rendered_picker(&mut model),
            closed,
            "{text}: nothing opened yet"
        );

        accept(
            &mut model,
            submission_id,
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)),
        );
        let rows = rendered_picker(&mut model);
        assert_ne!(rows, closed, "{text}: a picker opened");
        assert!(rows.join("\n").contains(marker), "{rows:?}");
    }
}

#[test]
fn file_reference_search_state_starts_a_new_worker_after_idle_shutdown() {
    let mut state = FileReferenceSearchState::default();

    assert!(state.enqueue(1, PathBuf::from("first")));
    assert!(state.running);
    assert!(!state.enqueue(2, PathBuf::from("latest")));
    assert_eq!(state.take_or_stop(), Some((2, PathBuf::from("latest"))));
    assert!(state.running);
    assert_eq!(state.take_or_stop(), None);
    assert!(!state.running);

    assert!(state.enqueue(3, PathBuf::from("next")));
    assert_eq!(state.take_or_stop(), Some((3, PathBuf::from("next"))));
}

#[test]
fn file_reference_search_worker_releases_liveness_after_panic() {
    let state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
    assert!(state.lock().unwrap().enqueue(1, PathBuf::from("first")));

    let worker_state = state.clone();
    let result = std::panic::catch_unwind(move || {
        let _worker = FileReferenceSearchWorker {
            state: worker_state,
        };
        panic!("simulated file reference scanner panic");
    });

    assert!(result.is_err());
    let mut state = state.lock().unwrap();
    assert!(!state.running);
    assert!(state.enqueue(2, PathBuf::from("replacement")));
}

#[test]
fn command_picker_help_opens_a_read_only_modal_that_hides_the_composer() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerSelect);
    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help");
    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );

    let help = rendered_picker(&mut model);
    assert!(
        help.iter().any(|row| row.contains("? for help menu")),
        "/help must open the read-only Help Modal:\n{help:?}"
    );

    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerAppend('m'));

    assert_eq!(
        rendered_picker(&mut model),
        help,
        "the Help Modal ignores navigation and query input"
    );

    model.update(UiMsg::PickerSelect);
    assert!(
        !frame_text(&mut model).contains("? for help menu"),
        "PickerSelect must close the Help Modal"
    );
}

#[test]
fn a_modal_hides_the_composer_and_returns_the_draft_untouched_on_close() {
    for close in [
        tuirealm::event::Key::Esc,
        tuirealm::event::Key::Enter,
        tuirealm::event::Key::Char('q'),
        tuirealm::event::Key::Char('?'),
    ] {
        let (mut model, mut rx) = sink_model();
        paste_text(&mut model, "fix this");
        model.open_picker(PickerKind::Help);

        let frame = frame_text(&mut model);
        assert!(frame.contains("Help"), "{close:?}: titled\n{frame}");
        assert!(frame.contains("Esc to close"), "{close:?}\n{frame}");
        assert!(
            !frame.contains("fix this"),
            "{close:?}: the Composer is hidden\n{frame}"
        );

        type_text(&mut model, "x");
        assert_eq!(
            model.composer_text(),
            "fix this",
            "{close:?}: keys go to the Modal"
        );

        send_key(&mut model, close);
        assert!(
            !frame_text(&mut model).contains("Esc to close"),
            "{close:?}"
        );
        assert_eq!(model.composer_text(), "fix this", "{close:?}");
        assert!(frame_text(&mut model).contains("fix this"), "{close:?}");
        assert!(rx.try_recv().is_err(), "{close:?}: closing sends nothing");
    }
}

#[test]
fn every_modal_is_titled_and_hides_the_composer() {
    for (kind, title) in [
        (PickerKind::Models, "Models"),
        (PickerKind::Modes, "Modes"),
        (PickerKind::Themes, "Themes"),
    ] {
        let (mut model, _rx) = sink_model();
        paste_text(&mut model, "my draft");
        model.open_picker(kind);

        let frame = frame_text(&mut model);
        assert!(frame.contains(title), "{title}\n{frame}");
        assert!(frame.contains("Esc to close"), "{title}\n{frame}");
        assert!(!frame.contains("my draft"), "{title}\n{frame}");

        send_key(&mut model, tuirealm::event::Key::Esc);
        assert!(frame_text(&mut model).contains("my draft"), "{title}");
    }
}

#[test]
fn backspace_on_an_empty_command_query_dismisses_the_picker() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/");
    assert!(frame_text(&mut model).contains("Show available commands"));

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "");
    assert!(!frame_text(&mut model).contains("Show available commands"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn backspace_only_dismisses_the_command_picker_once_the_query_is_empty() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "abc");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/he");

    send_key(&mut model, tuirealm::event::Key::Backspace);
    send_key(&mut model, tuirealm::event::Key::Backspace);
    assert_eq!(model.composer_text(), "/ abc");
    assert!(frame_text(&mut model).contains("Show available commands"));

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "abc", "the draft comes back");
    assert!(!frame_text(&mut model).contains("Show available commands"));
}

#[test]
fn help_picker_renders_minimal_shortcuts_only() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Help));

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    let rendered = terminal
        .terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains("! for bash mode"));
    assert!(rendered.contains("/ for commands"));
    assert!(rendered.contains("@ for file paths"));
    assert!(rendered.contains("? for help menu"));
    assert!(!rendered.contains("/clear"));
    assert!(!rendered.contains("/model"));
}

#[test]
fn unknown_slash_submission_is_sent_raw() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::SubmitComposer("/unknown".to_string()));

    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "/unknown"
    ));
}

#[test]
fn command_picker_unknown_query_commits_editable_text_without_submitting() {
    let (mut model, mut rx) = sink_model();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    for ch in ['u', 'n', 'k', 'n', 'o', 'w', 'n'] {
        model.update(UiMsg::PickerAppend(ch));
    }
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "/unknown");
    assert!(
        rx.try_recv().is_err(),
        "an unmatched query is not submitted"
    );
    assert!(
        !frame_text(&mut model).contains("/help"),
        "committing must close the picker"
    );
}

#[test]
fn slash_picker_previews_the_highlighted_row_and_escape_restores_the_draft() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "/");

    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "/clear ");

    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.composer_text(), "");
    assert!(
        !frame_text(&mut model).contains("Show available commands"),
        "Escape closes the picker"
    );
    assert!(rx.try_recv().is_err(), "browsing sends nothing");
}

#[test]
fn picker_builtin_runs_without_the_draft_and_the_draft_survives() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    paste_text(&mut model, "fix the parser");
    send_key(&mut model, tuirealm::event::Key::Home);

    type_text(&mut model, "/he");
    assert_eq!(model.composer_text(), "/he fix the parser");
    send_key(&mut model, tuirealm::event::Key::Enter);

    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help", "only the built-in is sent");
    assert!(rx.try_recv().is_err());
    assert_eq!(model.composer_text(), "fix the parser");

    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    assert_eq!(
        model.composer_text(),
        "fix the parser",
        "acceptance must not clear a draft the picker never sent"
    );
    send_key(&mut model, tuirealm::event::Key::Char('q'));
    assert_eq!(model.composer_text(), "fix the parser");
    assert!(frame_text(&mut model).contains("fix the parser"));
}

#[test]
fn a_failed_picker_builtin_keeps_the_draft_and_unlocks_the_composer() {
    let (mut model, mut rx) = sink_model();
    paste_text(&mut model, "keep me");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/he");
    send_key(&mut model, tuirealm::event::Key::Enter);
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("submission")
    };

    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("nope".into()),
    );

    assert_eq!(model.composer_text(), "keep me");
    type_text(&mut model, "!");
    assert_eq!(model.composer_text(), "!keep me");
}

#[test]
fn escape_restores_the_draft_with_the_cursor_at_the_start() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "foo");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/x");
    assert_eq!(model.composer_text(), "/x foo");

    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.composer_text(), "foo");
    type_text(&mut model, "Y");
    assert_eq!(model.composer_text(), "Yfoo");
}

#[test]
fn unmatched_slash_query_stays_editable_after_enter() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/zzz");
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(model.composer_text(), "/zzz");
    type_text(&mut model, "x");
    assert_eq!(model.composer_text(), "/zzzx");
    assert!(rx.try_recv().is_err());
}

#[test]
fn slash_in_a_multiline_draft_is_ordinary_text() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "a\nb");
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "a\nb/");
    assert!(
        !frame_text(&mut model).contains("Show available commands"),
        "no command picker opens inside multiline text"
    );
}

#[test]
fn model_selection_sends_set_model() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerMovePrevious);
    model.update(UiMsg::PickerSelect);

    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openai/gpt-5.6-luna".parse().unwrap())
    );
    // The picker listed the old model; the Status Bar now shows the pending one.
    let frame = frame_text(&mut model);
    assert!(
        !frame.contains("custom/model"),
        "PickerSelect must close the model picker"
    );
    assert!(frame.contains("openai/gpt-5.6-luna"));
}

#[test]
fn theme_selection_changes_live_theme_state() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Themes));
    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
    assert!(
        !frame_text(&mut model).contains("Catppuccin Mocha theme"),
        "PickerSelect must close the theme picker"
    );
}

#[test]
fn current_selection_marker_appears_in_model_and_theme_row_data() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(Session::with_settings(CallSettings::with_model(
        "openrouter/custom/model".parse().unwrap(),
    )));

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    let models = rendered_picker(&mut model);
    assert!(
        models
            .iter()
            .any(|row| row.contains("custom/model") && row.contains("[current]")),
        "the current model row must be marked [current]:\n{models:?}"
    );

    model.apply_theme("catppuccin");
    model.update(UiMsg::OpenPicker(PickerKind::Themes));
    let themes = rendered_picker(&mut model);
    assert!(
        themes
            .iter()
            .any(|row| row.contains("Catppuccin Mocha theme") && row.contains("[current]")),
        "the current theme row must be marked [current]:\n{themes:?}"
    );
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
    assert_eq!(composer_borders.color, model.theme.accent);

    // The mounted Status Bar ("  Model: ", secondary) and Mode Line ("  ⏵⏵ code mode", accent)
    // carry the new theme's colours; column 2 is the first drawn cell after the indent.
    let drawn_fg = |id: Id, model: &mut Model<RealmTerminal>| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| model.app.view(&id, frame, frame.area()))
            .unwrap();
        terminal.backend().buffer()[(2, 0)].fg
    };
    assert_eq!(
        drawn_fg(Id::StatusBar, &mut model),
        model.theme.secondary.fg.unwrap()
    );
    assert_eq!(drawn_fg(Id::ModeLine, &mut model), model.theme.accent);
}

#[test]
fn model_picker_select_preserves_current_selection_by_default() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerSelect);

    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openai/custom/model".parse().unwrap())
    );
}

#[test]
fn theme_picker_select_preserves_current_selection_by_default() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::resolve("catppuccin")))
            .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Themes));
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
}

#[test]
fn reopening_model_picker_before_snapshot_uses_pending_selection() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerMovePrevious);
    model.update(UiMsg::PickerSelect);
    model.update(UiMsg::OpenPicker(PickerKind::Models));

    let rows = rendered_picker(&mut model);
    let current_row = rows
        .iter()
        .find(|row| row.contains("[current]"))
        .expect("a current row is shown");
    assert!(
        current_row.contains("openai/gpt-5.6-luna"),
        "the pending selection must be marked current before any snapshot arrives:\n{rows:?}"
    );
    assert!(
        current_row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "the picker must reopen with the pending selection highlighted:\n{rows:?}"
    );
}

#[test]
fn failed_model_send_does_not_set_pending_selection() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(rx);
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            auth_source: String::new(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerMovePrevious);
    model.update(UiMsg::PickerSelect);
    model.update(UiMsg::OpenPicker(PickerKind::Models));

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter()
            .any(|row| row.contains("custom/model") && row.contains("[current]")),
        "a failed send must not change which model is marked current:\n{rows:?}"
    );
}
#[test]
fn shell_approval_replaces_composer_and_sends_only_approval_commands() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let first_id = uuid::Uuid::new_v4();
    let second_id = uuid::Uuid::new_v4();
    let session = session_awaiting(
        Session::default(),
        vec![
            awaiting_item(
                first_id,
                "Run shell command",
                serde_json::json!({"command":"printf first","timeout_ms":50,"workspace_root":"/workspace","shell":"/bin/sh"}),
                None,
            ),
            awaiting_item(
                second_id,
                "Run shell command",
                serde_json::json!({"command":"printf second","timeout_ms":120_000,"workspace_root":"/workspace","shell":"/bin/sh"}),
                None,
            ),
        ],
    );
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();

    model.publish(session.clone());
    model.update(UiMsg::SubmitComposer("must not enqueue".to_string()));
    model.update(UiMsg::Decide(first_id, Decision::Approve { note: None }));

    assert_eq!(model.app.focus(), Some(&Id::Approval));
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SessionCommand {
            session_id: session.id(),
            command: Box::new(Command::ToolApproval {
                tool_item_id: first_id,
                decision: Decision::Approve { note: None },
            })
        }
    );
    assert!(rx.try_recv().is_err());

    // Each decision takes effect on its own, with no confirm step: the decided call shows as
    // sent while the other one stays open.
    let next = frame_text(&mut model);
    assert!(next.contains("Sent; waiting for the agent"), "{next}");
    model.update(UiMsg::Decide(second_id, Decision::Deny { note: None }));
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SessionCommand {
            session_id: session.id(),
            command: Box::new(Command::ToolApproval {
                tool_item_id: second_id,
                decision: Decision::Deny { note: None },
            })
        }
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn shell_approval_surface_renders_agent_context_without_the_startup_warning() {
    let terminal = TestBackendTerminal::new(80, 24);
    let tool_item_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let waiting = |id| {
        session_awaiting(
            base.clone(),
            vec![awaiting_item(
                id,
                "Run shell command",
                serde_json::json!({"command":"printf hello","timeout_ms":50,"workspace_root":"/agent-workspace","shell":"/bin/agent-shell"}),
                Some(crate::tool::ShellApproval {
                    command: "printf hello".into(),
                    offer: Vec::new(),
                }),
            )],
        )
    };
    let session = waiting(tool_item_id);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    let screen = |model: &mut Model<TestBackendTerminal>| {
        model.draw();
        model
            .terminal
            .as_ref()
            .unwrap()
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };

    model.publish(session.clone());
    let first_render = screen(&mut model);
    assert!(first_render.contains("printf hello"));
    assert!(first_render.contains("Timeout: 50 ms"));
    assert!(first_render.contains("Workspace Root: /agent-workspace"));
    assert!(first_render.contains("Shell: /bin/agent-shell -c"));
    // The authority warning lives in the startup banner, never in a prompt.
    assert!(!first_render.contains("unsandboxed"));
}

/// A Session with one tool of `name` in a Streaming turn (Running) or a Finalized one (Completed).
fn session_with_tool(base: &Session, name: &str, tool_id: uuid::Uuid, running: bool) -> Session {
    let mut session = base.clone();
    let item = if running {
        ToolItem::fixture(
            name,
            r#"{"command":"printf hello","timeout_ms":50}"#,
            ToolItemStatus::Running,
            None,
        )
    } else {
        ToolItem::fixture(
            name,
            r#"{"command":"printf hello","timeout_ms":50}"#,
            ToolItemStatus::Completed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "final".to_string(),
            )),
        )
    };
    let status = if running {
        TurnStatus::Streaming
    } else {
        TurnStatus::Finalized
    };
    session.turns_mut_for_test().clear();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        status,
        vec![Item::Tool(item.with_id(tool_id))],
    ));
    session
}

/// Publishes `settled` the way the Agent does: same Session, progress pruned.
fn settle_published(model: &mut Model<FakeTerminal>, settled: Session, tool_id: uuid::Uuid) {
    model.update_published(|session| {
        let live = session.live().clone();
        *session = settled;
        *session.live_mut() = live;
        session.live_mut().prune_tool_progress(tool_id);
    });
}

/// The text of the live tail the Stream Section would show at the current layout.
fn live_text<T: MisoTerminal>(model: &Model<T>) -> String {
    let remaining = model.stream.borrow().live_line_count();
    let height = model.terminal.as_ref().map_or(u16::MAX, |terminal| {
        let (width, height) = terminal.size().unwrap_or((80, 24));
        model
            .todo_layout_metrics(width, height, remaining)
            .stream_height
    });
    let tail = crate::ui::views::projection::visible_tail(
        model.stream.borrow().rendered(),
        model.stream.borrow().committed_line_cursor(),
        height,
    );
    let text = tail
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    SafeText::from_raw(&text).as_str().to_string()
}

fn test_model() -> Model<FakeTerminal> {
    Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap()
}

#[test]
fn live_shell_output_renders_while_the_tool_is_running_and_disappears_when_it_settles() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "shell", tool_id, true));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "live-output-marker".into(),
                data: None,
            },
        )
    });
    assert!(live_text(&model).contains("live-output-marker"));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "second-marker".into(),
                data: None,
            },
        )
    });
    let frame = live_text(&model);
    assert!(frame.contains("second-marker"), "{frame}");
    assert!(!frame.contains("live-output-marker"), "{frame}");

    settle_published(
        &mut model,
        session_with_tool(&base, "shell", tool_id, false),
        tool_id,
    );
    let frame = live_text(&model);
    assert!(!frame.contains("second-marker"), "{frame}");
}

#[test]
fn progress_left_in_the_live_state_is_not_shown_for_a_settled_tool() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "shell", tool_id, true));
    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "stale-marker".into(),
                data: None,
            },
        )
    });
    let settled = session_with_tool(&base, "shell", tool_id, false);
    model.update_published(|session| {
        let live = session.live().clone();
        *session = settled;
        *session.live_mut() = live;
    });

    assert!(!live_text(&model).contains("stale-marker"));
}

#[test]
fn generic_progress_renders_its_text_while_running() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "remote_action", tool_id, true));
    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "generic-marker".into(),
                data: Some(Box::new(serde_json::json!({"chunks": []}))),
            },
        )
    });

    assert!(live_text(&model).contains("generic-marker"));
}

/// A `question` call waiting for the user's answer.
fn asked_item(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[{"id":"a","question":"Choose language", "options":[{"label":"Rust"}]}]}).to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

/// Shows a question the way the agent does: a root snapshot whose completed response holds a
/// `question` call waiting for the user.
fn present_question<T: MisoTerminal>(model: &mut Model<T>) -> crate::agent::protocol::QuestionId {
    let base = model
        .agent
        .borrow()
        .select(Session::clone)
        .unwrap_or_default();
    let tool_item_id = uuid::Uuid::new_v4();
    let session = session_awaiting(base, vec![asked_item(tool_item_id)]);
    let id = crate::agent::protocol::QuestionId {
        session_id: session.id(),
        tool_item_id,
    };
    model.publish(session);
    id
}

/// The snapshot that follows the user's answer: the question call is completed.
fn complete_question<T: MisoTerminal>(
    model: &mut Model<T>,
    id: crate::agent::protocol::QuestionId,
) {
    settle_question(
        model,
        id,
        crate::tool::ToolResult::Completed {
            output: crate::tool::ToolOutput::from("answered"),
        },
    );
}

/// The snapshot that follows an interrupt: the question call is withdrawn.
fn withdraw_question<T: MisoTerminal>(
    model: &mut Model<T>,
    id: crate::agent::protocol::QuestionId,
) {
    settle_question(
        model,
        id,
        crate::tool::ToolResult::from_execution(Err(crate::tool::ToolError::cancelled()), true),
    );
}

fn settle_question<T: MisoTerminal>(
    model: &mut Model<T>,
    id: crate::agent::protocol::QuestionId,
    result: crate::tool::ToolResult,
) {
    let mut session = model.agent.borrow().select(Session::clone).unwrap();
    session
        .settle_provider_tool(id.tool_item_id, result)
        .unwrap();
    model.publish(session);
}

fn question_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
    // The prompt only acts on keys once it has been drawn, as in the running UI.
    model.draw();
    let msg =
        model
            .app
            .get_component_mut(&Id::Question)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code,
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());
}

#[test]
fn root_question_is_visible_during_child_inspection_and_restores_focus() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    let id = present_question(&mut harness.model);
    // The question shows over the inspector and has the keyboard.
    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Question));
    assert!(frame.contains("Choose language"), "{frame}");
    complete_question(&mut harness.model, id);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.frame();
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn a_question_over_a_draft_takes_the_keyboard_and_gives_it_back() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(todo_session(20));
    model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let scrolled = rendered_todos(&mut model);
    assert!(scrolled[0].contains("Full"), "{scrolled:?}");
    assert_ne!(scrolled, top, "PageTodos must move the rows");

    send_key(&mut model, tuirealm::event::Key::Char('x'));
    let base = model
        .agent
        .borrow()
        .select(Session::clone)
        .unwrap_or_default();
    let id = present_question(&mut model);
    // The question is not drawn over the full todo view; it has the keyboard, the draft waits.
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert_eq!(model.composer_text(), "x");
    // A call needing approval joins the response that holds the question: approvals come first.
    let waiting_id = uuid::Uuid::new_v4();
    model.publish(session_awaiting(
        base.clone(),
        vec![asked_item(id.tool_item_id), simple_call(waiting_id, "Run")],
    ));
    let frame = frame_text(&mut model);
    assert!(frame.contains("Approve"), "{frame}");
    assert!(!frame.contains("── Question "), "{frame}");
    // Once nothing is left to approve, the question is next.
    model.publish(session_awaiting(base, vec![asked_item(id.tool_item_id)]));
    let frame = frame_text(&mut model);
    assert!(frame.contains("── Question "), "{frame}");
    assert!(!frame.contains("Approve"), "{frame}");
    assert_eq!(model.app.focus(), Some(&Id::Question));
    complete_question(&mut model, id);
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert_eq!(model.composer_text(), "x");
}

#[test]
fn question_focus_survives_delayed_composer_acknowledgment() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.update(UiMsg::SubmitComposer("sent".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer")
    };
    present_question(&mut model);
    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.app.focus(), Some(&Id::Question));
}

/// The Agent publishes that its reply to question `id` was not applied.
fn fail_question_published(
    model: &mut Model<FakeTerminal>,
    id: crate::agent::protocol::QuestionId,
    error: crate::agent::protocol::AgentError,
) {
    model.update_published(|session| {
        session.live_mut().fail_prompt(
            crate::agent::types::PromptKey {
                session_id: id.session_id,
                tool_item_id: id.tool_item_id,
            },
            PromptFailure::Question(error),
        );
    });
}

#[test]
fn question_submission_is_correlated_locked_and_retained_on_failure() {
    use crate::agent::protocol::{AgentError, QuestionResponse};
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<FakeTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();
    let id = present_question(&mut model);
    question_key(&mut model, tuirealm::event::Key::Tab);
    question_key(&mut model, tuirealm::event::Key::Char('é'));
    question_key(&mut model, tuirealm::event::Key::Enter);
    let Command::QuestionResponse(response) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(response.id, id);
    // The note travels with the answer.
    assert!(
        matches!(&response.reply, crate::agent::question::QuestionReply::Answered { answers }
        if answers["a"] == crate::agent::question::QuestionSelection::Option {
            option_index: 0,
            note: Some("é".into()),
        })
    );
    // A second reply while the first is in flight is dropped.
    model.update(UiMsg::QuestionReply(response.clone()));
    assert!(rx.try_recv().is_err());
    // A snapshot that still shows the question keeps its prompt.
    let current = model.agent.borrow().select(Session::clone).unwrap();
    model.publish(current);
    assert_eq!(model.app.focus(), Some(&Id::Question));
    // A reply the agent refused offers the question again with the same answers.
    fail_question_published(&mut model, id, AgentError::Other("save failed".into()));
    model.draw();
    question_key(&mut model, tuirealm::event::Key::Enter);
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::QuestionResponse(QuestionResponse {
            id,
            reply: response.reply
        })
    );
    complete_question(&mut model, id);
    assert_eq!(model.app.focus(), Some(&Id::Composer));
}

#[test]
fn question_disconnect_keeps_the_question_without_success_or_quit() {
    let mut model = Model::<FakeTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    present_question(&mut model);
    question_key(&mut model, tuirealm::event::Key::Tab);
    question_key(&mut model, tuirealm::event::Key::Char('x'));
    model.disconnect_agent();
    assert!(!model.quit);
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    // The first Esc only leaves the note; the second declines, and with the agent gone that
    // dismisses the question locally.
    question_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert!(frame_text(&mut model).contains("── Question "));
    question_key(&mut model, tuirealm::event::Key::Esc);
    assert!(!frame_text(&mut model).contains("── Question "));
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    model.interrupt(InterruptSource::CtrlC);
    model.interrupt(InterruptSource::CtrlC);
    assert!(model.quit);
}

#[test]
fn session_render_cache_survives_height_only_changes_and_updates_on_new_content() {
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    let cached_turn = session
        .create_pending_user_turn(UserMessage::new("Cache me"))
        .unwrap();
    model.publish(session.clone());
    for _ in 0..3 {
        model.draw();
    }
    // A rebuild replaces the cached `Arc`, so pointer identity is the
    // observable "was this re-rendered" signal (no `#[cfg(test)]` counter).
    let cached = |model: &Model<FakeTerminal>| Arc::clone(model.stream.borrow().rendered());
    let built = cached(&model);
    // Idle ticks and a screen-height-only change leave the rendered content
    // untouched: the cache is keyed on width/theme/thinking-tick, not height.
    for _ in 0..3 {
        // An idle Session animates nothing, so the phase moving does not re-render it.
        clock.advance(Duration::from_millis(250));
        model.draw();
    }
    model.composer_changed(3);
    model.terminal.as_mut().unwrap().screen_height = Some(12);
    model.draw();
    assert!(
        Arc::ptr_eq(&built, &cached(&model)),
        "idle ticks and a height-only change must not re-render the session"
    );
    // Width and theme each rebuild it, through the
    // real `Model` wiring of the Stream Section's inputs.
    model.terminal.as_mut().unwrap().width = 30;
    model.draw();
    let after_width = cached(&model);
    assert!(
        !Arc::ptr_eq(&built, &after_width),
        "a width change rebuilds"
    );
    model.apply_theme("catppuccin");
    model.draw();
    let after_theme = cached(&model);
    assert!(
        !Arc::ptr_eq(&after_width, &after_theme),
        "a theme change rebuilds"
    );
    session.mark_user_turn_ready(cached_turn).unwrap();
    session
        .create_pending_user_turn(UserMessage::new("New content"))
        .unwrap();
    model.publish(session);
    assert!(live_text(&model).contains("New content"));
    let mut thinking = Session::default();
    thinking
        .turns_mut_for_test()
        .push(assistant_turn_with_thinking(
            "Thinking",
            "",
            TurnStatus::Streaming,
        ));
    model.publish(thinking);
    let old = live_text(&model);
    clock.advance(Duration::from_millis(250));
    model.draw();
    assert_ne!(
        live_text(&model),
        old,
        "a thinking tick change must reproject the live text"
    );
}

#[test]
fn question_disconnect_unlocks_pending_reply_for_local_ctrl_c_dismissal() {
    let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<FakeTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(commands),
    )
    .unwrap();
    present_question(&mut model);
    question_key(&mut model, tuirealm::event::Key::Enter);
    assert!(matches!(rx.try_recv(), Ok(Command::QuestionResponse(_))));
    drop(rx);
    model.disconnect_agent();
    let message =
        model
            .app
            .get_component_mut(&Id::Question)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('c'),
                    modifiers: tuirealm::event::KeyModifiers::CONTROL,
                },
            ));
    model.process_realm_messages(message.into_iter().collect());
    assert!(!frame_text(&mut model).contains("── Question "));
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
}

#[test]
fn question_panel_stays_shown_during_resizing_and_updates() {
    let terminal = FakeTerminal {
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let tool_item_id = uuid::Uuid::new_v4();
    let session = session_awaiting(todo_session(20), vec![asked_item(tool_item_id)]);
    let id = crate::agent::protocol::QuestionId {
        session_id: session.id(),
        tool_item_id,
    };
    model.publish(session);
    for (width, height) in [(80, 24), (30, 24), (30, 12)] {
        model.terminal.as_mut().unwrap().width = width;
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        // Snapshots keep arriving while the question waits; each still holds it.
        let current = model.agent.borrow().select(Session::clone).unwrap();
        model.publish(current);
        model.update(UiMsg::Tick);
        model.draw();
        let rendered: String = model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Choose language"));
        assert_eq!(model.app.focus(), Some(&Id::Question));
    }
    withdraw_question(&mut model, id);
    assert_eq!(model.app.focus(), Some(&Id::Composer));
}
#[test]
fn question_replacement_session_rejects_obsolete_events() {
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let old_id = present_question(&mut model);
    model.publish(Session::default());
    assert!(!frame_text(&mut model).contains("── Question "));
    let new_id = present_question(&mut model);
    let current = model.agent.borrow().select(Session::clone).unwrap();
    model.publish(current);
    fail_question_published(
        &mut model,
        old_id,
        crate::agent::protocol::AgentError::Other("stale".into()),
    );
    assert!(frame_text(&mut model).contains("── Question "));
    assert_eq!(model.app.focus(), Some(&Id::Question));
    question_key(&mut model, tuirealm::event::Key::Enter);
    assert!(matches!(rx.try_recv(), Ok(Command::QuestionResponse(r)) if r.id == new_id));
}

#[test]
fn question_command_disconnect_and_dismissal_never_send_cancel() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();
    let id = present_question(&mut model);
    frame_text(&mut model);
    question_key(&mut model, tuirealm::event::Key::Esc);
    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::QuestionResponse(QuestionResponse {
            reply: crate::agent::question::QuestionReply::Declined {},
            ..
        })
    ));
    assert!(rx.try_recv().is_err());
    complete_question(&mut model, id);
    present_question(&mut model);
    drop(rx);
    question_key(&mut model, tuirealm::event::Key::Enter);
    assert_eq!(model.app.focus(), Some(&Id::Question));
}

fn inserted_text(model: &Model<FakeTerminal>) -> String {
    model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(|line| line.to_string().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_child_only_publish_inserts_nothing_and_leaves_the_root_frame_unchanged() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::default();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    let root_id = harness.root(root.clone());
    let inserted_before = inserted_text(&harness.model);
    let rendered_before = Arc::clone(harness.model.stream.borrow().rendered());
    let live_before = live_text(&harness.model);

    harness.child(root_id, viewport_child(&root, "Reviewer"));

    assert_eq!(inserted_text(&harness.model), inserted_before);
    assert!(Arc::ptr_eq(
        &rendered_before,
        harness.model.stream.borrow().rendered()
    ));
    assert_eq!(live_text(&harness.model), live_before);
}

/// The tail the Stream Component holds for the section and the area the frame gives it now. A
/// tail cut again is a new `Arc`.
fn stream_tail(model: &mut Model<FakeTerminal>) -> Arc<[Line<'static>]> {
    let remaining = model.stream.borrow().live_line_count();
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let height = model
        .todo_layout_metrics(width, height, remaining)
        .stream_height;
    model
        .component_mut::<Stream>(Id::Stream)
        .unwrap()
        .tail(height)
}

#[test]
fn a_child_only_publish_does_not_re_plan_or_re_cut_the_root_stream_section() {
    let mut model = test_model();
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    root.turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());
    let before = frame_text(&mut model);
    let rendered = Arc::clone(model.stream.borrow().rendered());
    let tail = stream_tail(&mut model);

    let mut updated = child;
    updated.start_assistant_turn().unwrap();
    updated.append_response_text("distinctive marker text");
    model.publish_child(updated);
    let after = frame_text(&mut model);

    assert!(after.contains("distinctive marker text"), "{after}");
    assert!(Arc::ptr_eq(&rendered, model.stream.borrow().rendered()));
    assert!(
        Arc::ptr_eq(&stream_tail(&mut model), &tail),
        "the root tail is not cut again"
    );
    let stream_rows = |frame: &str| frame.lines().take(3).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(stream_rows(&before), stream_rows(&after));
}

#[test]
fn scrollback_receives_each_stable_line_once_across_resize_theme_change_and_the_inspector() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 60,
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "STABLEONE alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        TurnStatus::Finalized,
    ));
    root.turns_mut_for_test().push(assistant_turn(
        "STABLETWO alpha beta gamma delta epsilon zeta eta theta iota kappa\nSTABLETHREE alpha beta gamma delta epsilon zeta\npartial",
        TurnStatus::Streaming,
    ));
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));

    let mut inserted = inserted_text(&harness.model);
    // History only grows: each step must leave the earlier lines as they were.
    let mut check = |harness: &UiHarness| {
        let now = inserted_text(&harness.model);
        assert!(now.starts_with(&inserted), "{inserted:?} then {now:?}");
        for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
            assert!(now.matches(marker).count() <= 1, "{marker}: {now}");
        }
        inserted = now;
    };
    harness.model.terminal.as_mut().unwrap().width = 25;
    harness.frame();
    check(&harness);
    harness.model.apply_theme("catppuccin");
    harness.frame();
    check(&harness);
    harness.open_agents_tab();
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);
    harness.model.terminal.as_mut().unwrap().width = 70;
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);

    let history = inserted_text(&harness.model);
    for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
        assert_eq!(history.matches(marker).count(), 1, "{marker}: {history}");
    }
    assert_eq!(history.matches("partial").count(), 0, "{history}");
}

#[test]
fn stable_lines_are_inserted_once_over_many_publishes() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("first", TurnStatus::Finalized));
    harness.root(session.clone());
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }
    session
        .turns_mut_for_test()
        .push(assistant_turn("second", TurnStatus::Finalized));
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }

    let history = inserted_text(&harness.model);
    assert_eq!(history.matches("first").count(), 1, "{history}");
    assert_eq!(history.matches("second").count(), 1, "{history}");
}

#[test]
fn a_theme_change_re_renders_the_transcript_without_committing_it_again() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    session
        .turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(session);
    let inserted_before = inserted_text(&model);
    let rendered_before = Arc::clone(model.stream.borrow().rendered());
    assert!(inserted_before.contains("done"));

    model.apply_theme("catppuccin");
    model.draw();

    assert!(!Arc::ptr_eq(
        &rendered_before,
        model.stream.borrow().rendered()
    ));
    assert_eq!(inserted_text(&model), inserted_before);
}

#[test]
fn view_does_not_replan_the_stream_section() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Streaming));
    model.publish(session);
    let rendered = Arc::clone(model.stream.borrow().rendered());

    model.terminal.as_mut().unwrap().width = 30;
    model.read_terminal_size();
    model.view().unwrap();
    assert!(Arc::ptr_eq(&rendered, model.stream.borrow().rendered()));

    model.prepare_frame();
    assert!(!Arc::ptr_eq(&rendered, model.stream.borrow().rendered()));
}

#[test]
fn resize_between_commits_never_duplicates_or_drops_scrollback() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let long =
        |tag: &str| format!("{tag} alpha beta gamma delta epsilon zeta eta theta iota kappa");
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn(&long("first")));
    session
        .turns_mut_for_test()
        .push(assistant_turn(&long("reply-one"), TurnStatus::Finalized));
    model.publish(session.clone());

    // Narrower, then continue with a new turn: only the new turn may be inserted.
    model.terminal.as_mut().unwrap().width = 16;
    session
        .turns_mut_for_test()
        .push(user_turn(&long("second")));
    session
        .turns_mut_for_test()
        .push(assistant_turn(&long("reply-two"), TurnStatus::Finalized));
    model.publish(session.clone());

    // Wider, with a streaming answer whose completed lines are stable.
    model.terminal.as_mut().unwrap().width = 70;
    session.turns_mut_for_test().push(user_turn(&long("third")));
    session.turns_mut_for_test().push(assistant_turn(
        "stream-line-one\nstream-line-two\npartial",
        TurnStatus::Streaming,
    ));
    model.publish(session.clone());
    model.terminal.as_mut().unwrap().width = 30;
    model.publish(session.clone());

    // Finalize the streamed answer at another width.
    model.terminal.as_mut().unwrap().width = 50;
    session.turns_mut_for_test().pop();
    session.turns_mut_for_test().push(assistant_turn(
        "stream-line-one\nstream-line-two\npartial done",
        TurnStatus::Finalized,
    ));
    model.publish(session.clone());

    let history = inserted_text(&model);
    let needles = [
        "first alpha",
        "reply-one",
        "second alpha",
        "reply-two",
        "third alpha",
        "stream-line-one",
        "stream-line-two",
        "partial done",
    ];
    let mut previous = 0;
    for needle in needles {
        assert_eq!(
            history.matches(needle).count(),
            1,
            "{needle:?} must appear exactly once in scrollback:\n{history}"
        );
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
    assert!(live_text(&model).is_empty());

    // A different session starts from an empty scrollback cursor.
    let mut fresh = Session::default();
    fresh
        .turns_mut_for_test()
        .push(user_turn("brand new session"));
    model.terminal.as_mut().unwrap().width = 12;
    model.publish(fresh);
    let history = inserted_text(&model);
    assert_eq!(history.matches("brand new").count(), 1, "{history}");
}

fn completed_child_of(root: &Session, response: &str) -> Session {
    // A one-character name and label: the result header truncates its label to
    // the width, and scrollback comparisons across widths must not see that.
    let mut child = viewport_child_labeled(root, "R", None, "L".into());
    child
        .settle_delegation(crate::agent::types::RunOutcome::Completed {
            response: response.into(),
        })
        .unwrap();
    child
}

/// Characterization: a child result is imported Pending and later moved to the
/// end of the session (`select_child_results`) when it is delivered. Scrollback
/// must contain every turn and the result exactly once, in delivery order.
#[test]
fn delegated_result_delivered_after_later_turns_is_committed_once_in_delivery_order() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("first question"));
    root.turns_mut_for_test()
        .push(assistant_turn("first answer", TurnStatus::Finalized));
    model.publish(root.clone());

    let child = completed_child_of(&root, "REVIEW");
    assert!(root.import_child_result(&child));
    model.publish(root.clone());

    // Narrow, then a later prompt delivers the result: it moves behind the new turn.
    model.terminal.as_mut().unwrap().width = 16;
    root.turns_mut_for_test().push(user_turn("ask q2"));
    root.test_select_child_results(true);
    root.test_accept_child_results();
    model.publish(root.clone());
    root.turns_mut_for_test()
        .push(assistant_turn("second answer", TurnStatus::Finalized));
    model.terminal.as_mut().unwrap().width = 60;
    model.publish(root.clone());

    let history = inserted_text(&model);
    let mut previous = 0;
    for needle in [
        "first question",
        "first answer",
        "q2",
        "REVIEW",
        "second answer",
    ] {
        assert_eq!(
            history.matches(needle).count(),
            1,
            "{needle:?} must appear exactly once:\n{history}"
        );
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
}

#[test]
fn delegated_result_is_committed_only_once_accepted_even_if_delivery_reverts() {
    let terminal = FakeTerminal {
        width: 40,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("ask q1"));
    root.turns_mut_for_test()
        .push(assistant_turn("answer a1", TurnStatus::Finalized));
    let child = completed_child_of(&root, "REVIEW");
    assert!(root.import_child_result(&child));
    root.test_select_child_results(true);
    model.publish(root.clone());
    let history = inserted_text(&model);
    assert!(
        !history.contains("REVIEW"),
        "Submitting is not committed:\n{history}"
    );

    // Delivery fails and reverts; a later turn arrives before redelivery.
    root.test_revert_child_results();
    root.turns_mut_for_test().push(user_turn("ask q2"));
    model.publish(root.clone());
    root.test_select_child_results(true);
    root.test_accept_child_results();
    root.turns_mut_for_test()
        .push(assistant_turn("answer a2", TurnStatus::Finalized));
    model.publish(root.clone());

    let history = inserted_text(&model);
    let mut previous = 0;
    for needle in ["q1", "a1", "q2", "REVIEW", "a2"] {
        assert_eq!(history.matches(needle).count(), 1, "{needle}:\n{history}");
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
}

fn scrollback_model(width: u16) -> Model<FakeTerminal> {
    let terminal = FakeTerminal {
        width,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
        .unwrap()
}

fn assert_once_in_order(history: &str, needles: &[&str]) {
    let mut previous = 0;
    for needle in needles {
        assert_eq!(
            history.matches(needle).count(),
            1,
            "{needle:?} must appear exactly once:\n{history}"
        );
        let at = history.find(needle).unwrap();
        assert!(at >= previous, "{needle:?} out of order:\n{history}");
        previous = at;
    }
}

/// Width-invariant shape of everything committed to scrollback: the text with
/// all whitespace removed (wrapping only ever inserts whitespace) and the number
/// of blank rows (block separators). `assert_once_in_order` on short needles
/// cannot see a dropped or duplicated blank row, or a row without a needle, so a
/// one-line miscount at a resize would pass it; this comparison sees both.
fn scrollback_shape(model: &Model<FakeTerminal>) -> (String, usize) {
    let rows: Vec<String> = model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(|line| line.to_string())
        .collect();
    let blanks = rows.iter().filter(|row| row.trim().is_empty()).count();
    let text: String = rows
        .iter()
        .flat_map(|row| row.chars())
        .filter(|ch| !ch.is_whitespace())
        .collect();
    // The delegated-result header drops its label when the width is tight
    // ("R L ·completed" at wide widths, "R ·completed" at narrow ones: layout
    // responding to width, not a scrollback effect). Fold both forms, for the
    // one-character name/label `completed_child_of` uses, into one.
    let text = text
        .replace("RL·completed", "·completed")
        .replace("R·completed", "·completed");
    (text, blanks)
}

/// The shape scrollback has when `session` is committed in one go at a fixed
/// width, with no resizes and no incremental commits.
fn unresized_reference_shape(session: &Session) -> (String, usize) {
    let mut reference = scrollback_model(40);
    reference.publish(session.clone());
    scrollback_shape(&reference)
}

/// Sessions committed one after another (a new session starts a fresh
/// scrollback cursor but keeps what was already printed above it).
fn assert_scrollback_matches_unresized_reference(
    model: &Model<FakeTerminal>,
    sessions: &[&Session],
) {
    let mut expected = (String::new(), 0);
    for session in sessions {
        let (text, blanks) = unresized_reference_shape(session);
        expected.0.push_str(&text);
        expected.1 += blanks;
    }
    assert_eq!(
        scrollback_shape(model),
        expected,
        "resizing changed what was committed to scrollback:\n{}",
        inserted_text(model)
    );
}

#[test]
fn resize_across_delegated_result_delivery_never_duplicates_or_drops_scrollback() {
    let mut model = scrollback_model(40);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(user_turn("ask q1 alpha beta gamma delta epsilon"));
    root.turns_mut_for_test().push(assistant_turn(
        "answer a1 alpha beta gamma delta epsilon zeta",
        TurnStatus::Finalized,
    ));
    model.publish(root.clone());

    let child = completed_child_of(&root, "Z9");
    assert!(root.import_child_result(&child));
    model.terminal.as_mut().unwrap().width = 16;
    model.publish(root.clone());

    root.turns_mut_for_test()
        .push(user_turn("ask q2 alpha beta gamma delta epsilon"));
    root.test_select_child_results(true);
    model.terminal.as_mut().unwrap().width = 70;
    model.publish(root.clone());
    root.test_accept_child_results();
    model.terminal.as_mut().unwrap().width = 18;
    model.publish(root.clone());
    root.turns_mut_for_test().push(assistant_turn(
        "answer a2 alpha beta gamma delta epsilon zeta",
        TurnStatus::Finalized,
    ));
    model.terminal.as_mut().unwrap().width = 33;
    model.publish(root.clone());
    model.terminal.as_mut().unwrap().width = 12;
    model.publish(root.clone());
    model.terminal.as_mut().unwrap().width = 80;
    model.publish(root.clone());

    // Needles are short enough to survive wrapping at every width used.
    assert_once_in_order(&inserted_text(&model), &["q1", "a1", "q2", "Z9", "a2"]);
    assert_scrollback_matches_unresized_reference(&model, &[&root]);
}

#[test]
fn resize_inside_streaming_answer_after_item_cards_keeps_scrollback_exact() {
    let mut model = scrollback_model(50);
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("ask q1"));
    let items = |answer: &str| {
        vec![
            Item::Reasoning(ReasoningItem::new(
                "considering",
                ReasoningItemStatus::Completed,
            )),
            Item::Response(ResponseItem::for_test(answer)),
        ]
    };
    let streaming = |answer: &str| assistant_turn_with_items(TurnStatus::Streaming, items(answer));
    root.turns_mut_for_test().push(streaming(
        "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npart",
    ));
    model.publish(root.clone());

    for (width, answer) in [
        (
            14,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npart",
        ),
        (
            60,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail",
        ),
        (
            22,
            "s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail",
        ),
    ] {
        model.terminal.as_mut().unwrap().width = width;
        *root.turns_mut_for_test().last_mut().unwrap() = streaming(answer);
        model.publish(root.clone());
    }
    model.terminal.as_mut().unwrap().width = 11;
    *root.turns_mut_for_test().last_mut().unwrap() = assistant_turn_with_items(
        TurnStatus::Finalized,
        items("s1 alpha beta gamma delta epsilon zeta\ns2 eta theta\npartial\ns3 iota\ntail\nend"),
    );
    model.publish(root.clone());

    assert_once_in_order(
        &inserted_text(&model),
        &["q1", "considering", "s1", "s2", "s3", "end"],
    );
    assert_scrollback_matches_unresized_reference(&model, &[&root]);
}

#[test]
fn resize_after_new_session_never_replays_the_previous_sessions_scrollback() {
    let mut model = scrollback_model(40);
    let mut old = Session::new();
    old.turns_mut_for_test().push(user_turn("old q1"));
    old.turns_mut_for_test().push(assistant_turn(
        "old a1 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.publish(old.clone());

    let mut fresh = Session::new();
    fresh.turns_mut_for_test().push(user_turn("new q1"));
    fresh.turns_mut_for_test().push(assistant_turn(
        "new a1 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.publish(fresh.clone());
    model.terminal.as_mut().unwrap().width = 13;
    model.publish(fresh.clone());
    fresh.turns_mut_for_test().push(assistant_turn(
        "new a2 alpha beta gamma delta",
        TurnStatus::Finalized,
    ));
    model.terminal.as_mut().unwrap().width = 50;
    model.publish(fresh.clone());

    assert_once_in_order(
        &inserted_text(&model),
        &["old q1", "old a1", "new q1", "new a1", "new a2"],
    );
    assert_scrollback_matches_unresized_reference(&model, &[&old, &fresh]);
}

/// Submits `text` from the Composer and has the Agent accept it as a User Turn.
fn submit_and_accept(
    model: &mut Model<FakeTerminal>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    text: &str,
) {
    let id = submit_pasted(model, rx, text);
    accept(
        model,
        id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "", "acceptance clears the Composer");
}

#[test]
fn up_recalls_accepted_submissions_newest_first_and_stops_at_the_oldest() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    submit_and_accept(&mut model, &mut rx, "two");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "two");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");
    assert!(
        rx.try_recv().is_err(),
        "recalling sends nothing to the Agent"
    );
}

#[test]
fn down_walks_back_and_returns_the_draft_the_user_had() {
    for draft in ["half typed", ""] {
        let (mut model, mut rx) = sink_model();
        submit_and_accept(&mut model, &mut rx, "one");
        submit_and_accept(&mut model, &mut rx, "two");
        if !draft.is_empty() {
            paste_text(&mut model, draft);
        }

        send_key(&mut model, tuirealm::event::Key::Up);
        send_key(&mut model, tuirealm::event::Key::Up);
        assert_eq!(model.composer_text(), "one");
        send_key(&mut model, tuirealm::event::Key::Down);
        assert_eq!(model.composer_text(), "two");
        send_key(&mut model, tuirealm::event::Key::Down);
        assert_eq!(model.composer_text(), draft);
    }
}

#[test]
fn a_failed_submission_is_not_recorded() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(id, crate::agent::protocol::AgentError::Other("nope".into()));
    assert_eq!(model.composer_text(), "rejected");
    for _ in 0.."rejected".len() {
        send_key(&mut model, tuirealm::event::Key::Backspace);
    }

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "", "nothing was recorded");
}

#[test]
fn a_built_in_run_from_the_command_picker_is_not_recorded() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerSelect);
    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help");
    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    send_key(&mut model, tuirealm::event::Key::Esc);

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "");
}

#[test]
fn a_typed_built_in_that_the_agent_accepts_is_recorded() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/help");
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    send_key(&mut model, tuirealm::event::Key::Char('q'));

    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(model.composer_text(), "/help");
}

#[test]
fn the_same_text_submitted_twice_in_a_row_is_stored_once() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "first");
    submit_and_accept(&mut model, &mut rx, "same");
    submit_and_accept(&mut model, &mut rx, "same");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "same");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "first");
}

#[test]
fn editing_a_recalled_entry_makes_it_an_ordinary_draft() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    paste_text(&mut model, "original draft");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "one");

    type_text(&mut model, "X");
    send_key(&mut model, tuirealm::event::Key::Down);

    assert_eq!(
        model.composer_text(),
        "oneX",
        "the stashed draft is gone once the entry is edited"
    );
}

/// The frame text the Agents tab draws, so a test can tell whether it is open.
const AGENTS_TAB_MARKER: &str = "Space hide/show";

/// A harness whose root has one child, so the Agents tab can open.
fn harness_with_a_child() -> UiHarness {
    let mut harness = UiHarness::new();
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));
    harness
}

#[test]
fn down_on_a_non_empty_draft_outside_history_does_nothing() {
    let mut harness = harness_with_a_child();
    paste_text(&mut harness.model, "abc");

    harness.key(tuirealm::event::Key::Down);

    assert_eq!(harness.model.composer_text(), "abc");
    assert!(!harness.frame().contains(AGENTS_TAB_MARKER));
}

#[test]
fn ctrl_n_on_an_empty_composer_does_not_open_the_agents_tab() {
    let mut harness = harness_with_a_child();

    harness.key_with_modifiers(
        tuirealm::event::Key::Char('n'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
    assert!(!harness.frame().contains(AGENTS_TAB_MARKER));

    harness.key(tuirealm::event::Key::Down);
    let frame = harness.frame();
    assert!(
        frame.contains(AGENTS_TAB_MARKER),
        "plain Down still opens it, so the check above can fail:\n{frame}"
    );
}

#[test]
fn history_survives_clear() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "keep");
    let id = submit_pasted(&mut model, &mut rx, "/clear");
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::NewSession),
    );

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "/clear");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "keep");
}

fn press_ctrl_c(model: &mut Model<FakeTerminal>) {
    send_key_with_modifiers(
        model,
        tuirealm::event::Key::Char('c'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
}

#[test]
fn clearing_a_recalled_entry_starts_the_history_over() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "one");
    submit_and_accept(&mut model, &mut rx, "two");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "two");

    press_ctrl_c(&mut model);
    assert_eq!(model.composer_text(), "");
    send_key(&mut model, tuirealm::event::Key::Up);

    assert_eq!(
        model.composer_text(),
        "two",
        "the newest entry, not the one before it"
    );
}

#[test]
fn down_after_clearing_a_recalled_entry_does_not_restore_the_old_draft() {
    let mut harness = harness_with_a_child();
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "one");
    paste_text(&mut harness.model, "half typed");
    harness.key(tuirealm::event::Key::Up);
    assert_eq!(harness.model.composer_text(), "one");

    press_ctrl_c(&mut harness.model);
    harness.key(tuirealm::event::Key::Down);

    assert_eq!(harness.model.composer_text(), "");
    assert!(
        harness.frame().contains(AGENTS_TAB_MARKER),
        "Down on an empty Composer opens the Agents tab again"
    );
}

#[test]
fn history_intents_are_ignored_while_the_composer_is_not_free() {
    let ignored = |setup: &dyn Fn(
        &mut Model<FakeTerminal>,
        &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    )| {
        let (mut model, mut rx) = sink_model();
        submit_and_accept(&mut model, &mut rx, "earlier");
        setup(&mut model, &mut rx);
        let before = model.composer_text();

        model.update(UiMsg::HistoryOlder);
        model.update(UiMsg::HistoryNewer {
            agents_shortcut: true,
        });

        assert_eq!(model.composer_text(), before);
    };

    ignored(&|model, rx| {
        submit_pasted(model, rx, "pending");
    });
    ignored(&|model, _| {
        present_question(model);
    });
    ignored(&|model, _| {
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
    });
}

#[test]
fn history_intents_are_ignored_while_an_approval_is_active() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    submit_and_accept(&mut harness.model, &mut harness.commands_rx, "earlier");
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "call")]);

    harness.send(UiMsg::HistoryOlder);

    assert_eq!(harness.model.composer_text(), "");
}

// --- Status Bar, git refresh, Mode Line and Exit Confirmation -------------------------------

fn mode_line_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut mode_line_of(model))
}

fn git_snapshot(
    branch: Option<&str>,
    diff: Option<(u32, u32)>,
) -> crate::ui::views::footer::GitSnapshot {
    use crate::ui::views::footer::GitSnapshot;
    match branch {
        Some(name) => GitSnapshot::branch(name, diff),
        None => {
            assert!(diff.is_none(), "a snapshot without a branch has no diff");
            GitSnapshot::NoBranch
        }
    }
}

/// Wait for one background message (a finished probe) and feed it to the model.
fn deliver_background_message<T: MisoTerminal>(model: &mut Model<T>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let msg = loop {
        match model.background_rx.try_recv() {
            Ok(msg) => break msg,
            Err(_) => {
                assert!(Instant::now() < deadline, "the probe never reported");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    model.update(msg);
}

fn counting_probe(
    calls: Arc<std::sync::atomic::AtomicUsize>,
    snapshot: Option<crate::ui::views::footer::GitSnapshot>,
) -> GitProbeFn {
    Arc::new(move |_root, _timeout| {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        snapshot.clone()
    })
}

fn idle_model() -> Model<RealmTerminal> {
    Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme())).unwrap()
}

#[test]
fn status_bar_starts_with_the_model_only() {
    let model = idle_model();

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn git_snapshot_message_shows_branch_and_diff_in_the_status_bar() {
    let mut model = idle_model();

    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    ))));

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+3,-1)"
    );
}

#[test]
fn a_later_failed_probe_keeps_the_previous_snapshot() {
    let mut model = idle_model();
    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    ))));

    model.update(UiMsg::GitProbeFinished(None));

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+3,-1)"
    );
}

#[test]
fn a_newer_snapshot_replaces_the_previous_one() {
    let mut model = idle_model();
    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    ))));

    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(None, None))));

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn model_switch_updates_the_status_bar() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx);
    opts.selection_metadata.provider_profile = crate::config::OPENAI_OAUTH_PROVIDER.to_string();
    opts.selection_metadata.current_model = "custom/model".to_string();
    let mut model = Model::<RealmTerminal>::new_test(opts).unwrap();
    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        None,
    ))));
    assert_eq!(status_text(&model), "  Model: custom/model   ⎇ main");

    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerMovePrevious);
    model.update(UiMsg::PickerSelect);

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.6-luna   ⎇ main");
}

#[test]
fn theme_change_keeps_the_status_text() {
    let mut model = idle_model();
    model.update(UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((0, 0)),
    ))));

    model.apply_theme("catppuccin");

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+0,-0)"
    );
}

/// Puts the model mid-turn through public input: a snapshot with a pending user turn.
fn start_work<T: MisoTerminal>(model: &mut Model<T>) {
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("work"))
        .unwrap();
    model.publish(session);
}

#[test]
fn turn_ending_requests_a_probe_and_shows_its_snapshot() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    deliver_background_message(&mut model);

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        status_text(&model).ends_with("  ⎇ feature  (+2,-0)"),
        "{}",
        status_text(&model)
    );
}

#[test]
fn a_probe_result_reaches_the_status_bar_at_the_start_of_the_next_frame() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls,
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.request_git_probe();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.background_rx.is_empty() {
        assert!(Instant::now() < deadline, "the probe never reported");
        std::thread::yield_now();
    }

    model.begin_frame();

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ feature  (+2,-0)"
    );
}

#[test]
fn a_publish_updates_the_frame() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "fresh from the agent",
        TurnStatus::Streaming,
    ));

    harness.root(session);

    assert!(harness.frame().contains("fresh from the agent"));
}

#[test]
fn a_publish_between_frames_is_shown_by_the_next_frame_tick_without_any_event() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("between frames", TurnStatus::Streaming));

    harness.model.publish_unsynced(session);
    assert!(!harness.last_frame().contains("between frames"));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(harness.last_frame().contains("between frames"));
}

#[test]
fn a_new_root_takes_effect_once_and_frames_over_an_unchanged_root_repeat_nothing() {
    let (mut model, mut rx, clock) = sink_model_with_clock();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(id, crate::agent::protocol::AcceptedSubmission::UserTurn);
    assert_eq!(
        model.composer_text(),
        "",
        "the new root settles the submission"
    );
    type_text(&mut model, "draft");
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("first answer", TurnStatus::Finalized))
    });
    spaced_tick(&mut model, &clock);
    let history = inserted_text(&model);
    assert_eq!(history.matches("first answer").count(), 1, "{history}");
    let frame = frame_text(&mut model);

    for _ in 0..3 {
        spaced_tick(&mut model, &clock);
    }
    assert_eq!(
        inserted_text(&model),
        history,
        "an unchanged root commits nothing again"
    );
    assert_eq!(
        frame_text(&mut model),
        frame,
        "an unchanged root redraws the same frame"
    );
    assert_eq!(
        model.composer_text(),
        "draft",
        "the settled submission is not settled again"
    );
    assert!(rx.try_recv().is_err(), "an unchanged root sends no command");

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("second answer", TurnStatus::Finalized))
    });
    spaced_tick(&mut model, &clock);
    spaced_tick(&mut model, &clock);
    let history = inserted_text(&model);
    assert_eq!(history.matches("first answer").count(), 1, "{history}");
    assert_eq!(history.matches("second answer").count(), 1, "{history}");
    assert_eq!(model.composer_text(), "draft");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_frame_notices_the_agent_is_gone_fails_the_awaiting_submission_and_shows_the_error() {
    let (mut model, mut rx, clock) = sink_model_with_clock();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "keep me");
    assert!(
        frame_text(&mut model).contains("working..."),
        "the Activity Row shows the pending submission"
    );
    assert!(model.is_awaiting_any());
    // The Agent drops its Live Session; no event announces it.
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);
    assert!(!matches!(model.turn_summary(), TurnSummary::Error(_)));

    spaced_tick(&mut model, &clock);

    assert!(crate::ui::store::agent::agent_gone(
        model.agent.borrow().state()
    ));
    assert!(
        !model.is_awaiting_any(),
        "the submission is failed and the Composer unlocked"
    );
    assert!(!model.quit, "a draft is left to send, so Miso stays");
    assert_eq!(model.composer_text(), "keep me");
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    // Further frames do nothing more.
    spaced_tick(&mut model, &clock);
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
}

#[test]
fn an_outcome_published_just_before_the_agent_closes_still_settles_the_submission() {
    use crate::agent::protocol::AcceptedSubmission;
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/permissions");
    // The Agent publishes the outcome and drops its end within one frame.
    model.update_published_unsynced(|session| {
        session.live_mut().set_submission(
            id,
            Ok(AcceptedSubmission::Builtin(builtin_for_tab(
                ConfigTab::Permissions,
            ))),
        )
    });
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(model.config_open(), "the accepted built-in took effect");
    assert_eq!(model.composer_text(), "");
    assert!(crate::ui::store::agent::agent_gone(
        model.agent.borrow().state()
    ));
}

#[test]
fn a_frame_quits_when_the_agent_is_gone_and_nothing_is_left_to_send() {
    let (mut model, _rx) = sink_model();
    model.publish(Session::default());
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);
    assert!(!model.quit);

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(model.quit);
}

#[test]
fn a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls,
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.request_git_probe();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.background_rx.is_empty() {
        assert!(Instant::now() < deadline, "the probe never reported");
        std::thread::yield_now();
    }
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ feature  (+2,-0)"
    );
}

#[test]
fn file_search_results_from_the_background_are_applied_by_the_frame_tick_without_a_wake_event() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());
    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model
        .background_tx
        .send(UiMsg::FileReferenceSearchFinished {
            generation: model.file_reference_search_generation,
            files: vec![FileReference::from_path("src/main.rs")],
        })
        .unwrap();
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("src/main.rs")),
        "the Tick applied the search result:\n{rows:?}"
    );
}

#[test]
fn toggling_the_checklist_between_a_publish_and_the_tick_draws_both_from_one_root() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    model.update_published_unsynced(|session| {
        session
            .replace_todos(
                (0..20)
                    .map(|index| crate::agent::todo::TodoItem {
                        content: format!("Fresh {index:02}"),
                        status: crate::agent::todo::TodoStatus::Todo,
                    })
                    .collect(),
            )
            .unwrap();
    });

    model.update(UiMsg::ToggleTodos);
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    let rows = rendered_todos(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("Fresh 00")),
        "the frame shows the todos published before the toggle: {rows:?}"
    );
    assert!(
        !frame_text(&mut model).contains("hidden"),
        "the toggle expanded the checklist in the same frame"
    );
}

#[test]
fn a_session_published_before_the_loop_starts_is_shown_without_another_publish() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("resumed answer", TurnStatus::Streaming));
    harness.model.publish_unsynced(session);
    harness
        .model
        .set_external_quit(Arc::new(std::sync::atomic::AtomicBool::new(true)));

    harness.model.run_loop().unwrap();

    assert!(harness.frame().contains("resumed answer"));
}

#[test]
fn startup_runs_one_probe() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("main"), Some((0, 0)))),
    ));
    model.update(UiMsg::Quit);

    model.run().unwrap();
    // The run's own frame may already have drained the result, so frame until it shows.
    let deadline = Instant::now() + Duration::from_secs(5);
    while status_text(&model) != "  Model: openai/gpt-5.5   ⎇ main  (+0,-0)" {
        assert!(Instant::now() < deadline, "the probe never reported");
        model.begin_frame();
        std::thread::sleep(Duration::from_millis(1));
    }

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn turn_endings_while_a_probe_runs_queue_exactly_one_rerun() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("main"), None)),
    ));
    let end_turn = |model: &mut Model<RealmTerminal>, text: &str| {
        start_work(model);
        model.update_published(|session| {
            session
                .live_mut()
                .set_error(crate::agent::protocol::AgentError::Other(text.to_string()))
        });
    };

    // Three turns end before the first probe's result is processed.
    end_turn(&mut model, "a");
    end_turn(&mut model, "b");
    end_turn(&mut model, "c");
    deliver_background_message(&mut model);
    deliver_background_message(&mut model);

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(model.background_rx.try_recv().is_err());

    // Back to idle: the next turn ending probes immediately.
    end_turn(&mut model, "d");
    deliver_background_message(&mut model);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn the_probe_gets_the_working_directory_and_configured_timeout() {
    let seen = Arc::new(Mutex::new(None));
    let probe_seen = seen.clone();
    let probe: GitProbeFn = Arc::new(move |root, timeout| {
        *probe_seen.lock().unwrap() = Some((root.to_path_buf(), timeout));
        None
    });
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme());
    opts.selection_metadata.current_working_directory = "/work/tree".to_string();
    opts.selection_metadata.file_reference_git_timeout_ms = 250;
    let mut model = Model::<RealmTerminal>::new_test(opts)
        .unwrap()
        .with_git_probe(probe);
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    deliver_background_message(&mut model);

    assert_eq!(
        *seen.lock().unwrap(),
        Some((PathBuf::from("/work/tree"), Duration::from_millis(250)))
    );
}

#[test]
fn mode_line_starts_with_the_current_mode() {
    let model = idle_model();

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn mode_changed_updates_the_mode_line() {
    let mut model = idle_model();

    model.update_published(|session| session.live_mut().set_mode("plan"));

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

/// A clock the test moves by hand, injected through `ModelOpts::with_clock`.
#[derive(Clone)]
struct FakeClock(Arc<Mutex<Instant>>);

impl FakeClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }

    fn clock(&self) -> Clock {
        let now = self.0.clone();
        Arc::new(move || *now.lock().unwrap())
    }
}

fn idle_model_with_clock() -> (Model<RealmTerminal>, FakeClock) {
    let clock = FakeClock::new();
    let model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_clock(clock.clock()),
    )
    .unwrap();
    (model, clock)
}

#[test]
fn ticks_inside_the_window_keep_the_exit_prompt() {
    let (mut model, clock) = idle_model_with_clock();
    model.update(ctrl_c());

    clock.advance(Duration::from_millis(1499));
    model.update(UiMsg::Tick);

    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
}

#[test]
fn ticks_past_the_window_restore_the_mode_line() {
    let (mut model, clock) = idle_model_with_clock();
    model.update(ctrl_c());

    clock.advance(Duration::from_millis(1500));
    model.update(UiMsg::Tick);

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn a_second_press_inside_the_window_quits() {
    let (mut model, clock) = idle_model_with_clock();
    model.update(ctrl_c());

    clock.advance(Duration::from_millis(1499));
    model.update(ctrl_c());

    assert!(model.quit);
}

#[test]
fn a_press_after_the_window_arms_again_instead_of_quitting() {
    let (mut model, clock) = idle_model_with_clock();
    model.update(ctrl_c());

    clock.advance(Duration::from_millis(1500));
    model.update(ctrl_c());

    assert!(!model.quit);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
}

#[test]
fn editing_the_composer_disarms_the_exit_prompt() {
    let mut model = idle_model();
    model.update(ctrl_c());

    model.update(UiMsg::ComposerChanged(1));

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
    model.update(ctrl_c());
    assert!(!model.quit, "the next press must arm again, not quit");
}

#[test]
fn submitting_disarms_the_exit_prompt() {
    let mut model = idle_model();
    model.update(ctrl_c());

    model.update(UiMsg::SubmitComposer("hello".to_string()));

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn a_mode_change_while_armed_shows_once_the_window_ends() {
    let (mut model, clock) = idle_model_with_clock();
    model.update(ctrl_c());

    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");

    clock.advance(Duration::from_millis(1500));
    model.update(UiMsg::Tick);
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

#[test]
fn interrupt_while_streaming_does_not_arm_the_exit_prompt() {
    let mut model = idle_model();
    start_work(&mut model);

    model.update(ctrl_c());

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn interrupt_with_a_non_empty_composer_does_not_arm_the_exit_prompt() {
    let mut model = idle_model();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("draft".into()));

    model.update(ctrl_c());

    assert_eq!(model.composer_text(), "");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
    model.update(ctrl_c());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit);
}

#[test]
fn theme_change_keeps_the_mode_line_text() {
    let mut model = idle_model();

    model.apply_theme("catppuccin");

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn input_limit_error_reaches_the_activity_row_without_waiting_for_a_tick() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::SubmitComposer(
        "x".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1),
    ));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("submission");
    };
    model.fail_published(
        submission_id,
        crate::agent::protocol::SubmissionError::TooLarge.into(),
    );

    assert_eq!(
        activity_text(&model),
        format!("error: {}", crate::input_limits::INPUT_LIMIT_ERROR)
    );
    assert!(model.activity_visible());
}

fn esc() -> UiMsg {
    UiMsg::Interrupt(InterruptSource::Esc)
}

fn ctrl_c() -> UiMsg {
    UiMsg::Interrupt(InterruptSource::CtrlC)
}

#[test]
fn esc_on_an_idle_empty_composer_neither_arms_nor_quits() {
    let mut model = idle_model();

    model.update(esc());
    model.update(esc());

    assert!(!model.quit);
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn esc_inside_the_exit_window_does_not_confirm_the_exit() {
    let mut model = idle_model();
    model.update(ctrl_c());

    model.update(esc());

    assert!(!model.quit);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    model.update(ctrl_c());
    assert!(model.quit);
}

#[test]
fn esc_still_cancels_active_work() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    start_work(&mut model);

    model.update(esc());

    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn esc_still_clears_a_draft() {
    let mut model = idle_model();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("draft".into()));

    model.update(esc());

    assert_eq!(model.composer_text(), "");
    assert!(!model.quit);
}

/// (status, mode line) heights chosen by `layout_metrics` for a Composer-heavy draft.
fn footer_heights(height: u16, activity: bool) -> (u16, u16) {
    let metrics = Model::<RealmTerminal>::layout_metrics(30, 0, height, activity, None, 0, false);
    (metrics.status_height, metrics.mode_line_height)
}

#[test]
fn short_terminals_give_up_the_mode_line_then_the_status_bar() {
    // Fixed rows: stream 1 + gap 1 + Composer 3 = 5 (+1 with the Activity Row).
    assert_eq!(footer_heights(5, false), (0, 0));
    assert_eq!(footer_heights(6, false), (1, 0));
    assert_eq!(footer_heights(7, false), (1, 1));
    assert_eq!(footer_heights(6, true), (0, 0));
    assert_eq!(footer_heights(7, true), (1, 0));
    assert_eq!(footer_heights(8, true), (1, 1));
}

#[test]
fn short_terminals_keep_a_composer_text_row() {
    for activity in [false, true] {
        let fixed = 5 + u16::from(activity);
        for height in fixed..=10 {
            let metrics =
                Model::<RealmTerminal>::layout_metrics(30, 0, height, activity, None, 0, false);
            let areas = Model::<RealmTerminal>::layout_areas(
                ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
                metrics,
            );

            assert!(
                areas.composer.height >= MIN_COMPOSER_HEIGHT,
                "height {height}, activity {activity}: composer {}",
                areas.composer.height
            );
            assert!(metrics.viewport_height <= height);
            assert_eq!(areas.mode_line.height, metrics.mode_line_height.min(1));
        }
    }
}

#[test]
fn an_open_picker_keeps_its_row_in_a_short_terminal() {
    let items = (0..3)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    let picker = PickerState::new(PickerKind::Commands, items);

    let metrics = Model::<RealmTerminal>::layout_metrics(
        1,
        0,
        5,
        false,
        Some(&ActivePicker::References(picker.clone())),
        0,
        false,
    );

    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 0);
}

fn picker_with(items: usize) -> PickerState {
    let items = (0..items)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    PickerState::new(PickerKind::Commands, items)
}

#[test]
fn an_open_picker_keeps_a_composer_text_row_while_streaming() {
    let picker = picker_with(3);

    // 7 rows: stream 1 + gap 1 + Activity 1 + Composer 3 leave one row for the picker.
    let metrics = Model::<RealmTerminal>::layout_metrics(
        1,
        0,
        7,
        true,
        Some(&ActivePicker::References(picker.clone())),
        0,
        false,
    );

    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 0);
    assert!(metrics.composer_height >= MIN_COMPOSER_HEIGHT);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.activity_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        7
    );
}

#[test]
fn a_tall_enough_terminal_shows_the_whole_picker() {
    let picker = picker_with(5);

    // 10 rows: 1 + 1 + 3 + Mode Line 1 leave 4 rows, so a 5-item picker is capped at 4 and
    // the rows still add up to the terminal height.
    let metrics = Model::<RealmTerminal>::layout_metrics(
        1,
        0,
        10,
        false,
        Some(&ActivePicker::References(picker.clone())),
        0,
        false,
    );

    assert_eq!(metrics.status_height, 4);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        10
    );
}

#[test]
fn rows_never_exceed_the_terminal_with_a_picker_open() {
    for activity in [false, true] {
        for items in [1, 3, 5, 12] {
            let picker = picker_with(items);
            // A picker always keeps one row, so the smallest fitting terminal has one more.
            let smallest =
                Model::<RealmTerminal>::rows_above_composer(activity) + MIN_COMPOSER_HEIGHT + 1;
            for height in smallest..=14 {
                let m = Model::<RealmTerminal>::layout_metrics(
                    30,
                    0,
                    height,
                    activity,
                    Some(&ActivePicker::References(picker.clone())),
                    0,
                    false,
                );
                let total = m.stream_height
                    + m.stream_composer_gap_height
                    + m.activity_height
                    + m.todo_height
                    + m.composer_height
                    + m.status_height
                    + m.mode_line_height;
                assert!(
                    total <= height,
                    "height {height}, activity {activity}, items {items}: rows {total}"
                );
                assert!(m.composer_height >= MIN_COMPOSER_HEIGHT);
            }
        }
    }
}

#[test]
fn ctrl_c_under_an_approval_overlay_neither_arms_nor_quits() {
    let mut model = idle_model();
    model.publish(session_awaiting(
        Session::default(),
        vec![simple_call(uuid::Uuid::new_v4(), "early call")],
    ));

    model.update(ctrl_c());
    model.update(ctrl_c());

    assert!(!model.quit, "a prompt on screen owns Ctrl-C");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn an_accepted_picker_builtin_does_not_open_over_a_question_that_arrived_meanwhile() {
    use crate::agent::protocol::{AcceptedSubmission, Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/help");
    present_question(&mut model);

    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );

    let frame = frame_text(&mut model);
    assert!(!frame.contains("Help"), "{frame}");
    assert!(frame.contains("Choose language"), "{frame}");
}

#[test]
fn quit_exits_locally_when_the_command_channel_is_closed() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    drop(rx);

    model.update(UiMsg::SubmitComposer("/quit".to_string()));

    assert!(model.quit);
}

fn model_with_live_agent() -> (
    Model<RealmTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    (model, rx)
}

#[test]
fn quit_exits_locally_once_the_agent_has_disconnected() {
    let (mut model, mut rx) = model_with_live_agent();
    paste_text(&mut model, "a draft the disconnect must not discard");
    model.disconnect_agent();
    assert!(!model.quit, "a non-empty draft is kept");

    model.update(UiMsg::SubmitComposer("/quit".to_string()));

    assert!(model.quit);
    assert!(rx.try_recv().is_err(), "there is no Agent to ask");
}

#[test]
fn a_disconnect_with_quit_still_in_the_composer_exits() {
    let (mut model, _rx) = model_with_live_agent();
    paste_text(&mut model, "/quit");

    model.disconnect_agent();

    assert!(model.quit);
}

#[test]
fn recalling_a_multi_line_entry_moves_inside_it_before_going_older() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "a\nb");
    submit_and_accept(&mut model, &mut rx, "c");

    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "c");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "a\nb");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "a\nb", "Up moved to the first line");
    type_text(&mut model, "X");
    assert_eq!(model.composer_text(), "aX\nb", "the cursor is on line one");
}

#[test]
fn down_inside_a_recalled_multi_line_entry_reaches_the_newer_one_from_its_last_line() {
    let (mut model, mut rx) = sink_model();
    submit_and_accept(&mut model, &mut rx, "a\nb");
    submit_and_accept(&mut model, &mut rx, "c");
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Up);

    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "a\nb", "Down moved to the last line");
    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "c");
}

#[test]
fn a_paste_while_the_command_picker_is_open_does_not_change_the_draft() {
    let (mut model, _rx) = sink_model();
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "/");

    paste_text(&mut model, "pasted");
    send_key(&mut model, tuirealm::event::Key::Esc);

    assert_eq!(model.composer_text(), "");
}

#[test]
fn a_second_esc_on_a_child_prompt_sends_no_command_and_does_not_cancel_the_root_turn() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    // The root's turn is in flight; listing the child does not change that.
    harness.model.write_turn(TurnSummary::Streaming);
    harness.frame();

    harness.send(UiMsg::Interrupt(InterruptSource::Esc));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Deny { note: None },
            })
        }]
    );

    // The denial is still on its way: nothing is sent again, and the root's turn is left alone.
    harness.send(UiMsg::Interrupt(InterruptSource::Esc));
    assert_eq!(harness.commands(), vec![]);
    assert_eq!(harness.model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn a_rejection_reopens_only_its_own_session_and_call() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let (first_item, second_item) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let first = harness.waiting_child(vec![simple_call(first_item, "first child call")]);
    let second = harness.waiting_child(vec![simple_call(second_item, "second child call")]);

    harness.send(UiMsg::Decide(first_item, Decision::Approve { note: None }));
    harness.commands();
    assert!(harness.frame().contains("Sent; waiting"));

    // A rejection for the other session's call changes nothing for the first.
    harness.reject(second, second_item, DecisionRejection::NotWaiting);
    let frame = harness.frame();
    assert!(frame.contains("Sent; waiting"), "{frame}");
    assert!(!frame.contains("second child call"), "{frame}");

    // Its own rejection brings back the first call, and only that one.
    harness.reject(first, first_item, DecisionRejection::NotWaiting);
    let frame = harness.frame();
    assert!(frame.contains("first child call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
    assert!(!frame.contains("second child call"), "{frame}");
}

#[test]
fn a_plain_error_leaves_a_sent_decision_sent() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();

    harness.model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert!(harness.frame().contains("Sent; waiting for the agent"));
}

#[test]
fn a_snapshot_that_does_not_change_the_head_keeps_the_scroll() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let command = (0..200)
        .map(|line| format!("echo marker-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let item = uuid::Uuid::new_v4();
    let call = awaiting_item(
        item,
        "long call",
        serde_json::json!({"command": command}),
        None,
    );
    harness.waiting(root, vec![call.clone()]);
    let top = harness.frame();
    for _ in 0..2 {
        harness.key_with_modifiers(
            tuirealm::event::Key::Down,
            tuirealm::event::KeyModifiers::CONTROL,
        );
    }
    let scrolled = harness.frame();
    assert_ne!(scrolled, top, "Ctrl-Down did not scroll:\n{scrolled}");

    // The same prompt arrives again in a fresh snapshot.
    harness.waiting(root, vec![call]);
    assert_eq!(harness.frame(), scrolled);
}

#[test]
fn a_rejected_decision_on_a_decided_call_tells_the_user() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);

    harness.reject(root, item, DecisionRejection::AlreadyDecided);

    let frame = harness.frame();
    assert!(frame.contains("already decided"), "{frame}");
}

#[test]
fn a_new_session_forgets_sent_decisions_and_the_queue_order() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "old call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();

    // /clear: a different root session. The same call id waiting there is not hidden by the
    // decision sent for the old one.
    let fresh = harness.root(Session::default());
    assert_ne!(fresh, root);
    harness.waiting(fresh, vec![simple_call(item, "new call")]);
    let frame = harness.frame();
    assert!(frame.contains("new call"), "{frame}");
}

#[test]
fn a_prompt_over_an_empty_composer_takes_focus_and_enter_commits_once() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    harness.key(tuirealm::event::Key::Enter);

    // Option 1 is the highlighted one, and a repeated Enter before the next frame decides
    // nothing more.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Approve { note: None },
            })
        }]
    );
}

#[test]
fn approving_through_the_panel_starts_the_call() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    // The agent starts the call, so the next snapshot shows it running and nothing waits.
    let running =
        Item::Tool(ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item));
    let snapshot = session_awaiting(harness.bases[&root].clone(), vec![running]);
    harness.model.publish(snapshot);
    let frame = harness.frame();
    assert!(!frame.contains("Approve"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn a_prompt_replaces_the_composer_and_the_draft_returns_after_it() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('h'));
    harness.key(tuirealm::event::Key::Char('i'));
    assert!(harness.frame().contains("> hi"));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "late call")]);

    let frame = harness.frame();
    assert!(frame.contains("Approve"), "{frame}");
    assert!(!frame.contains("> hi"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");
    // The prompt took the composer's rows: the status bar follows it with no gap.
    let rows: Vec<&str> = frame.lines().collect();
    let bottom = rows.iter().rposition(|row| row.starts_with('─')).unwrap();
    assert!(!rows[bottom + 1].trim().is_empty(), "{frame}");

    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("> hi"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(harness.model.composer_text(), "hi");
}

#[test]
fn keys_answer_a_prompt_over_a_draft_and_the_draft_is_still_there_after() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(Key::Char('h'));
    harness.key(Key::Char('i'));
    let call = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(call, "late call")]);
    harness.frame();
    harness.advance(Duration::from_millis(400));
    harness.frame();

    harness.key(Key::Char('1'));
    harness.key(Key::Enter);

    let commands = harness.commands();
    assert!(
        matches!(
            commands.as_slice(),
            [Command::SessionCommand { command, .. }]
                if matches!(**command, Command::ToolApproval { tool_item_id, decision: Decision::Approve { .. } } if tool_item_id == call)
        ),
        "{commands:?}"
    );
    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("> hi"), "{frame}");
    assert_eq!(harness.model.composer_text(), "hi");
}

#[test]
fn esc_on_a_child_prompt_over_a_draft_denies_its_call_and_keeps_the_draft() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('x'));
    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(harness.frame().contains("child call"));

    harness.key(tuirealm::event::Key::Esc);

    let commands = harness.commands();
    assert!(
        matches!(
            commands.as_slice(),
            [Command::SessionCommand { session_id, command }]
                if *session_id == child
                    && matches!(**command, Command::ToolApproval { decision: Decision::Deny { .. }, .. })
        ),
        "{commands:?}"
    );
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn esc_on_a_root_prompt_over_a_draft_cancels_the_turn_and_keeps_the_draft() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.model.write_turn(TurnSummary::AwaitingToolResponse);
    harness.key(tuirealm::event::Key::Char('x'));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    harness.key(tuirealm::event::Key::Esc);

    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::Cancel),
        }]
    );
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn a_prompt_over_the_inspector_is_visible_and_answerable() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::new(), "Reviewer"));
    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let call = uuid::Uuid::new_v4();

    harness.waiting(root, vec![simple_call(call, "root call")]);

    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(frame.contains("root call"), "{frame}");
    assert!(frame.contains("Reviewing Authentication"), "{frame}");
    harness.advance(Duration::from_millis(400));
    harness.frame();
    harness.key(Key::Char('1'));
    harness.key(Key::Enter);
    let commands = harness.commands();
    assert!(
        matches!(
            commands.as_slice(),
            [Command::SessionCommand { command, .. }]
                if matches!(**command, Command::ToolApproval { tool_item_id, decision: Decision::Approve { .. } } if tool_item_id == call)
        ),
        "{commands:?}"
    );
}

/// A `question` call with two questions, "a" and "b", waiting for the user's answer.
fn asked_two_questions(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[
        {"id":"a","question":"Choose language","options":[{"label":"Rust"},{"label":"Go"}]},
        {"id":"b","question":"Choose editor","options":[{"label":"Vim"}]},
    ]})
    .to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

#[test]
fn a_question_call_shows_a_tab_per_question_and_sends_one_reply_when_all_are_answered() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_two_questions(tool_item_id)]);
    assert_eq!(harness.focus(), Some(Id::Question));

    let frame = harness.frame();
    assert!(frame.contains("Question 1"), "{frame}");
    assert!(frame.contains("Question 2"), "{frame}");
    assert!(frame.contains("Choose language"), "{frame}");

    // The first answer moves to the second question and sends nothing yet.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);
    harness.frame();
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    let [Command::QuestionResponse(response)] = sent.as_slice() else {
        panic!("expected one reply, got {sent:?}");
    };
    assert_eq!(
        response.id,
        crate::agent::protocol::QuestionId {
            session_id: root,
            tool_item_id
        }
    );
    let crate::agent::question::QuestionReply::Answered { answers } = &response.reply else {
        panic!("expected answers");
    };
    assert_eq!(
        answers["a"],
        crate::agent::question::QuestionSelection::Option {
            option_index: 1,
            note: None
        }
    );
    // "Choose editor" has one option, so 2 is "None of the above".
    assert_eq!(
        answers["b"],
        crate::agent::question::QuestionSelection::None { note: None }
    );
}

#[test]
fn a_refused_reply_reopens_the_question_and_shows_the_error() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_item(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    harness.fail_prompt(
        root,
        tool_item_id,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "could not save".into(),
        )),
    );

    let frame = harness.frame();
    assert!(frame.contains("could not save"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn a_failed_question_reply_is_shown_once_across_many_frames_and_resubmitting_adds_no_second_error()
{
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_item(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    harness.fail_prompt(
        root,
        tool_item_id,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "could not save".into(),
        )),
    );
    assert!(harness.frame().contains("could not save"));

    // Resubmitting: the same, already handled entry is still published for every frame.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    for _ in 0..5 {
        publish_unrelated_change(&mut harness.model);
        let frame = harness.frame();
        assert!(frame.contains("Sent; waiting"), "{frame}");
        assert!(!frame.contains("could not save"), "{frame}");
    }
}

#[test]
fn the_prompt_keeps_its_rows_when_subagent_blocks_compete_for_them() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    // The head session's call offers a rule, so the options take several rows too.
    harness.waiting_child(proposing_batch(item, &["cargo publish *"]));
    for _ in 0..3 {
        harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "another call")]);
    }

    sync_agent_blocks(&mut harness.model, 80);
    let metrics = harness.model.todo_layout_metrics(80, 34, 0);
    let wanted = harness.model.prompt_desired_height(80);
    assert!(metrics.agents_height > 0, "{metrics:?}");
    assert!(
        metrics.prompt_height >= wanted.min(14),
        "prompt got {} of {} rows beside {} agent rows",
        metrics.prompt_height,
        wanted,
        metrics.agents_height
    );
}

#[test]
fn a_command_that_does_not_fit_cannot_be_approved_without_scrolling_to_it() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(12),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let command = (0..12)
        .map(|line| format!("echo step-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.waiting(
        root,
        vec![awaiting_item(
            item,
            "Run shell command",
            serde_json::json!({"command": command, "timeout_ms": 1000, "workspace_root": "/w", "shell": "/bin/sh"}),
            Some(crate::tool::ShellApproval {
                command: command.clone(),
                offer: vec![permission_rule("echo *")],
            }),
        )],
    );
    // A 12-row terminal cannot show twelve command lines beside the options and footer.
    let frame = harness.frame();
    assert!(!frame.contains("step-11"), "{frame}");

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![],
        "approved a command it never showed"
    );

    // Reading down to the last command line arms it.
    for _ in 0..8 {
        harness.key_with_modifiers(
            tuirealm::event::Key::Down,
            tuirealm::event::KeyModifiers::CONTROL,
        );
        harness.frame();
    }
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn the_chip_counts_a_session_that_starts_waiting_behind_the_shown_one() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    let frame = harness.frame();
    assert!(!frame.contains("1 of"), "{frame}");

    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let frame = harness.frame();
    assert!(frame.contains("1 of 2"), "{frame}");
}

#[test]
fn a_new_waiting_session_keeps_the_selection_and_note_on_the_shown_prompt() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    harness.waiting(
        root,
        vec![
            simple_call(first, "first call"),
            simple_call(second, "second call"),
        ],
    );
    harness.frame();
    harness.key(Key::Right);
    harness.frame();
    // A digit would answer at once, so the note is added after moving to the option.
    harness.key(Key::Down);
    harness.key(Key::Tab);
    harness.key(Key::Char('x'));
    harness.frame();

    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    harness.key(Key::Tab);
    harness.key(Key::Enter);

    let sent = harness.commands();
    let [Command::SessionCommand { command, .. }] = sent.as_slice() else {
        panic!("expected one command, got {sent:?}");
    };
    let Command::ToolApproval {
        tool_item_id,
        decision,
    } = command.as_ref()
    else {
        panic!("expected an approval, got {command:?}");
    };
    assert_eq!(*tool_item_id, second);
    assert!(
        matches!(decision, Decision::Deny { note: Some(note) } if note.as_str() == "x"),
        "{decision:?}"
    );
}

#[test]
fn a_refused_reply_for_a_question_no_longer_shown_tells_the_user_and_keeps_its_answers() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let other = serde_json::json!({"questions":[{"id":"z","question":"Choose shell","options":[{"label":"zsh"}]}]}).to_string();
    harness.waiting(
        root,
        vec![
            asked_two_questions(first),
            Item::Tool(ToolItem::fixture_asked(other).with_id(second)),
        ],
    );
    harness.frame();
    // Tab one: the second option with a note. Tab two: none of the above.
    harness.key(Key::Char('2'));
    harness.key(Key::Tab);
    harness.key(Key::Char('n'));
    harness.key(Key::Tab);
    harness.key(Key::Enter);
    harness.frame();
    harness.key(Key::Char('2'));
    harness.key(Key::Enter);
    let original = harness.commands();
    assert_eq!(original.len(), 1);
    // The first call's reply is on its way, so the second question is on screen.
    let frame = harness.frame();
    assert!(frame.contains("Choose shell"), "{frame}");

    harness.fail_prompt(
        root,
        first,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "disk full".into(),
        )),
    );

    let frame = harness.frame();
    assert!(
        frame.contains("the answer was not applied: disk full"),
        "{frame}"
    );
    assert!(frame.contains("Choose language"), "{frame}");
    assert!(frame.contains("✔"), "answers were lost: {frame}");

    // One Enter repeats the very reply that was refused.
    harness.key(Key::Enter);
    assert_eq!(harness.commands(), original);
}

#[test]
fn a_call_waiting_behind_an_open_picker_does_not_take_its_keys() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.send(UiMsg::OpenPicker(PickerKind::Commands));
    assert!(harness.frame().contains("/help"));

    harness.waiting_child(proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]));
    harness.key(Key::Down);
    harness.key(Key::Enter);
    harness.key(Key::Esc);

    assert_eq!(harness.commands(), vec![], "{}", harness.frame());
}

#[test]
fn a_call_waiting_behind_the_agents_tab_does_not_take_its_keys() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let child = viewport_child(&Session::default(), "Reviewer");
    harness.child(root, child);
    harness.open_agents_tab();

    harness.waiting_child(proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]));
    harness.key(Key::Down);
    harness.key(Key::Enter);
    harness.key(Key::Esc);

    assert_eq!(harness.commands(), vec![], "{}", harness.frame());
}

#[test]
fn a_question_arriving_over_the_agents_tab_takes_the_keys() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.open_agents_tab();
    assert!(harness.model.config_open());

    present_question(&mut harness.model);
    harness.key(Key::Esc);

    // The Esc went to the question, not to the panel underneath.
    assert!(harness.model.config_open());
    assert_eq!(harness.focus(), Some(Id::Question));
    let frame = harness.frame();
    assert!(frame.contains("Question"), "{frame}");
}

#[test]
fn an_approval_arriving_over_an_open_picker_closes_it_and_takes_the_frame() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.send(UiMsg::OpenPicker(PickerKind::Commands));
    assert!(harness.frame().contains("/help"));
    harness.waiting(
        root,
        proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
    );

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(!frame.contains("/help"), "{frame}");
    assert!(frame.contains("cargo publish"), "{frame}");
}

#[test]
fn a_prompt_over_a_draft_with_unread_rows_points_at_scrolling() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(16),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    for ch in "draft".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    let command = (0..11)
        .map(|line| format!("echo line-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.waiting(root, proposing_batch_for(&command));

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(frame.contains("read the rest"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");
}

#[test]
fn a_small_terminal_gives_the_prompt_the_whole_frame_and_the_draft_returns_after_it() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(14),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    for ch in "my precious draft".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    harness.waiting(
        root,
        proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
    );
    assert_eq!(harness.focus(), Some(Id::Approval));

    let frame = harness.frame();
    assert!(frame.contains("cargo publish"), "{frame}");
    assert!(!frame.contains("my precious draft"), "{frame}");

    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("my precious draft"), "{frame}");
}

#[test]
fn a_squeezed_question_fills_the_frame() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(8),
        ..Default::default()
    });
    harness.root(Session::default());
    present_question(&mut harness.model);

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Question));
    assert!(frame.contains("── Question "), "{frame}");
    assert!(
        !frame.contains("code mode"),
        "the prompt fills the frame: {frame}"
    );
}

#[test]
fn esc_on_a_child_prompt_denies_the_calls_still_open_after_one_was_approved() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let child = harness.waiting_child(vec![
        simple_call(first, "first call"),
        simple_call(second, "second call"),
    ]);

    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);

    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: second,
                decision: Decision::Deny { note: None },
            }),
        }]
    );
}

#[test]
fn a_picker_opened_by_a_message_queued_behind_the_prompt_does_not_appear_under_it() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness
        .model
        .process_realm_messages(vec![UiMsg::OpenPicker(PickerKind::Commands)]);

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(!frame.contains("/help"), "{frame}");
}

#[test]
fn escape_before_the_prompt_was_drawn_is_the_composers_interrupt() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    harness.model.write_turn(TurnSummary::Streaming);
    assert_eq!(harness.focus(), Some(Id::Approval));

    // The child's prompt just took the keyboard and no frame has shown it: this Esc was meant
    // to stop the root's turn, so it must not deny calls nobody has seen.
    harness.send(UiMsg::Interrupt(InterruptSource::Esc));

    let sent = harness.commands();
    assert!(
        !sent.iter().any(|command| matches!(
            command,
            Command::SessionCommand { session_id, .. } if *session_id == child
        )),
        "{sent:?}"
    );
    assert_eq!(harness.model.turn_summary(), TurnSummary::Interrupted);
}

fn drained_model() -> (
    Model<FakeTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx)
}

#[test]
fn a_new_root_publish_and_its_acceptance_in_one_observation_unlock_the_composer() {
    use crate::agent::protocol::{AcceptedSubmission, Builtin};
    let (mut model, mut rx) = drained_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/clear");

    let fresh = Session::default();
    model.publish_unsynced(fresh.clone());
    model.update_published_unsynced(|session| {
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::Builtin(Builtin::NewSession)))
    });
    model.observe_session();

    assert_eq!(model.composer_text(), "");
    assert_eq!(model.agent.borrow().select(Session::id), Some(fresh.id()));
}

#[test]
fn a_frame_with_an_unchanged_session_runs_no_sync_step() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(id, crate::agent::protocol::AcceptedSubmission::UserTurn);
    assert_eq!(model.composer_text(), "");
    // Local state a sync step would overwrite: the typed text, and a turn summary the Session
    // does not know about.
    type_text(&mut model, "next");
    model.write_turn(TurnSummary::Streaming);

    model.observe_agent();
    model.observe_agent();
    model.update_published(|_| {});

    assert_eq!(model.composer_text(), "next");
    assert_eq!(model.turn_summary(), TurnSummary::Streaming);

    publish_unrelated_change(&mut model);
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Streaming,
        "a publish that changes no turn input derives nothing"
    );

    append_assistant_turn(&mut model, "done");
    assert_ne!(model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn an_interrupted_turn_stays_interrupted_when_a_publish_changes_nothing() {
    let (mut model, _rx) = drained_model();
    model.publish(Session::default());
    model.write_turn(TurnSummary::Streaming);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    model.update_published(|_| {});
    model.observe_agent();
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    publish_unrelated_change(&mut model);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    append_assistant_turn(&mut model, "done");
    assert_ne!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn ctrl_c_while_awaiting_with_an_idle_root_survives_a_child_publish() {
    let (mut model, mut rx) = drained_model();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "hello");
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    model.publish_child(Session::default());

    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn the_prompt_panel_stays_armed_across_frames_when_the_session_is_unchanged() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();
    clock.advance(Duration::from_millis(300));

    for _ in 0..3 {
        harness.model.observe_agent();
        harness.frame();
        clock.advance(Duration::from_millis(16));
    }

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn an_accepted_submission_clears_the_composer_once_when_the_same_session_is_published_twice() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(id, crate::agent::protocol::AcceptedSubmission::UserTurn);
    assert_eq!(model.composer_text(), "");

    type_text(&mut model, "next");
    model.observe_agent();
    model.observe_agent();
    // A new Session version with the same outcome goes through the slice guard and is_awaiting.
    publish_unrelated_change(&mut model);

    assert_eq!(model.composer_text(), "next");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_restoration_is_inserted_once_across_later_publishes() {
    let (mut model, mut rx) = sink_model();
    let mut restored = Session::default();
    let turn_id = restored
        .create_pending_user_turn(UserMessage::new("again"))
        .unwrap();
    restored.reject_user_turn(turn_id).unwrap();
    let session_id = restored.id();

    model.publish(restored.clone());
    assert_eq!(model.composer_text(), "again");
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids: vec![turn_id]
        }
    );

    // The Agent has not yet cleared the restoration: the same list arrives again, in a new
    // version of the Session and in an unrelated one.
    model.update_published(|session| session.live_mut().set_mode("plan"));
    republish_unrelated(&mut model, 2);
    model.publish(restored);
    assert_eq!(model.composer_text(), "again");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_new_session_id_resets_the_prompt_and_the_transcript() {
    let mut harness = UiHarness::new();
    let mut old = Session::default();
    old.turns_mut_for_test()
        .push(assistant_turn("old words", TurnStatus::Finalized));
    let root = harness.root(old);
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "old call")]);
    let frame = harness.frame();
    assert!(frame.contains("old call"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Approval));

    let mut new = Session::default();
    new.turns_mut_for_test()
        .push(assistant_turn("new words", TurnStatus::Finalized));
    harness.root(new);

    let frame = harness.frame();
    assert!(!frame.contains("old call"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
    // The new Session's turn reaches scrollback exactly once, however often it is drawn.
    harness.frame();
    let committed = |harness: &UiHarness| {
        harness
            .model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .filter(|line| line_texts(std::slice::from_ref(line))[0].contains("new words"))
            .count()
    };
    assert_eq!(committed(&harness), 1);
}

#[test]
fn the_prompt_stays_armed_across_an_unrelated_child_publish() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let child = harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();
    clock.advance(Duration::from_millis(300));

    harness.update_child(child, |session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Finalized));
    });
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn an_approval_decided_in_a_child_retires_the_prompt_once() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(child);
    assert_eq!(harness.focus(), Some(Id::Composer));
    let frame = harness.frame();
    assert!(!frame.contains("child call"), "{frame}");

    // Later publishes neither bring it back nor retire anything twice.
    harness.update_child(child, |session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("done", TurnStatus::Finalized));
    });
    harness.model.observe_agent();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!harness.frame().contains("child call"));
    assert!(harness.commands().is_empty());
}

#[test]
fn a_prompt_in_a_published_session_is_shown_without_any_event() {
    let (mut model, _rx) = drained_model();
    let base = Session::default();
    model.publish(base.clone());
    assert_eq!(model.app.focus(), Some(&Id::Composer));

    model.publish(session_awaiting(
        base,
        vec![simple_call(uuid::Uuid::new_v4(), "Run")],
    ));

    assert!(model.prompt_active());
    assert_eq!(model.app.focus(), Some(&Id::Approval));
}

#[test]
fn published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );

    model.publish(Session::default());
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );

    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

#[test]
fn published_error_shows_until_it_is_cleared_by_the_next_submit() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(model.turn_summary(), TurnSummary::Error("boom".into()));

    // Later publishes do not wipe it.
    model.update_published(|session| session.set_model("openai/other".parse().unwrap()));
    assert_eq!(model.turn_summary(), TurnSummary::Error("boom".into()));

    model.update_published(|session| session.live_mut().clear_submit_outcome());
    assert!(!matches!(model.turn_summary(), TurnSummary::Error(_)));
}

#[test]
fn published_preparation_failures_are_shown_once() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session.live_mut().set_preparation_failures(vec![
            crate::agent::protocol::PreparationFailure {
                token: "@missing".into(),
                reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
            },
        ])
    });
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );

    // Dismissed (the next submit does this): the same batch is not reported again.
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);
    model.update_published(|session| session.set_model("openai/other".parse().unwrap()));
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
}

#[test]
fn a_published_failure_stays_shown_when_the_session_changes() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session.live_mut().set_preparation_failures(vec![
            crate::agent::protocol::PreparationFailure {
                token: "@missing".into(),
                reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
            },
        ])
    });
    let shown = TurnSummary::Error("@missing: file not found".into());
    assert_eq!(model.turn_summary(), shown);

    // Unrelated publishes (progress, an acknowledgment, a model change) do not wipe it.
    model.update_published(|session| session.set_model("openai/other".parse().unwrap()));
    publish_unrelated_change(&mut model);
    assert_eq!(model.turn_summary(), shown);
}

#[test]
fn an_identical_failure_after_a_resubmit_is_shown_again_even_if_a_version_was_skipped() {
    let failure = || {
        vec![crate::agent::protocol::PreparationFailure {
            token: "@missing".into(),
            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
        }]
    };
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| session.live_mut().set_preparation_failures(failure()));
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);

    // The Agent clears the failures on submit and reports the same ones again; the UI only
    // ever sees the final version.
    model.update_published(|session| {
        session.live_mut().clear_submit_outcome();
        session.live_mut().set_preparation_failures(failure());
    });
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );
}

#[test]
fn a_failed_submission_message_stays_shown_when_the_session_changes() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(id, crate::agent::protocol::AgentError::Other("nope".into()));
    assert_eq!(activity_text(&model), "error: nope");
    republish_unrelated(&mut model, 3);
    assert_eq!(activity_text(&model), "error: nope");
}

/// Publishes a change that is unrelated to submissions, so the UI re-observes the Session.
fn republish_unrelated(model: &mut Model<FakeTerminal>, times: usize) {
    for _ in 0..times {
        publish_unrelated_change(model);
    }
}

/// Publishes a real change that no view of the UI shows: progress for a tool item that does
/// not exist. `update` publishes nothing for a closure that changes nothing.
fn publish_unrelated_change<T: MisoTerminal>(model: &mut Model<T>) {
    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            uuid::Uuid::new_v4(),
            crate::tool::context::ToolProgress {
                text: String::new(),
                data: None,
            },
        )
    });
}

#[test]
fn accepted_user_turn_clears_the_composer_once_across_many_frames() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(id, crate::agent::protocol::AcceptedSubmission::UserTurn);
    assert_eq!(model.composer_text(), "");

    // The user types again; the same outcome stays in the Session for many more frames.
    type_text(&mut model, "next");
    republish_unrelated(&mut model, 5);
    assert_eq!(model.composer_text(), "next");
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_submission_unlocks_the_composer_and_shows_the_error_once() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(id, crate::agent::protocol::AgentError::Other("nope".into()));
    assert_eq!(model.composer_text(), "rejected");
    assert_eq!(activity_text(&model), "error: nope");

    // The draft is editable again, and the stale outcome does not lock or re-report it.
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);
    type_text(&mut model, "!");
    republish_unrelated(&mut model, 3);
    assert_eq!(model.composer_text(), "rejected!");
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
}

#[test]
fn builtin_picker_permissions_exit_and_clear_act_exactly_once() {
    use crate::agent::protocol::{AcceptedSubmission, Builtin, UiPicker};

    // A picker opens once; after it is closed, later frames do not reopen it.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/help");
    let closed = rendered_picker(&mut model);
    model.accept_published(
        id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    assert_ne!(rendered_picker(&mut model), closed);
    model.update(UiMsg::PickerClose);
    let after_close = rendered_picker(&mut model);
    republish_unrelated(&mut model, 3);
    assert_eq!(rendered_picker(&mut model), after_close);

    // The permissions panel opens once.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/permissions");
    model.accept_published(
        id,
        AcceptedSubmission::Builtin(builtin_for_tab(ConfigTab::Permissions)),
    );
    assert!(model.config_open());
    model.close_config();
    republish_unrelated(&mut model, 3);
    assert!(!model.config_open());

    // /exit quits once.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/exit");
    model.accept_published(id, AcceptedSubmission::Builtin(Builtin::Exit));
    assert!(model.quit);
    model.quit = false;
    republish_unrelated(&mut model, 3);
    assert!(!model.quit);

    // /clear clears the draft once; what the user types afterwards stays.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/clear");
    model.accept_published(id, AcceptedSubmission::Builtin(Builtin::NewSession));
    assert_eq!(model.composer_text(), "");
    type_text(&mut model, "fresh");
    republish_unrelated(&mut model, 3);
    assert_eq!(model.composer_text(), "fresh");
}

// --- Provider Picker filters the Model Picker (T9) ---

fn provider_entries(openrouter: CredentialStatus) -> Vec<ProviderEntry> {
    vec![
        ProviderEntry {
            provider: crate::config::ProviderKind::OpenAi,
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderEntry {
            provider: crate::config::ProviderKind::OpenRouter,
            status: openrouter,
            current: false,
        },
    ]
}

/// A model whose Agent answered `/provider` with `entries`; the Provider Picker is open.
fn provider_picker_model(
    entries: Vec<ProviderEntry>,
) -> (
    Model<FakeTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    use crate::agent::protocol::{AcceptedSubmission, Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/provider");
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Providers(entries))),
    );
    (model, rx)
}

/// What the pickers area shows once the Provider Picker chain is closed: the same model state as
/// the open chains, so an open picker is told apart from a closed one.
fn closed_provider_picker_rows() -> Vec<String> {
    let (mut model, _rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.update(UiMsg::PickerClose);
    rendered_picker(&mut model)
}

fn missing_openrouter() -> CredentialStatus {
    CredentialStatus::Missing {
        hint: "set OPENROUTER_API_KEY".to_string(),
    }
}

fn snapshot_with_model(id: &str) -> Session {
    Session::with_settings(CallSettings::with_model(id.parse().unwrap()))
}

#[test]
fn provider_chain_sends_the_exact_model_id() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("openrouter"), "{rows}");

    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerSelect);
    assert!(
        rx.try_recv().is_err(),
        "picking a provider sends nothing yet"
    );
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("moonshotai/kimi-k3.1-pro"), "{rows}");
    assert!(
        !rows.contains("gpt-6.1-sol"),
        "only the chosen provider's models:\n{rows}"
    );

    model.update(UiMsg::PickerSelect);
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openrouter/moonshotai/kimi-k3.1-pro".parse().unwrap())
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn escape_at_each_provider_step_sends_no_command() {
    let closed = closed_provider_picker_rows();

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    assert_ne!(
        rendered_picker(&mut model),
        closed,
        "the Provider Picker is open"
    );
    model.update(UiMsg::PickerClose);
    assert_eq!(rendered_picker(&mut model), closed);
    model.update(UiMsg::PickerSelect);
    assert!(rx.try_recv().is_err());

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerSelect);
    assert_ne!(
        rendered_picker(&mut model),
        closed,
        "the Model Picker is open"
    );
    model.update(UiMsg::PickerClose);
    assert_eq!(
        rendered_picker(&mut model),
        closed,
        "Esc drops the whole chain"
    );
    model.update(UiMsg::PickerSelect);
    assert!(rx.try_recv().is_err());
}

#[test]
fn provider_chain_is_navigable_with_real_keys() {
    use tuirealm::event::Key;
    let closed = closed_provider_picker_rows();

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    assert!(rx.try_recv().is_err(), "picking a provider sends nothing");
    send_key(&mut model, Key::Enter);
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openrouter/moonshotai/kimi-k3.1-pro".parse().unwrap())
    );
    assert!(rx.try_recv().is_err());

    // Esc closes the chain at each step and sends nothing.
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Esc);
    assert_eq!(rendered_picker(&mut model), closed, "Esc on providers");
    let (mut model, mut rx2) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    send_key(&mut model, Key::Esc);
    assert_eq!(rendered_picker(&mut model), closed, "Esc on models");
    assert!(rx.try_recv().is_err() && rx2.try_recv().is_err());

    // Once closed, the Composer takes keys again.
    send_key(&mut model, Key::Char('x'));
    assert_eq!(model.composer_text(), "x");

    // Picking a Missing provider also ends the chain and frees the Composer.
    let (mut model, _rx) = provider_picker_model(provider_entries(missing_openrouter()));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    send_key(&mut model, Key::Char('y'));
    assert_eq!(model.composer_text(), "y");
}

#[test]
fn missing_provider_hint_renders_and_picking_it_shows_the_error() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(missing_openrouter()));
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("set OPENROUTER_API_KEY"), "{rows}");

    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerSelect);

    assert!(rx.try_recv().is_err(), "a Missing provider sends nothing");
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("openrouter has no credential: set OPENROUTER_API_KEY".to_string())
    );
}

#[test]
fn status_bar_holds_through_a_cross_provider_send_then_shows_the_new_id() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    let before = status_text(&model);
    assert!(before.contains("openai/gpt-6.1-sol"), "{before}");

    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerSelect);
    model.update(UiMsg::PickerSelect);
    assert!(matches!(rx.try_recv().unwrap(), Command::SetModel(_)));
    assert_eq!(
        status_text(&model),
        before,
        "no move while the Agent resolves"
    );

    model.publish(snapshot_with_model("openrouter/moonshotai/kimi-k3"));
    assert!(status_text(&model).contains("openrouter/moonshotai/kimi-k3"));
}

#[test]
fn model_picker_lists_the_snapshots_provider_after_a_switch() {
    let (mut model, _rx) = sink_model();
    model.publish(snapshot_with_model("openrouter/moonshotai/kimi-k3"));
    model.update(UiMsg::OpenPicker(PickerKind::Models));
    let rows = rendered_picker(&mut model).join("\n");
    // The picker shows the first rows of the OpenRouter catalog, not OpenAI's.
    assert!(rows.contains("anthropic/claude-opus-5.5"), "{rows}");
    assert!(!rows.contains("gpt-6.1-sol"), "{rows}");
}

#[test]
fn status_bar_reverts_after_an_error() {
    let (mut model, mut rx) = sink_model();
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    model.update(UiMsg::OpenPicker(PickerKind::Models));
    model.update(UiMsg::PickerMovePrevious);
    model.update(UiMsg::PickerSelect);
    let Command::SetModel(picked) = rx.try_recv().unwrap() else {
        panic!("expected SetModel")
    };
    assert!(status_text(&model).contains(&picked.to_string()));
    assert!(!status_text(&model).contains("openai/gpt-6.1-sol"));

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "switch failed".into(),
            ))
    });
    assert!(status_text(&model).contains("openai/gpt-6.1-sol"));
    assert!(!status_text(&model).contains(&picked.to_string()));
}

fn streaming_root() -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("par", TurnStatus::Streaming));
    session
}

fn preparation_failure() -> Vec<crate::agent::protocol::PreparationFailure> {
    vec![crate::agent::protocol::PreparationFailure {
        token: "@missing".into(),
        reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
    }]
}

fn append_assistant_turn<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
    let text = text.to_owned();
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn(&text, TurnStatus::Finalized))
    });
}

#[test]
fn an_interrupt_survives_an_unrelated_child_publish() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    model.publish_child(Session::default());

    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_visible());
}

#[test]
fn a_delta_published_while_the_agent_drains_a_cancelled_stream_keeps_interrupted() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("partial", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "interrupted");

    // The Session catches up with the cancel: the cancelled turn settles, the override is released.
    settle_cancelled_turn_then_finish(&mut model);
    assert_eq!(activity_text(&model), "");
    assert!(!model.activity_visible());
}

fn user_turn_with(status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        timestamp(),
        &["steer"],
        status,
    ))
}

fn replace_turns<T: MisoTerminal>(model: &mut Model<T>, turns: Vec<Turn>) {
    model.update_published(|session| {
        let mut slot = session.turns_mut_for_test();
        slot.clear();
        for turn in turns {
            slot.push(turn);
        }
    });
}

/// The same Session reports the cancelled turn Interrupted and the work finished.
fn settle_cancelled_turn_then_finish<T: MisoTerminal>(model: &mut Model<T>) {
    replace_turns(
        model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("partial", TurnStatus::Finalized),
        ],
    );
}

#[test]
fn a_steering_turn_coalesced_with_the_cancel_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    let mut session = streaming_root();
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Ready));
    model.publish(session);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn the_hold_read_through_the_ui_store_wins_over_an_active_turn_but_not_over_an_error() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    for turn in [
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("working", TurnStatus::Streaming),
    ] {
        session.turns_mut_for_test().push(turn);
    }
    model.publish(session);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    model.write_turn(TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "interrupted");

    model.write_turn(TurnSummary::Error("boom".into()));
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn the_hold_follows_the_open_assistant_turn_not_the_turn_index() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    for turn in [
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("first", TurnStatus::Finalized),
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("second", TurnStatus::Streaming),
    ] {
        session.turns_mut_for_test().push(turn);
    }
    model.publish(session);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("first", TurnStatus::Finalized),
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("second, more text", TurnStatus::Streaming),
        ],
    );
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("first", TurnStatus::Finalized),
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("second", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_steering_reply_already_streaming_after_the_cancel_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Streaming),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_stale_view_of_the_cancel_still_releases_for_the_steering_turn() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Submitting));
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Ready));
    model.publish(session);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("par", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_session_that_reports_the_interruption_releases_the_override() {
    let (mut model, _rx) = drained_model();
    let mut session = streaming_root();
    model.publish(session.clone());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    session.turns_mut_for_test().clear();
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Interrupted));
    model.publish(session);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    // A later streaming turn is genuine work again.
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("next", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_published_error_survives_a_publish_that_appends_a_turn() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn a_preparation_failure_notice_survives_a_turn_append() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_preparation_failures(preparation_failure())
    });
    let shown = activity_text(&model);
    assert!(shown.starts_with("error: @missing"), "{shown}");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), shown);
}

#[test]
fn live_error_wins_over_a_preparation_failure_arriving_in_the_same_publish() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()));
        session
            .live_mut()
            .set_preparation_failures(preparation_failure());
    });
    assert_eq!(activity_text(&model), "error: boom");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn live_error_still_shows_when_a_child_publishes_a_preparation_failure() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    let mut child = Session::default();
    child
        .live_mut()
        .set_preparation_failures(preparation_failure());
    model.publish_child(child);

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn the_git_probe_is_requested_once_when_work_ends_even_after_an_interrupt() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("partial", TurnStatus::Streaming))
    });
    settle_cancelled_turn_then_finish(&mut model);
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(model.background_rx.is_empty());
}

#[test]
fn a_steering_reply_ending_after_the_hold_releases_probes_git_again() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Streaming),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Finalized),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn selecting_the_current_model_leaves_no_pending_model() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));

    model.update(UiMsg::PickerSelect);
    model.update(UiMsg::PickerSelect);

    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openai/gpt-6.1-sol".parse().unwrap())
    );
    assert_eq!(model.pending_model(), None);
    assert_eq!(status_text(&model), "  Model: openai/gpt-6.1-sol");
}

/// The content the Status Bar, Mode Line and Activity Row hold for the stores as they are now.
/// Content built again is a new `Arc`.
type FooterContent = (Arc<Line<'static>>, Arc<Line<'static>>, Arc<str>);

fn footer_content(model: &mut Model<FakeTerminal>) -> FooterContent {
    (
        model
            .component_mut::<StatusBar>(Id::StatusBar)
            .unwrap()
            .current_line(),
        model
            .component_mut::<ModeLine>(Id::ModeLine)
            .unwrap()
            .current_line(),
        model
            .component_mut::<ActivityRow>(Id::ActivityRow)
            .unwrap()
            .current_text(),
    )
}

/// Which of the Status Bar, Mode Line and Activity Row kept the content they held at `before`.
fn footer_kept(before: &FooterContent, now: &FooterContent) -> (bool, bool, bool) {
    (
        Arc::ptr_eq(&before.0, &now.0),
        Arc::ptr_eq(&before.1, &now.1),
        Arc::ptr_eq(&before.2, &now.2),
    )
}

#[test]
fn a_tool_progress_publish_leaves_the_status_and_mode_rows_unchanged() {
    let tool_id = uuid::Uuid::new_v4();
    let mut model = test_model();
    model.publish(session_with_tool(
        &Session::default(),
        "shell",
        tool_id,
        true,
    ));
    let before = frame_text(&mut model);
    let content = footer_content(&mut model);

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "progress".into(),
                data: None,
            },
        )
    });
    let after = frame_text(&mut model);

    assert_eq!(
        footer_kept(&content, &footer_content(&mut model)),
        (true, true, true)
    );
    assert_eq!(status_text(&model), "  Model: openai/gpt-6.1-sol");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
    let last_rows = |frame: &str| {
        frame
            .lines()
            .rev()
            .take(2)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(last_rows(&before), last_rows(&after));
}

#[test]
fn a_child_only_publish_does_not_rebuild_the_footer_rows() {
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());
    let before = frame_text(&mut model);
    let content = footer_content(&mut model);

    let mut updated = child;
    updated.start_assistant_turn().unwrap();
    updated.append_response_text("distinctive marker text");
    model.publish_child(updated);
    frame_text(&mut model);

    assert_eq!(
        footer_kept(&content, &footer_content(&mut model)),
        (true, true, true)
    );
    let last_rows = |frame: &str| {
        frame
            .lines()
            .rev()
            .take(2)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(last_rows(&before), last_rows(&frame_text(&mut model)));
}

#[test]
fn each_footer_row_rebuilds_only_for_its_own_change() {
    let clock = FakeClock::new();
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    model.publish(Session::new());
    frame_text(&mut model);
    let base = footer_content(&mut model);

    // A Git Snapshot reaches only the Status Bar.
    model.git_probe_finished(Some(git_snapshot(Some("main"), Some((3, 1)))));
    let drawn = frame_text(&mut model);
    assert!(drawn.contains("⎇ main  (+3,-1)"), "{drawn}");
    let after_git = footer_content(&mut model);
    assert_eq!(footer_kept(&base, &after_git), (false, true, true));

    // A new mode reaches only the Mode Line.
    model.update_published(|session| session.live_mut().set_mode("plan"));
    let drawn = frame_text(&mut model);
    assert!(drawn.contains("plan mode"), "{drawn}");
    let after_mode = footer_content(&mut model);
    assert_eq!(footer_kept(&after_git, &after_mode), (true, false, true));

    // A spinner tick reaches only the Activity Row, and only while a spinner shows.
    model.write_turn(TurnSummary::Streaming);
    frame_text(&mut model);
    let streaming = footer_content(&mut model);
    assert_eq!(footer_kept(&after_mode, &streaming), (true, true, false));
    clock.advance(Duration::from_millis(250));
    frame_text(&mut model);
    assert_eq!(
        footer_kept(&streaming, &footer_content(&mut model)),
        (true, true, false)
    );
}

/// The Reviewer rows the open Agents tab draws, with the badge and marker trimmed off.
fn agents_tab_rows(model: &mut Model<FakeTerminal>) -> Vec<String> {
    frame_text(model)
        .lines()
        .filter(|row| row.contains("Reviewer"))
        .map(|row| row.trim().to_string())
        .collect()
}

#[test]
fn an_open_agents_tab_refreshes_when_the_root_delivers_a_childs_result() {
    use crate::agent::types::RunOutcome;
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    model.publish_child(child.clone());
    model.open_config(ConfigTab::Agents);
    assert!(agents_tab_rows(&mut model)[0].contains("running"));

    // The root shows the result before the child's own settled Session arrives.
    child
        .settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
        .unwrap();
    model.update_published(|root| {
        assert!(root.import_child_result(&child));
    });

    assert!(agents_tab_rows(&mut model)[0].contains("completed"));
}

#[test]
fn an_open_agents_tab_empties_when_a_new_session_clears_the_children() {
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    model.publish_child(viewport_child(&root, "Reviewer"));
    model.open_config(ConfigTab::Agents);
    assert_eq!(agents_tab_rows(&mut model).len(), 1);

    model.publish(Session::new());

    assert!(agents_tab_rows(&mut model).is_empty());
}

#[test]
fn picking_the_current_model_after_an_in_flight_pick_shows_the_current_model() {
    let (mut model, _rx) = sink_model();
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));

    model.set_model("openai/gpt-5.5".parse().unwrap());
    model.set_model("openai/gpt-6.1-sol".parse().unwrap());
    assert_eq!(status_text(&model), "  Model: openai/gpt-6.1-sol");

    // The Agent publishes the earlier pick first; the status must not flash it.
    model.publish(snapshot_with_model("openai/gpt-5.5"));
    assert_eq!(status_text(&model), "  Model: openai/gpt-6.1-sol");

    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    assert_eq!(model.pending_model(), None);
    assert_eq!(status_text(&model), "  Model: openai/gpt-6.1-sol");
}

#[test]
fn the_terminal_size_is_read_once_per_draw_and_stays_until_the_next() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            width: 40,
            ..FakeTerminal::default()
        }),
    )
    .unwrap();
    model.draw();
    assert_eq!(model.terminal_width(), 40);

    model.terminal.as_mut().unwrap().width = 20;
    assert_eq!(model.terminal_width(), 40, "no read between frames");
    model.draw();
    assert_eq!(model.terminal_width(), 20);
}

#[test]
fn a_harness_sets_the_size_without_a_terminal() {
    let mut model =
        Model::<FakeTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.set_terminal_size(50, 10);
    assert_eq!(model.terminal_width(), 50);
}

#[test]
fn a_question_does_not_accept_keys_before_it_has_been_drawn() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![asked_item(uuid::Uuid::new_v4())]);
    assert_eq!(harness.focus(), Some(Id::Question));

    // No frame has shown the question yet: the key was meant for something else.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);

    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn the_question_stays_armed_across_an_unrelated_child_publish() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let child = harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.waiting(root, vec![asked_item(uuid::Uuid::new_v4())]);
    harness.frame();
    clock.advance(Duration::from_millis(300));

    harness.update_child(child, |session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Finalized));
    });
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn question_drafts_do_not_survive_a_new_session() {
    let mut harness = UiHarness::new();
    let first = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(first, vec![asked_two_questions(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    let frame = harness.frame();
    assert!(frame.contains("✔ Question 1"), "{frame}");

    // A new session asks a question with the same call id: nothing answered carries over.
    let second = harness.root(Session::default());
    assert_ne!(first, second);
    harness.waiting(second, vec![asked_two_questions(tool_item_id)]);
    let frame = harness.frame();
    assert!(frame.contains("Choose language"), "{frame}");
    assert!(!frame.contains('✔'), "{frame}");
    assert!(frame.contains("❯ 1. Rust"), "{frame}");
}

/// Submits `draft` from the Composer and returns the submission id the Agent was sent.
fn submit_draft(
    model: &mut Model<RealmTerminal>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    draft: &str,
) -> uuid::Uuid {
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste(draft.into()));
    model.update(UiMsg::SubmitComposer(draft.into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    submission_id
}

fn reject_restored_user_turn(session: &mut Session, text: &str) {
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    session.reject_user_turn(turn_id).unwrap();
}

fn sink_realm_model() -> (
    Model<RealmTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    (model, rx)
}

#[test]
fn restorations_appear_in_the_publish_that_accepts_the_submission() {
    let (mut model, mut rx) = sink_realm_model();
    let id = submit_draft(&mut model, &mut rx, "submitted");

    model.update_published(|session| {
        reject_restored_user_turn(session, "restored");
        session
            .live_mut()
            .set_submission(id, Ok(crate::agent::protocol::AcceptedSubmission::UserTurn));
    });

    // The accepted draft is cleared first, then the restoration is put in the empty Composer.
    assert_eq!(model.composer_text(), "restored");
    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::AcknowledgeRestoration { .. }
    ));
}

#[test]
fn restorations_appear_in_the_publish_that_fails_the_submission() {
    let (mut model, mut rx) = sink_realm_model();
    let id = submit_draft(&mut model, &mut rx, "new draft");

    model.update_published(|session| {
        reject_restored_user_turn(session, "restored");
        session.live_mut().set_submission(
            id,
            Err(crate::agent::protocol::AgentError::Other(
                "disk full".into(),
            )),
        );
    });

    assert_eq!(model.composer_text(), "restored\n\nnew draft");
    assert_eq!(activity_text(&model), "error: disk full");
}

#[test]
fn ctrl_c_over_a_live_error_shows_interrupted_until_the_turn_inputs_change() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    // A child's progress is no turn input: the interruption stays.
    model.publish_child(Session::default());
    assert_eq!(activity_text(&model), "interrupted");

    // A turn input moves: the live error is shown again.
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("more", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn after_the_hold_is_released_a_later_turn_at_the_same_ordinal_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");

    // The cancelled turn settles: the hold is released.
    replace_turns(
        &mut model,
        vec![assistant_turn("par", TurnStatus::Interrupted)],
    );
    assert_eq!(activity_text(&model), "interrupted");

    // A later open turn lands at the ordinal that was held.
    replace_turns(
        &mut model,
        vec![assistant_turn("again", TurnStatus::Streaming)],
    );
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_plain_end_of_work_probes_git_once() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    replace_turns(
        &mut model,
        vec![assistant_turn("par", TurnStatus::Finalized)],
    );
    deliver_background_message(&mut model);
    // Later publishes that leave the work ended probe nothing more.
    append_assistant_turn(&mut model, "next");
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(model.background_rx.is_empty());
}

#[test]
fn work_ending_under_a_shown_error_still_probes_git() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    let probes = || calls.load(std::sync::atomic::Ordering::SeqCst);
    model.publish(streaming_root());
    assert_eq!(probes(), 0);

    // An error is shown over work that goes on: the shown turn stops being active.
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    deliver_background_message(&mut model);
    assert_eq!(probes(), 1);

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("more", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "error: boom");

    // The work ends under the error: it probes again.
    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Finalized),
            assistant_turn("more", TurnStatus::Finalized),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(probes(), 2);
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn a_handled_error_does_not_clear_a_later_pending_model() {
    let (mut model, _rx) = sink_model();
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });

    model.set_model("openai/gpt-5.5".parse().unwrap());
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");

    // The error is still on the Session while an unrelated turn lands: it is not new.
    append_assistant_turn(&mut model, "next");

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn a_root_that_starts_waiting_after_a_child_leaves_the_childs_prompt_shown() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");

    // The root's own call arrives while the user is answering the child: it queues behind it,
    // however the Session lists the two.
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("root call"), "{frame}");
}

#[test]
fn a_root_compaction_keeps_the_prompt_order_and_the_delivered_outcomes() {
    use crate::agent::types::RunOutcome;
    let mut harness = UiHarness::new();
    let mut root = Session::new();
    let root_id = harness.root(root.clone());

    // One child finished and its result reached the root's turns: it is delivered.
    let mut done = viewport_child_labeled(&root, "Finished", None, "Finished Task".into());
    harness.child(root_id, done.clone());
    done.settle_delegation(RunOutcome::Completed {
        response: "done".into(),
    })
    .unwrap();
    harness.child(root_id, done.clone());
    root.import_child_result(&done);
    root.test_select_child_results(true);
    root.test_accept_child_results();
    harness.root(root.clone());
    assert!(
        !agent_viewport_text(&mut harness.model).contains("Finished"),
        "a delivered child is not live"
    );

    // Another child waits first; the root waits after it.
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let waiting_root = session_awaiting(
        root.clone(),
        vec![simple_call(uuid::Uuid::new_v4(), "root call")],
    );
    harness.model.publish(waiting_root.clone());
    let frame = harness.frame();
    assert!(frame.contains("child call") && !frame.contains("root call"));

    // Compaction drops the root's `DelegatedResult` turn and leaves the rest.
    let mut compacted = waiting_root;
    compacted.turns_mut_for_test().remove(0);
    harness.model.publish(compacted);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("root call"), "{frame}");
    let live = agent_viewport_text(&mut harness.model);
    assert!(live.contains("Reviewing Authentication"), "{live}");
    assert!(
        !live.contains("Finished"),
        "the delivered outcome outlives the turn that carried it:\n{live}"
    );
}

fn agent_viewport_text(model: &mut Model<FakeTerminal>) -> String {
    agent_viewport_lines(model, 80, 10)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn after_a_clear_the_new_sessions_streamed_lines_reach_scrollback_and_the_old_ones_do_not_replay() {
    let mut model = scrollback_model(40);
    let mut old = Session::new();
    for index in 0..4 {
        old.turns_mut_for_test()
            .push(user_turn(&format!("old q{index}")));
        old.turns_mut_for_test().push(assistant_turn(
            &format!("old a{index}"),
            TurnStatus::Finalized,
        ));
    }
    model.publish(old.clone());
    assert!(model.stream.borrow().committed_line_cursor() > 4);

    // `/clear`: a new Session starts streaming, then settles.
    let mut fresh = Session::new();
    fresh.turns_mut_for_test().push(user_turn("new q"));
    fresh
        .turns_mut_for_test()
        .push(assistant_turn("new a", TurnStatus::Streaming));
    model.publish(fresh.clone());
    assert!(!inserted_text(&model).contains("new a"));
    fresh.turns_mut_for_test().pop();
    fresh
        .turns_mut_for_test()
        .push(assistant_turn("new a", TurnStatus::Finalized));
    model.publish(fresh.clone());
    model.draw();

    let history = inserted_text(&model);
    assert_once_in_order(
        &history,
        &["old q0", "old a0", "old q3", "old a3", "new q", "new a"],
    );
}

#[test]
fn todos_rebuilt_with_the_same_content_keep_the_checklist_scroll_and_replaced_ones_reset_it_once() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    model.update(UiMsg::ToggleTodos);
    let top = rendered_todos(&mut model);
    model.update(UiMsg::PageTodos(true));
    let scrolled = rendered_todos(&mut model);
    assert_ne!(scrolled, top);

    // The same todos in a new allocation: equal by value, so the scroll stays.
    model.update_published(|session| {
        let items: Vec<_> = session.todos().iter().cloned().collect();
        *session.todos_mut_for_test() = items.into_iter().collect();
    });
    assert_eq!(rendered_todos(&mut model), scrolled);

    // A replaced list resets the scroll once; later unrelated publishes leave it.
    model.update_published(|session| session.todos_mut_for_test()[1].content = "changed".into());
    assert_eq!(rendered_todos(&mut model), top);
    model.update(UiMsg::PageTodos(true));
    let paged = rendered_todos(&mut model);
    assert_ne!(paged, top);
    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rendered_todos(&mut model), paged);
}

/// The rows the prompt band was given by the last `prepare_frame`.
fn published_prompt_rows<T: MisoTerminal>(model: &Model<T>) -> Option<u16> {
    model.screen().prompt.map(|band| band.rows)
}

#[test]
fn the_prompt_band_is_wrapped_at_the_frames_width_for_the_prompt_on_screen() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let long = format!("run {}", "a long command ".repeat(8));
    let first = simple_call(uuid::Uuid::new_v4(), &long);
    harness.waiting(root, vec![first.clone()]);
    harness.frame();
    let wide = harness.model.prompt_desired_height(80);
    assert_eq!(published_prompt_rows(&harness.model), Some(wide));

    // A resize is wrapped at the new width in the very next frame.
    harness.model.terminal.as_mut().unwrap().width = 30;
    harness.frame();
    let narrow = harness.model.prompt_desired_height(30);
    assert!(narrow > wide, "{narrow} rows at 30 columns, {wide} at 80");
    assert_eq!(published_prompt_rows(&harness.model), Some(narrow));

    // After a key moves the prompt's selection, the next frame publishes the rows the prompt
    // now wants at the same width.
    harness.key(tuirealm::event::Key::Down);
    harness.frame();
    assert_eq!(
        published_prompt_rows(&harness.model),
        Some(harness.model.prompt_desired_height(30))
    );

    // A second call on the prompt changes its body.
    harness.waiting(
        root,
        vec![first, simple_call(uuid::Uuid::new_v4(), "another call")],
    );
    harness.frame();
    assert_eq!(
        published_prompt_rows(&harness.model),
        Some(harness.model.prompt_desired_height(30))
    );

    // A question replaces the approval with a prompt of another kind.
    harness.clear_waiting(root);
    harness.waiting(root, vec![asked_two_questions(uuid::Uuid::new_v4())]);
    harness.frame();
    assert!(harness.model.question_active());
    assert_eq!(
        published_prompt_rows(&harness.model),
        Some(harness.model.prompt_desired_height(30))
    );
}

#[test]
fn the_layout_sizes_the_prompt_from_the_rows_published_for_the_frame() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "a call")]);
    harness.frame();
    let wanted = harness.model.prompt_desired_height(80);
    assert_eq!(
        harness.model.todo_layout_metrics(80, 40, 0).prompt_height,
        wanted
    );

    // The draw reads the band `prepare_frame` published; it does not wrap the prompt again.
    harness.model.prompt_band.as_mut().unwrap().rows = wanted + 2;
    assert_eq!(
        harness.model.todo_layout_metrics(80, 40, 0).prompt_height,
        wanted + 2
    );

    // The next frame publishes what the prompt wants again.
    harness.frame();
    assert_eq!(
        harness.model.todo_layout_metrics(80, 40, 0).prompt_height,
        wanted
    );
}

#[test]
fn config_opens_on_settings_and_permissions_opens_on_permissions() {
    use crate::ui::realm::components::config::ConfigTab;
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.open_config_with("/config", ConfigTab::Settings);
    assert!(harness.model.config_open());
    let frame = harness.frame();
    assert!(
        frame.contains("Settings")
            && frame.contains("Permissions")
            && frame.contains("type to filter"),
        "{frame}"
    );

    // Opening another tab while the panel is open switches it instead of mounting twice.
    harness.open_config_with("/permissions", ConfigTab::Permissions);
    assert!(harness.frame().contains("Session rules (editable)"));

    harness.key(tuirealm::event::Key::Esc);
    assert!(!harness.model.config_open());
    harness.open_config();
    assert!(harness.frame().contains("Session rules (editable)"));
}

#[test]
fn choosing_a_theme_on_the_settings_tab_applies_it_and_saves_it() {
    use crate::ui::realm::components::config::ConfigTab;
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.model.update_published(|session| {
        session
            .live_mut()
            .set_config(Arc::new(crate::config::ConfigState::for_test(
                Default::default(),
                Path::new("/cfg/miso.toml"),
            )));
    });
    harness.open_config_with("/config", ConfigTab::Settings);
    harness.key(Key::Enter);
    harness.key(Key::Down);
    harness.key(Key::Down);
    harness.key(Key::Enter);
    assert_eq!(harness.model.current_theme_name(), "dracula");
    assert_eq!(
        harness.commands(),
        vec![Command::SetSetting(crate::config::Setting::Theme(
            "dracula".into()
        ))]
    );
}

#[test]
fn the_status_tab_draws_every_fact_from_the_session_and_metadata() {
    use crate::ui::realm::components::config::ConfigTab;
    let mut harness = UiHarness::new();
    harness.model.selection_metadata.auth_source = "OPENAI_API_KEY (env)".into();
    harness.model.selection_metadata.current_working_directory = "/work/tree".into();
    let session = Session::default();
    let id = session.id().to_string();
    harness.root(session);
    harness.model.update_published(|session| {
        session.live_mut().set_mode("plan");
        session
            .live_mut()
            .set_config(Arc::new(crate::config::ConfigState::for_test(
                Default::default(),
                Path::new("/cfg/miso.toml"),
            )));
    });
    harness.open_config_with("/config", ConfigTab::Status);
    let frame = harness.frame();
    for fact in [
        env!("CARGO_PKG_VERSION"),
        "/cfg/miso.toml",
        "plan",
        "OPENAI_API_KEY (env)",
        "/work/tree",
        id.as_str(),
        "Startup auth",
        "Reasoning effort",
    ] {
        assert!(frame.contains(fact), "{fact} missing from\n{frame}");
    }
    let root = harness.model.root().unwrap();
    let settings = root.settings();
    let (provider, model) = (
        settings.model.provider().to_string(),
        settings.model.model().to_string(),
    );
    assert!(
        frame.contains(&provider) && frame.contains(&model),
        "{frame}"
    );
    let effort_row = frame
        .lines()
        .find(|row| row.contains("Reasoning effort"))
        .unwrap();
    assert!(effort_row.contains("default"), "{effort_row}");

    // Up on the only row moves the keys to the tab row, Esc then closes.
    harness.key(tuirealm::event::Key::Up);
    harness.key(tuirealm::event::Key::Esc);
    assert!(!harness.model.config_open());
}

#[test]
fn a_theme_change_with_the_config_panel_open_re_themes_it_in_place() {
    use crate::ui::realm::components::config::ConfigTab;
    use tuirealm::ratatui::style::Color;
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.open_config_with("/config", ConfigTab::Settings);
    harness.frame();

    // The foreground of the active tab's label, read from the drawn buffer.
    fn active_tab_fg(harness: &UiHarness) -> Color {
        let buffer = harness
            .model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap();
        let row = buffer_row_string(buffer, 0);
        let x = row.find("Settings").expect(&row);
        let x = row[..x].chars().count() as u16;
        buffer[(x, 0)].fg
    }
    let before = active_tab_fg(&harness);
    assert_eq!(before, UiTheme::default().accent_bold.fg.unwrap());

    harness.model.apply_theme("dracula");
    harness.frame();

    assert!(harness.model.config_open());
    let after = active_tab_fg(&harness);
    assert_eq!(
        after,
        crate::ui::theme::resolve("dracula").accent_bold.fg.unwrap()
    );
    assert_ne!(before, after);
}

/// The built-in the Agent answers for the slash command that opens `tab`.
fn builtin_for_tab(tab: ConfigTab) -> crate::agent::protocol::Builtin {
    use crate::agent::protocol::{Builtin, UiPicker};
    match tab {
        ConfigTab::Permissions => Builtin::OpenPermissions,
        ConfigTab::Agents => Builtin::OpenPicker(UiPicker::Agents),
        ConfigTab::Settings | ConfigTab::Status => Builtin::OpenConfig(Vec::new()),
    }
}
