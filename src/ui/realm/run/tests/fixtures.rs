use super::*;
use crate::agent::types::apply_decider;

/// A Status Bar over the Runtime's stores.
pub(super) fn status_bar_of<T: MisoTerminal>(model: &Runtime<T>) -> StatusBar {
    StatusBar::new(
        model.agent.clone(),
        model.ui.clone(),
        model.selection_metadata.current_model.clone(),
    )
}

/// Interrupt and error text lives in the Activity Row, never in the Status Bar.
pub(super) fn assert_no_exception_in_status_bar<T: MisoTerminal>(model: &Runtime<T>) {
    let text = status_text(model);
    assert!(
        !text.contains("interrupted") && !text.contains("error:"),
        "status bar carries exception text: {text}"
    );
}

pub(super) fn write_file(root: &Path, relative: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "content").unwrap();
}

pub(super) fn test_skills(root: &Path) -> Arc<crate::skills::SkillCatalog> {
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

pub(super) fn model_with_cwd(cwd: &Path) -> Runtime<FakeTerminal> {
    Runtime::new_test(RuntimeOpts {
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

/// Ctrl-T through the Composer: expands or collapses the Checklist.
pub(super) fn toggle_todos<T: MisoTerminal>(model: &mut Runtime<T>) {
    send_key_with_modifiers(
        model,
        tuirealm::event::Key::Char('t'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
}

/// PgDn (`down`) or PgUp through the Composer: pages the Checklist.
pub(super) fn page_todos<T: MisoTerminal>(model: &mut Runtime<T>, down: bool) {
    send_key(
        model,
        if down {
            tuirealm::event::Key::PageDown
        } else {
            tuirealm::event::Key::PageUp
        },
    );
}

/// Ctrl-T to whichever component has the keyboard, as the input listener routes it.
pub(super) fn toggle_todos_to_focus<T: MisoTerminal>(model: &mut Runtime<T>) {
    let id = *model.app.focus().unwrap();
    let msg = model
        .app
        .get_component_mut(&id)
        .unwrap()
        .on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('t'),
                modifiers: tuirealm::event::KeyModifiers::CONTROL,
            },
        ));
    model.handle_event(msg.into_iter().collect());
}

pub(super) fn send_key<T: MisoTerminal>(model: &mut Runtime<T>, code: tuirealm::event::Key) {
    send_key_with_modifiers(model, code, tuirealm::event::KeyModifiers::NONE);
}

/// A key for whoever the Screen gives the keys to among the Composer and the Modal pickers (a
/// prompt, the permissions panel and the inspector have their own helpers); then the subscribers
/// see it and the Screen is re-derived, as `frame_or_wake` does.
pub(super) fn send_key_with_modifiers<T: MisoTerminal>(
    model: &mut Runtime<T>,
    code: tuirealm::event::Key,
    modifiers: tuirealm::event::KeyModifiers,
) {
    let event = tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent { code, modifiers });
    let target = match model.screen().keys {
        crate::ui::store::screen::Keys::Picker => Id::Picker,
        _ => Id::Composer,
    };
    let msg = model.app.get_component_mut(&target).unwrap().on(&event);
    model.forward_to_picker(&event);
    model.handle_event(msg.into_iter().collect());
    model.focus_keys(false);
}

/// The next event reaches the Picker, whoever has the keys, and the Screen is re-derived. A picker
/// asked for opens on the next event, at most a frame later.
pub(super) fn tick_picker<T: MisoTerminal>(model: &mut Runtime<T>) {
    model
        .app
        .get_component_mut(&Id::Picker)
        .unwrap()
        .on(&tuirealm::event::Event::Tick);
    model.focus_keys(false);
}

/// Asks for the picker `kind` as the Composer or the Agent does, and lets the Picker act on it.
pub(super) fn open_picker<T: MisoTerminal>(model: &mut Runtime<T>, kind: PickerKind) {
    model
        .ui
        .borrow_mut()
        .dispatch(crate::ui::store::ui::UiAction::OpenPicker(
            kind.try_into().expect("a kind with no providers to list"),
        ));
    tick_picker(model);
}

/// Gives the Composer a draft of `lines` lines.
pub(super) fn set_composer_lines<T: MisoTerminal>(model: &mut Runtime<T>, lines: usize) {
    model
        .composer_store
        .borrow_mut()
        .edit(&"x\n".repeat(lines - 1), 0);
}

/// The Picker component, as mounted.
pub(super) fn picker<T: MisoTerminal>(model: &Runtime<T>) -> &Picker {
    model
        .app
        .get_component(&Id::Picker)
        .and_then(|component| component.as_any().downcast_ref::<Picker>())
        .unwrap()
}

/// The rows the Picker asks the layout for.
pub(super) fn picker_rows<T: MisoTerminal>(model: &mut Runtime<T>) -> u16 {
    model
        .component_mut::<Picker>(Id::Picker)
        .unwrap()
        .desired_height(80)
}

/// A File Reference search numbered `generation` finds `files`; the next Tick takes them in.
pub(super) fn deliver_file_search<T: MisoTerminal>(
    model: &mut Runtime<T>,
    generation: u64,
    files: &[&str],
) {
    picker(model).deliver_search(
        generation,
        files
            .iter()
            .copied()
            .map(FileReference::from_path)
            .collect(),
    );
    model.forward_to_picker(&tuirealm::event::Event::Tick);
}

/// The latest File Reference search finishes with `files`.
pub(super) fn finish_file_search<T: MisoTerminal>(model: &mut Runtime<T>, files: &[&str]) {
    let generation = picker(model).search_generation();
    deliver_file_search(model, generation, files);
}

/// Renders one frame and returns the todo view's header row plus its first
/// content row (or fewer, if the view is empty/hidden) — the same area
/// `Runtime::view` draws `TodoView::lines()` into. Reuses
/// `Runtime::layout_at`/`Layout::areas` like `rendered_picker` does.
/// The header alone (`· Full · PgUp/PgDn` for the expanded view vs `· N
/// hidden` for the compact one) distinguishes full/compact; the first
/// content row is what "scrolled" vs "back at the top" looks like from
/// outside the component. Deliberately limited to these two rows rather
/// than the whole area: `TodoView::lines()` clamps `scroll` while
/// rendering, and the *number* of visible rows shifts with unrelated
/// layout changes (e.g. the activity row appearing/disappearing as a turn
/// starts streaming) even when scroll itself hasn't moved, so comparing
/// full snapshots would flag those as spurious differences. Not meaningful
/// while approval is active: `Runtime::view` then renders only the
/// `Approval` component over the whole frame, so there is no todos area to
/// read back.
pub(super) fn rendered_todos(model: &mut Runtime<FakeTerminal>) -> Vec<String> {
    model.draw();
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.layout_at(width, height);
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        width,
        metrics.viewport_height,
    ));
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.todos.y..areas.todos.y + areas.todos.height)
        .take(2)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

/// A shell call waiting for approval, as a snapshot carries it.
pub(super) fn awaiting_item(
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

pub(super) fn simple_call(id: uuid::Uuid, title: &str) -> Item {
    awaiting_item(id, title, serde_json::json!({}), None)
}

/// `session` with a completed response whose `items` wait for the user.
pub(super) fn session_awaiting(mut session: Session, items: Vec<Item>) -> Session {
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::AwaitingToolResponse,
        items,
    ));
    session
}

pub(super) fn viewport_child(root: &Session, name: &str) -> Session {
    viewport_child_labeled(
        root,
        name,
        Some(crate::agent::types::AgentColor::Purple),
        "Reviewing Authentication".into(),
    )
}

pub(super) fn viewport_child_labeled(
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
pub(super) fn observe_agent_blocks<T: MisoTerminal>(model: &mut Runtime<T>, width: u16) {
    model
        .component_mut::<AgentBlocks>(Id::AgentBlocks)
        .unwrap()
        .budgeted_height(width, 10);
}

/// The agent blocks' projection cache, as the last measure left it.
pub(super) fn agent_blocks_view<T: MisoTerminal>(
    model: &mut Runtime<T>,
) -> &crate::ui::views::AgentBlocksView {
    model
        .component_mut::<AgentBlocks>(Id::AgentBlocks)
        .unwrap()
        .view_for_test()
}

pub(super) fn proposing_batch(item: uuid::Uuid, propose: &[&str]) -> Vec<Item> {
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

pub(super) fn permission_rule(text: &str) -> crate::agent::shell_permissions::PermissionRule {
    crate::agent::shell_permissions::PermissionRule::try_from(text.to_owned()).unwrap()
}

pub(super) fn user_turn(text: &str) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        timestamp(),
        &[text],
        UserTurnStatus::Done,
    ))
}

pub(super) fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
    assistant_turn_with_items(status, vec![Item::Response(ResponseItem::for_test(text))])
}

pub(super) fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

pub(super) fn assistant_turn_with_thinking(
    thinking: &str,
    response: &str,
    status: TurnStatus,
) -> Turn {
    assistant_turn_with_items(
        status,
        vec![
            Item::Reasoning(ReasoningItem::new(thinking, ReasoningItemStatus::Running)),
            Item::Response(ResponseItem::for_test(response)),
        ],
    )
}

pub(super) fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub(super) fn todo_session(count: usize) -> Session {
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

pub(super) fn todo_model() -> Runtime<FakeTerminal> {
    Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            width: 40,
            screen_height: Some(16),
            ..Default::default()
        }),
    )
    .unwrap()
}

pub(super) fn sink_model() -> (
    Runtime<FakeTerminal>,
    crate::ui::store::test_support::ActionReceiver,
) {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    let model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx)
}

/// Puts `text` in the Composer, presses Enter and returns the one submission
/// the model sent. The text must reach the Agent unchanged.
pub(super) fn submit_pasted(
    model: &mut Runtime<FakeTerminal>,
    rx: &mut crate::ui::store::test_support::ActionReceiver,
    text: &str,
) -> uuid::Uuid {
    paste_text(model, text);
    send_key(model, tuirealm::event::Key::Enter);
    let Action::SubmitComposer {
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

pub(super) fn accept(
    model: &mut Runtime<FakeTerminal>,
    submission_id: uuid::Uuid,
    accepted: crate::agent::protocol::AcceptedSubmission,
) {
    model.accept_published(submission_id, accepted);
    // A picker the built-in asks for opens on the next event.
    tick_picker(model);
}

pub(super) fn test_model() -> Runtime<FakeTerminal> {
    Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap()
}

/// A `question` call waiting for the user's answer.
pub(super) fn asked_item(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[{"id":"a","question":"Choose language", "options":[{"label":"Rust"}]}]}).to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

pub(super) fn scrollback_model(width: u16) -> Runtime<FakeTerminal> {
    let terminal = FakeTerminal {
        width,
        last_height: 24,
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    Runtime::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
        .unwrap()
}

pub(super) fn assert_once_in_order(history: &str, needles: &[&str]) {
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

/// Submits `text` from the Composer and has the Agent accept it as a User Turn.
pub(super) fn submit_and_accept(
    model: &mut Runtime<FakeTerminal>,
    rx: &mut crate::ui::store::test_support::ActionReceiver,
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

pub(super) fn git_snapshot(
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
pub(super) fn deliver_background_message<T: MisoTerminal>(model: &mut Runtime<T>) {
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
    model.handle_event(vec![msg]);
}

pub(super) fn counting_probe(
    calls: Arc<std::sync::atomic::AtomicUsize>,
    snapshot: Option<crate::ui::views::footer::GitSnapshot>,
) -> GitProbeFn {
    Arc::new(move |_root, _timeout| {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        snapshot.clone()
    })
}

pub(super) fn idle_model() -> Runtime<RealmTerminal> {
    Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
        .unwrap()
}

/// Puts the model mid-turn through public input: a snapshot with a pending user turn.
pub(super) fn start_work<T: MisoTerminal>(model: &mut Runtime<T>) {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("work"))
    })
    .unwrap();
    model.publish(session);
}

/// A clock the test moves by hand, injected through `RuntimeOpts::with_clock`.
#[derive(Clone)]
pub(super) struct FakeClock(Arc<Mutex<Instant>>);

impl FakeClock {
    pub(super) fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    pub(super) fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }

    pub(super) fn clock(&self) -> Clock {
        let now = self.0.clone();
        Arc::new(move || *now.lock().unwrap())
    }
}

/// A key for the component that has the keys, then what the Runtime does after any event.
fn press_focused<T: MisoTerminal>(
    model: &mut Runtime<T>,
    code: tuirealm::event::Key,
    modifiers: tuirealm::event::KeyModifiers,
) {
    let id = *model.app.focus().unwrap();
    let event = tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent { code, modifiers });
    let msg = model.app.get_component_mut(&id).unwrap().on(&event);
    model.handle_event(msg.into_iter().collect());
    model.focus_keys(false);
}

/// Ctrl-C reaches whoever has the keys.
pub(super) fn ctrl_c<T: MisoTerminal>(model: &mut Runtime<T>) {
    press_focused(
        model,
        tuirealm::event::Key::Char('c'),
        tuirealm::event::KeyModifiers::CONTROL,
    );
}

/// Esc reaches whoever has the keys.
pub(super) fn esc<T: MisoTerminal>(model: &mut Runtime<T>) {
    press_focused(
        model,
        tuirealm::event::Key::Esc,
        tuirealm::event::KeyModifiers::NONE,
    );
}

/// A `question` call with two questions, "a" and "b", waiting for the user's answer.
pub(super) fn asked_two_questions(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[
        {"id":"a","question":"Choose language","options":[{"label":"Rust"},{"label":"Go"}]},
        {"id":"b","question":"Choose editor","options":[{"label":"Vim"}]},
    ]})
    .to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

pub(super) fn drained_model() -> (
    Runtime<FakeTerminal>,
    crate::ui::store::test_support::ActionReceiver,
) {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    let model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx)
}

/// Publishes a real change that no view of the UI shows: progress for a tool item that does
/// not exist. `update` publishes nothing for a closure that changes nothing.
pub(super) fn publish_unrelated_change<T: MisoTerminal>(model: &mut Runtime<T>) {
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

pub(super) fn provider_entries(openrouter: CredentialStatus) -> Vec<ProviderEntry> {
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
pub(super) fn provider_picker_model(
    entries: Vec<ProviderEntry>,
) -> (
    Runtime<FakeTerminal>,
    crate::ui::store::test_support::ActionReceiver,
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

pub(super) fn snapshot_with_model(id: &str) -> Session {
    Session::with_settings(CallSettings::with_model(id.parse().unwrap()))
}

pub(super) fn streaming_root() -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("par", TurnStatus::Streaming));
    session
}

pub(super) fn append_assistant_turn<T: MisoTerminal>(model: &mut Runtime<T>, text: &str) {
    let text = text.to_owned();
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn(&text, TurnStatus::Finalized))
    });
}

pub(super) fn replace_turns<T: MisoTerminal>(model: &mut Runtime<T>, turns: Vec<Turn>) {
    model.update_published(|session| {
        let mut slot = session.turns_mut_for_test();
        slot.clear();
        for turn in turns {
            slot.push(turn);
        }
    });
}

pub(super) use crate::ui::realm::layout::{
    ACTIVITY_HEIGHT, MIN_COMPOSER_HEIGHT, MIN_STREAM_HEIGHT, STATUS_HEIGHT,
};
use crate::ui::realm::layout::{Layout, LayoutInputs, PickerFooter};

/// The layout of a `height`-row terminal with a draft of `composer_lines`, no stream, no
/// checklist and no prompt, through the one entry point `layout::measure`.
pub(super) fn measured(
    height: u16,
    composer_lines: u16,
    activity_visible: bool,
    picker: Option<PickerFooter>,
) -> Layout {
    crate::ui::realm::layout::measure(
        LayoutInputs {
            terminal_height: height,
            composer_lines,
            stream_lines: 0,
            activity_visible,
            picker,
            todo_rows: 0,
            prompt_rows: None,
        },
        |_| 0,
    )
}

/// A non-modal picker with `items` rows, like the Command Picker.
pub(super) fn picker_of(items: usize) -> PickerFooter {
    PickerFooter {
        modal: false,
        body_rows: u16::try_from(items.max(1)).unwrap(),
    }
}
