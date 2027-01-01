use super::*;

impl<T> RuntimeOpts<T> {
    pub(super) fn test(theme: miso_core::config::ThemeName) -> Self {
        Self {
            // `new_test` replaces it with a Client over the Runtime's fixture.
            agent: miso_ui_store::test_support::detached_over(
                &miso_ui_store::agent::remote::fake::FakeConnection::default(),
            ),
            terminal: None,
            theme,
            selection_metadata: StartupSelectionMetadata::default(),
            clock: frozen_clock(),
            wall_clock: fixed_wall_clock(),
            frame_busy: Default::default(),
        }
    }

    pub(super) fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    pub(super) fn with_wall_clock(mut self, wall_clock: WallClock) -> Self {
        self.wall_clock = wall_clock;
        self
    }

    pub(super) fn with_spinner_verbs(mut self, verbs: miso_core::config::SpinnerVerbs) -> Self {
        self.selection_metadata.spinner_verbs = verbs;
        self
    }

    pub(super) fn with_terminal(mut self, terminal: T) -> Self {
        self.terminal = Some(terminal);
        self
    }
}

impl<T: MisoTerminal> Runtime<T> {
    /// Makes `name` the active theme, as the Config Prompt does when one is chosen.
    pub(super) fn apply_theme(&mut self, name: &str) {
        let active = ThemeName::parse(name);
        self.ui.borrow_mut().dispatch(UiAction::Theme(active));
    }

    pub(super) fn permissions_open(&self) -> bool {
        self.ui.borrow().select(miso_ui_store::ui::permissions_open)
    }

    pub(super) fn awaiting_any(&self) -> bool {
        miso_ui_store::agent::awaiting(self.agent.borrow().state()).is_some()
    }

    /// A Runtime whose Agent Store is a Client over the Runtime's fixture: what the test
    /// publishes reaches the store as protocol Snapshots, and what the store sends is read with
    /// `receiver`.
    pub(super) fn new_test(mut opts: RuntimeOpts<T>) -> ApplicationResult<Self> {
        let fixture = miso_ui_store::test_support::LiveFixture::new();
        opts.agent = fixture.store();
        Self::new_test_with(opts, Some(fixture))
    }

    /// A Runtime over the store `opts` carries (a test that brings its own connection): it has no
    /// publisher.
    pub(super) fn new_test_over(opts: RuntimeOpts<T>) -> ApplicationResult<Self> {
        Self::new_test_with(opts, None)
    }

    fn new_test_with(
        opts: RuntimeOpts<T>,
        fixture: Option<miso_ui_store::test_support::LiveFixture>,
    ) -> ApplicationResult<Self> {
        let parts = RuntimeParts {
            listener_cfg: EventListenerCfg::default(),
            editor_name: "vi".into(),
            publisher: fixture,
        };
        let mut model = Self::build(opts, parts)?;
        model.set_prompt_dwell(Duration::ZERO);
        Ok(model)
    }

    /// What the Agent receives from this Runtime's store, and a way to answer it.
    pub(super) fn receiver(&self) -> miso_ui_store::test_support::ActionReceiver {
        self.publisher
            .as_ref()
            .expect("test model has a publisher")
            .receiver()
    }

    /// Folds what the Agent sent into the store and observes it, as a frame does for the Session
    /// (it skips the Phase and the Daemon's Git answer, `take_daemon_git`).
    pub(super) fn observe_sent(&mut self) {
        miso_ui_store::test_support::drain_load(&mut self.agent.borrow_mut());
        self.read_terminal_size();
        self.observe_agent();
    }

    /// Decides the call the approval prompt has selected with the key of its option, as the user
    /// does: the prompt acts only once drawn. "Allow once" is option 1, "Deny" option 2 on a call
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
        miso_ui_views::send_submission(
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
        if let Some(prompt) = self.component_mut::<miso_ui_views::PermissionPrompt>(Id::Approval) {
            prompt.set_dwell(dwell);
        }
        if let Some(prompt) = self.component_mut::<miso_ui_views::QuestionPrompt>(Id::Question) {
            prompt.set_dwell(dwell);
        }
        if let Some(prompt) = self.component_mut::<miso_ui_views::TrustPrompt>(Id::Trust) {
            prompt.set_dwell(dwell);
        }
        if let Some(prompt) =
            self.component_mut::<miso_ui_views::ProjectServersPrompt>(Id::ProjectServers)
        {
            prompt.set_dwell(dwell);
        }
    }

    pub(super) fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::detached(), EventListenerCfg::default())
    }

    /// The whole root Session the Agent holds, which the store holds a Window of.
    pub(super) fn published_session(&self) -> Session {
        let publisher = self.publisher.as_ref().expect("test model has a publisher");
        publisher.live.session().clone()
    }

    /// Publishes `session` as the Agent would, without letting the UI observe it yet.
    pub(super) fn publish_unsynced(&mut self, session: Session) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        if publisher.live.session().id() == session.id() {
            publisher.publish(&session);
        } else {
            // A new Session starts without the previous one's live state, as `/clear` does.
            publisher.seat_on(&session);
        }
    }

    /// The connection to the Agent drops and cannot be made again; no frame has seen it yet.
    pub(super) fn agent_drops(&self) {
        let wire = &self
            .publisher
            .as_ref()
            .expect("test model has a publisher")
            .wire;
        wire.stop();
        wire.arrive(miso_client::Inbound::Disconnected(None));
    }

    /// The connection to the Agent drops and cannot be made again, and a frame sees it.
    pub(super) fn disconnect_agent(&mut self) {
        let wire = self
            .publisher
            .as_ref()
            .expect("test model has a publisher")
            .wire
            .clone();
        miso_ui_store::test_support::disconnect(&wire, &mut self.agent.borrow_mut());
        self.observe_agent();
    }

    /// The Agent restores a rejected turn `text` to this Client: the turn is in the Session, and
    /// the answer to this Client's Cancel names it (a restoration a Client was not told of stays
    /// hidden). Nothing observes either yet.
    pub(super) fn restores_unsynced(
        &mut self,
        rx: &mut miso_ui_store::test_support::ActionReceiver,
        text: &str,
    ) {
        let mut turn = None;
        self.update_published_unsynced(|session| {
            turn = Some(miso_ui_store::test_support::rejected_turn(session, text))
        });
        assert!(self.agent.borrow_mut().cancel(None));
        let sent = rx.try_recv().expect("the Cancel was sent");
        assert!(
            matches!(sent, miso_core::protocol::Action::Cancel { .. }),
            "{sent:?}"
        );
        let id = rx.last_request_id().unwrap();
        rx.reply_to(
            id,
            miso_ui_store::test_support::accepted(miso_core::protocol::Outcome::Restored {
                turn_ids: vec![turn.unwrap()],
            }),
        );
    }

    /// As `restores_unsynced`, then a frame observes it.
    pub(super) fn restores(
        &mut self,
        rx: &mut miso_ui_store::test_support::ActionReceiver,
        text: &str,
    ) {
        self.restores_unsynced(rx, text);
        self.observe_sent();
    }

    /// The Agent streams `text` into the turn in progress, as a running Daemon sends it: nothing
    /// else on the Session is rebuilt.
    pub(super) fn streams(&mut self, text: &str) {
        self.publisher
            .as_mut()
            .expect("test model has a publisher")
            .stream(miso_core::types::event::LiveDelta::TextChunk {
                item_id: uuid::Uuid::new_v4(),
                text: text.to_owned(),
            });
        self.observe_sent();
    }

    /// The Agent sends one Live Change of child `id`'s own feed.
    pub(super) fn child_progress(&mut self, id: uuid::Uuid, change: miso_core::types::LiveChange) {
        self.publisher
            .as_mut()
            .expect("test model has a publisher")
            .child_live_change(id, change);
        self.observe_sent();
    }

    /// The Agent streams one delta of child `id`'s own feed.
    pub(super) fn child_stream(
        &mut self,
        id: uuid::Uuid,
        delta: miso_core::types::event::LiveDelta,
    ) {
        self.publisher
            .as_mut()
            .expect("test model has a publisher")
            .child_stream(id, delta);
        self.observe_sent();
    }

    /// Child `id` starts an assistant turn and streams `text` into it, as two deltas of its feed.
    pub(super) fn child_says(&mut self, id: uuid::Uuid, text: &str) {
        use miso_core::types::event::LiveDelta;
        self.child_stream(
            id,
            LiveDelta::AssistantTurnStarted {
                turn_id: uuid::Uuid::new_v4(),
                started_at: chrono::Utc::now(),
            },
        );
        self.child_stream(
            id,
            LiveDelta::TextChunk {
                item_id: uuid::Uuid::new_v4(),
                text: text.into(),
            },
        );
    }

    /// The root lists a new version of a child's Session.
    pub(super) fn publish_child(&mut self, child: Session) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.put_child(child);
        self.observe_sent();
    }

    /// The Daemon ends Subagent `child`, which settled: the root's `ChildEnded`, applied.
    pub(super) fn child_ended(&mut self, child: &Session) {
        let delegation = child.delegation().expect("a Subagent");
        let outcome = delegation.outcome().expect("settled").clone();
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.live_change(miso_core::types::LiveChange::ChildEnded {
            session_id: child.id(),
            context_breakdown: child.assignment_breakdown(),
            outcome,
        });
        self.observe_sent();
    }

    /// Runs the whole frame (`begin_frame`, `prepare_frame`, `view`): the test stand-in for one frame Tick.
    pub(super) fn draw(&mut self) {
        self.draw_frame().unwrap();
    }

    /// Changes the published Session in place, as the Agent's `LiveSession` does, and
    /// applies it.
    pub(super) fn update_published(&mut self, f: impl FnOnce(&mut Session)) {
        self.update_published_unsynced(f);
        self.observe_sent();
    }

    /// Like `update_published`, without letting the UI observe the change yet.
    pub(super) fn update_published_unsynced(&mut self, f: impl FnOnce(&mut Session)) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.edit(f);
    }

    /// The Agent accepts submission `id`: answers its request with the outcome and observes.
    pub(super) fn accept_submission(
        &mut self,
        rx: &miso_ui_store::test_support::ActionReceiver,
        id: uuid::Uuid,
        accepted: miso_core::protocol::Outcome,
    ) {
        self.reply_to_submission(rx, id, miso_ui_store::test_support::accepted(accepted));
    }

    /// The Agent rejects submission `id`: answers its request `Rejected` and observes.
    pub(super) fn reject_submission(
        &mut self,
        rx: &miso_ui_store::test_support::ActionReceiver,
        id: uuid::Uuid,
        reason: miso_core::types::event::Rejection,
    ) {
        self.reply_to_submission(rx, id, miso_core::protocol::Reply::Rejected { reason });
    }

    /// Delivers `reply` to the request that carried submission `id`, then runs a frame.
    pub(super) fn reply_to_submission(
        &mut self,
        rx: &miso_ui_store::test_support::ActionReceiver,
        id: uuid::Uuid,
        reply: miso_core::protocol::Reply,
    ) {
        rx.reply_to_submission(id, reply);
        self.observe_sent();
    }

    /// Publishes `session` and applies it, the way one loop iteration does.
    pub(super) fn publish(&mut self, session: Session) {
        self.publish_unsynced(session);
        self.observe_sent();
    }

    pub(super) fn theme(&self) -> UiTheme {
        self.ui.borrow().select(miso_ui_views::theme)
    }

    /// The animation phase of the current frame, read once in `begin_frame`: whole `PHASE_PERIOD`s
    /// of clock time since the Runtime started. The spinner frame, the inspector title pulse and the thinking title all read it, so a frame
    /// that falls in the same period as the last one changes none of them.
    pub(super) fn phase(&self) -> usize {
        self.ui.borrow().select(miso_ui_store::ui::phase)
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

    /// All of main's rows as the Transcript lays them out, the banner first, at the width and
    /// Verbosity in force: what `flush_on_exit` prints.
    pub(super) fn exit_rows(&mut self) -> Vec<Line<'static>> {
        self.component_mut::<Transcript>(Id::Transcript)
            .map(Transcript::exit_rows)
            .unwrap_or_default()
    }
}
