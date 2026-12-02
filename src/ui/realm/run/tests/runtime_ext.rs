use super::*;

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
            &self.composer_store,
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
        let screen = self.screen();
        app::measure(&mut self.app, &screen, (width, height)).layout
    }
}
