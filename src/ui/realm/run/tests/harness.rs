use super::*;

/// Drives a `Runtime<FakeTerminal>` the way the real terminal and agent loop
/// would — through `UiMsg` and the published Session, key events routed by whichever
/// component has focus, and a live command channel — and observes it only
/// through what a viewer or the agent loop could observe: the rendered
/// frame, which component has focus, and commands sent. Setup that is not
/// itself under test (building a `Session`, resizing the terminal) still
/// reaches `model` directly, the same private-but-visible-to-tests surface
/// every other test in this file already uses; only the assertions this
/// harness exists to replace stop reading `Runtime`'s internal
/// `inspector`/`approval_*`/`child_*` bookkeeping fields.
pub(super) struct UiHarness {
    pub(super) model: Runtime<FakeTerminal>,
    pub(super) commands_rx: crate::ui::store::test_support::ActionReceiver,
    // The most recently applied root session id, so `approval()` can decide
    // whether a batch is the root's own (matching `route_command` in
    // `agent_loop/root_subagents.rs`) or a child's (nested in the root's live state)
    // without the caller having
    // to repeat it on every call.
    pub(super) root: Option<uuid::Uuid>,
    /// The latest snapshot sent for each session, and the snapshot as it was before waiting
    /// calls were added to it.
    pub(super) sessions: std::collections::HashMap<uuid::Uuid, Session>,
    pub(super) bases: std::collections::HashMap<uuid::Uuid, Session>,
    /// The clock of a harness built by `new` or `with_terminal`, which the test moves by hand.
    pub(super) fake_clock: Option<FakeClock>,
}

impl UiHarness {
    /// An 80x24 terminal with a live command channel, matching how the real
    /// UI is wired.
    pub(super) fn new() -> Self {
        Self::with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        })
    }

    pub(super) fn with_terminal(terminal: FakeTerminal) -> Self {
        let fake = FakeClock::new();
        let mut harness = Self::build(terminal, fake.clock());
        harness.fake_clock = Some(fake);
        harness
    }

    /// An 80x24 terminal whose every draw moves the harness clock by `cost`.
    pub(super) fn with_draw_cost(cost: Duration) -> Self {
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
    pub(super) fn advance(&mut self, by: Duration) {
        self.fake_clock
            .as_ref()
            .expect("a harness built with its own clock moves that clock")
            .advance(by);
    }

    /// An 80x24 terminal whose time, and so the prompt's dwell, the test moves by hand.
    pub(super) fn with_clock(clock: Clock) -> Self {
        Self::build(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
            clock,
        )
    }

    pub(super) fn build(terminal: FakeTerminal, clock: Clock) -> Self {
        Self::build_with(terminal, clock, |opts| opts)
    }

    /// As `build`, with `opts` adjusted before the Runtime is built: what the Runtime is mounted
    /// with at startup is fixed then.
    pub(super) fn build_with(
        terminal: FakeTerminal,
        clock: Clock,
        adjust: impl FnOnce(RuntimeOpts<FakeTerminal>) -> RuntimeOpts<FakeTerminal>,
    ) -> Self {
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        let model = Runtime::new_test(adjust(
            RuntimeOpts::test(UiTheme::default())
                .with_terminal(terminal)
                .with_command_sink(tx)
                .with_clock(clock),
        ))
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

    /// Handles `msg`, which the Picker then sees as the event that follows it.
    pub(super) fn send(&mut self, msg: UiMsg) {
        self.model.handle_event(vec![msg]);
        self.model.forward_to_picker(&tuirealm::event::Event::Tick);
    }

    /// Ctrl-C reaches whichever component has focus.
    pub(super) fn ctrl_c(&mut self) {
        self.key_with_modifiers(
            tuirealm::event::Key::Char('c'),
            tuirealm::event::KeyModifiers::CONTROL,
        );
    }

    /// Esc reaches whichever component has focus.
    pub(super) fn esc(&mut self) {
        self.key(tuirealm::event::Key::Esc);
    }

    /// Asks for the picker `kind` as the Composer or the Agent does, and lets the Picker act on it.
    pub(super) fn open_picker(&mut self, kind: PickerKind) {
        open_picker(&mut self.model, kind);
    }

    /// A key event delivered to whichever component currently has focus, the
    /// same routing the real crossterm input listener performs.
    pub(super) fn key(&mut self, code: tuirealm::event::Key) {
        self.key_with_modifiers(code, tuirealm::event::KeyModifiers::NONE);
    }

    pub(super) fn key_with_modifiers(
        &mut self,
        code: tuirealm::event::Key,
        modifiers: tuirealm::event::KeyModifiers,
    ) {
        let id = *self.model.app.focus().unwrap();
        let event = tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent { code, modifiers });
        let msg = self.model.app.get_component_mut(&id).unwrap().on(&event);
        self.model.forward_to_picker(&event);
        self.model.handle_event(msg.into_iter().collect());
    }

    /// Decides the call the approval prompt has selected, the way the user does.
    pub(super) fn decide(&mut self, decision: Decision) {
        self.model.decide_by_key(decision);
    }

    /// Publishes the root session, the way the real agent loop publishes its own.
    pub(super) fn root(&mut self, session: Session) -> uuid::Uuid {
        let id = session.id();
        self.root = Some(id);
        self.sessions.insert(id, session.clone());
        self.model.publish(session);
        id
    }

    /// Opens the Agents picker and picks its first agent, the way a user opens the inspector.
    pub(super) fn inspect_first_agent(&mut self) {
        self.open_picker(PickerKind::Agents);
        self.key(tuirealm::event::Key::Enter);
    }

    /// A child session as the root lists it in its published live state.
    pub(super) fn child(&mut self, _root: uuid::Uuid, session: Session) -> uuid::Uuid {
        let id = session.id();
        self.sessions.insert(id, session.clone());
        self.model.publish_child(session);
        id
    }

    /// The child publishes a new version of its Session, changed by `f`.
    pub(super) fn update_child(&mut self, id: uuid::Uuid, f: impl FnOnce(&mut Session)) {
        let mut session = self.sessions[&id].clone();
        f(&mut session);
        let root = self.root.unwrap();
        self.child(root, session);
    }

    /// Re-sends the snapshot of session `id` with a completed response whose `items` wait for
    /// approval, the way the owning loop would. The root is published, a child's Session is
    /// listed in the root's live state.
    pub(super) fn waiting(&mut self, id: uuid::Uuid, items: Vec<Item>) {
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
    pub(super) fn waiting_child(&mut self, items: Vec<Item>) -> uuid::Uuid {
        let root = self.root.unwrap();
        let root_session = self.sessions[&root].clone();
        let child = self.child(root, viewport_child(&root_session, "Reviewer"));
        self.waiting(child, items);
        child
    }

    /// Re-sends session `id` as it was before `waiting`, so nothing waits any more.
    pub(super) fn clear_waiting(&mut self, id: uuid::Uuid) {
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
    pub(super) fn fail_prompt(
        &mut self,
        owner: uuid::Uuid,
        item: uuid::Uuid,
        failure: PromptFailure,
    ) {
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

    pub(super) fn reject(
        &mut self,
        owner: uuid::Uuid,
        item: uuid::Uuid,
        reason: DecisionRejection,
    ) {
        self.fail_prompt(owner, item, PromptFailure::Decision(reason));
    }

    /// Actions sent to the agent loop since the last call, in order.
    pub(super) fn commands(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.commands_rx.try_recv().ok()).collect()
    }

    /// As `commands`, with the Session each action was addressed to.
    pub(super) fn requests(&mut self) -> Vec<(uuid::Uuid, Action)> {
        std::iter::from_fn(|| self.commands_rx.try_recv_to().ok()).collect()
    }

    /// Types `/permissions` and delivers the Agent's acceptance, the round trip that opens the
    /// panel. The submission itself is the only command sent.
    pub(super) fn open_permissions(&mut self) {
        self.model.submit_composer("/permissions".into());
        let sent = self.commands();
        let [
            Action::SubmitComposer {
                submission_id,
                text,
            },
        ] = sent.as_slice()
        else {
            panic!("expected one SubmitComposer, got {sent:?}");
        };
        assert_eq!(text, "/permissions");
        let submission_id = *submission_id;
        self.model.accept_published(
            &self.commands_rx,
            submission_id,
            crate::agent::protocol::Outcome::Permissions,
        );
    }

    /// Types `/config` and delivers the Agent's acceptance with two providers, the round trip
    /// that opens the Config Prompt.
    pub(super) fn open_config(&mut self) {
        self.model.submit_composer("/config".into());
        let sent = self.commands();
        let [
            Action::SubmitComposer {
                submission_id,
                text,
            },
        ] = sent.as_slice()
        else {
            panic!("expected one SubmitComposer, got {sent:?}");
        };
        assert_eq!(text, "/config");
        let submission_id = *submission_id;
        self.model.accept_published(
            &self.commands_rx,
            submission_id,
            crate::agent::protocol::Outcome::Config(vec![crate::agent::protocol::ProviderEntry {
                provider: crate::config::ProviderKind::OpenAi,
                status: CredentialStatus::Available,
                current: true,
            }]),
        );
    }

    /// Renders one frame and returns it as plain text, one row per line.
    pub(super) fn frame(&mut self) -> String {
        self.model.draw();
        self.last_frame()
    }

    /// The text of the frame already on the fake terminal, without drawing.
    pub(super) fn last_frame(&self) -> String {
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

    /// The picker's status-area rows, reusing `rendered_picker`'s layout
    /// math. See `rendered_picker` for how a picker's kind and selection
    /// are identified from this text.
    pub(super) fn picker(&mut self) -> Vec<String> {
        rendered_picker(&mut self.model)
    }

    pub(super) fn focus(&self) -> Option<Id> {
        self.model.app.focus().copied()
    }
}

/// A clock that never moves, so the first spinner frame and the cursor are stable in tests.
pub(super) fn frozen_clock() -> Clock {
    let now = Instant::now();
    Arc::new(move || now)
}

impl<T> RuntimeOpts<T> {
    pub(super) fn test(theme: UiTheme) -> Self {
        Self {
            // Tests attach the Agent's view on their first publish.
            agent: AgentStore::detached(),
            terminal: None,
            theme,
            selection_metadata: StartupSelectionMetadata::default(),
            clock: frozen_clock(),
        }
    }

    pub(super) fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    pub(super) fn with_terminal(mut self, terminal: T) -> Self {
        self.terminal = Some(terminal);
        self
    }

    pub(super) fn with_command_sink(
        mut self,
        command_sink: crate::ui::store::agent::AgentCommandSink,
    ) -> Self {
        self.agent = self.agent.with_sink(command_sink);
        self
    }
}

impl<T: MisoTerminal> Runtime<T> {
    /// Makes `name` the active theme, as the Config Prompt does when one is chosen.
    pub(super) fn apply_theme(&mut self, name: &str) {
        let active = ActiveTheme::named(name);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Theme(Box::new(active)));
    }

    pub(super) fn close_picker(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
    }

    pub(super) fn permissions_open(&self) -> bool {
        self.ui
            .borrow()
            .select(crate::ui::store::ui::permissions_open)
    }

    pub(super) fn awaiting_any(&self) -> bool {
        crate::ui::store::agent::awaiting(self.agent.borrow().state()).is_some()
    }

    pub(super) fn waiting_prompt(&self) -> Option<PromptKind> {
        steps::waiting_prompt_kind(&self.agent)
    }

    pub(super) fn prompt_active(&self) -> bool {
        self.waiting_prompt().is_some()
    }

    pub(super) fn new_test(opts: RuntimeOpts<T>) -> ApplicationResult<Self> {
        let parts = RuntimeParts {
            listener_cfg: EventListenerCfg::default(),
            // The view is attached by the first `publish`, so a Runtime that never publishes
            // sees no Session.
            publisher: Some(crate::ui::store::test_support::LiveFixture::new()),
            git_probe: None,
            spawn_file_reference_search: false,
        };
        let mut model = Self::build(opts, parts)?;
        model.set_prompt_dwell(Duration::ZERO);
        Ok(model)
    }

    /// Decides the call the approval prompt has selected with the key of its option, as the user
    /// does: the prompt acts only once drawn. "Run once" is option 1, "Deny" option 2 on a call
    /// that offers no rules to remember (none of these tests' calls do).
    pub(super) fn decide_by_key(&mut self, decision: Decision) {
        self.draw();
        let digit = match decision {
            Decision::Approve { .. } => '1',
            Decision::Remember { .. } | Decision::Deny { .. } => '2',
        };
        let id = *self.app.focus().unwrap();
        let msg = self
            .app
            .get_component_mut(&id)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char(digit),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
        self.handle_event(msg.into_iter().collect());
    }

    /// Submits `text` as the user does: it is the draft, and Enter is pressed in the Composer.
    pub(super) fn submit_composer(&mut self, text: String) {
        self.composer_store
            .borrow_mut()
            .edit(&text, text.chars().count());
        send_key(self, tuirealm::event::Key::Enter);
    }

    /// Hands `event` to the Picker as the application does: it mirrors the Picker's
    /// `EventClause::Any` subscription and tuirealm's rule of skipping the focused component,
    /// which has already had the event.
    pub(super) fn forward_to_picker(
        &mut self,
        event: &tuirealm::event::Event<tuirealm::event::NoUserEvent>,
    ) {
        if self.app.focus() == Some(&Id::Picker) {
            return;
        }
        if let Some(picker) = self.app.get_component_mut(&Id::Picker) {
            picker.on(event);
        }
    }

    /// Sends `text` to the Agent as a built-in run from a picker would, with no draft involved.
    pub(super) fn submit(&mut self, text: String, source: SubmissionSource) {
        crate::ui::realm::submit::send_submission(
            &self.agent,
            &self.ui,
            &self.session_turn,
            text,
            source,
        );
    }

    /// Gives both prompts a real dwell; a test Runtime starts with none.
    pub(super) fn set_prompt_dwell(&mut self, dwell: std::time::Duration) {
        if let Some(prompt) = self
            .component_mut::<crate::ui::realm::components::permission_prompt::PermissionPrompt>(
                Id::Approval,
            )
        {
            prompt.set_dwell(dwell);
        }
        if let Some(prompt) = self
            .component_mut::<crate::ui::realm::components::question_prompt::QuestionPrompt>(
                Id::Question,
            )
        {
            prompt.set_dwell(dwell);
        }
    }

    pub(super) fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::detached(), EventListenerCfg::default())
    }

    pub(super) fn with_git_probe(mut self, probe: GitProbeFn) -> Self {
        self.git_probe = Some(probe);
        self
    }

    /// Sets the size directly, as a harness without a terminal does.
    pub(super) fn set_terminal_size(&mut self, width: u16, height: u16) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Resized(width, height));
    }

    /// Publishes `session` as the Agent would, without letting the UI observe it yet.
    pub(super) fn publish_unsynced(&mut self, session: Session) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        if publisher.live.session().id() != session.id() {
            // A new Session starts without the previous one's live state, as `/clear` does.
            publisher
                .live
                .edit_for_test(|current| current.live_mut().reset_for_new_session());
        }
        publisher.live.publish_for_test(&session);
        let view = publisher.view.clone();
        self.agent.borrow_mut().attach_view(view);
    }

    /// The Agent goes away: its Live Session is dropped, so the view reports itself closed.
    pub(super) fn disconnect_agent(&mut self) {
        let publisher = self.publisher.take().expect("test model has a publisher");
        self.agent.borrow_mut().attach_view(publisher.view.clone());
        drop(publisher.live);
        self.observe_agent();
    }

    /// The root lists a new version of a child's Session in its published live state.
    pub(super) fn publish_child(&mut self, child: Session) {
        self.update_published(|root| root.live_mut().put_child(child));
    }

    /// Runs the whole frame (`begin_frame`, `prepare_frame`, `view`): the test stand-in for one frame Tick.
    pub(super) fn draw(&mut self) {
        self.draw_frame().unwrap();
    }

    /// Changes the published Session in place, as the Agent's `LiveSession` does, and
    /// applies it.
    pub(super) fn update_published(&mut self, f: impl FnOnce(&mut Session)) {
        self.update_published_unsynced(f);
        self.read_terminal_size();
        self.observe_agent();
        self.prepare_frame();
    }

    /// Like `update_published`, without letting the UI observe the change yet.
    pub(super) fn update_published_unsynced(&mut self, f: impl FnOnce(&mut Session)) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.live.edit_for_test(f);
        let view = publisher.view.clone();
        self.agent.borrow_mut().attach_view(view);
    }

    /// The Agent accepts submission `id`: answers its request with the outcome and observes.
    pub(super) fn accept_published(
        &mut self,
        rx: &crate::ui::store::test_support::ActionReceiver,
        id: uuid::Uuid,
        accepted: crate::agent::protocol::Outcome,
    ) {
        self.reply_to_submission(rx, id, crate::ui::store::test_support::accepted(accepted));
    }

    /// The Agent fails submission `id`: answers its request with the error and observes.
    pub(super) fn fail_published(
        &mut self,
        rx: &crate::ui::store::test_support::ActionReceiver,
        id: uuid::Uuid,
        error: crate::agent::protocol::AgentError,
    ) {
        self.reply_to_submission(
            rx,
            id,
            crate::agent::protocol::Reply::Failed {
                message: error.to_string(),
            },
        );
    }

    /// Delivers `reply` to the request that carried submission `id`, then runs a frame.
    pub(super) fn reply_to_submission(
        &mut self,
        rx: &crate::ui::store::test_support::ActionReceiver,
        id: uuid::Uuid,
        reply: crate::agent::protocol::Reply,
    ) {
        rx.reply_to_submission(id, reply);
        self.read_terminal_size();
        self.observe_agent();
        self.prepare_frame();
    }

    /// Publishes `session` and applies it, the way one loop iteration does.
    pub(super) fn publish(&mut self, session: Session) {
        self.publish_unsynced(session);
        self.read_terminal_size();
        self.observe_agent();
        self.prepare_frame();
    }

    pub(super) fn theme(&self) -> UiTheme {
        self.ui.borrow().select(crate::ui::store::ui::theme)
    }

    /// The animation phase of the current frame, read once in `begin_frame`: whole `PHASE_PERIOD`s
    /// of clock time since the Runtime started. The spinner frame, the inspector title pulse and the thinking title all read it, so a frame
    /// that falls in the same period as the last one changes none of them.
    pub(super) fn phase(&self) -> usize {
        self.ui.borrow().select(crate::ui::store::ui::phase)
    }

    /// The terminal's width as of the latest `Resized`.
    pub(super) fn terminal_width(&self) -> u16 {
        self.ui.borrow().select(terminal_size).0
    }

    /// The frame's layout at `width` by `height`, as the App view measures it.
    pub(super) fn layout_at(&mut self, width: u16, height: u16) -> Layout {
        let prompt = self.screen().prompt;
        app::measure(&mut self.app, prompt, (width, height)).layout
    }

    /// Rows the shown prompt wants at `width`.
    pub(super) fn prompt_rows(&mut self, width: u16) -> Option<u16> {
        let prompt = self.screen().prompt;
        app::prompt_rows(&mut self.app, prompt, width)
    }
}
