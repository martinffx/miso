use super::*;
use tuirealm::listener::EventListenerCfg;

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
        let mut opts = RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_terminal(terminal)
            .with_clock(clock);
        // The harness tests Scrollback Mode unless `adjust` says otherwise.
        opts.selection_metadata.display_mode = crate::ui::store::ui::DisplayMode::Scrollback;
        let model = Runtime::new_test(adjust(opts)).unwrap();
        Self {
            commands_rx: model.receiver(),
            model,
            root: None,
            sessions: Default::default(),
            bases: Default::default(),
            fake_clock: None,
        }
    }

    /// The frame's Tick as the Application delivers it, to the focused component and the
    /// subscribed ones. The harness listens to nothing until this asks for a Tick.
    pub(super) fn tick(&mut self) {
        let listener = EventListenerCfg::default().tick_interval(Duration::from_millis(1));
        self.model.app.restart_listener(listener).unwrap();
        let messages = self
            .model
            .app
            .tick(tuirealm::application::PollStrategy::BlockCollectUpTo(1))
            .unwrap();
        assert!(messages.contains(&UiMsg::Tick), "{messages:?}");
        self.model.handle_event(messages);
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

    /// The Agent refuses the decision or reply the UI sent for `owner`'s `item`: answers that
    /// request `Rejected` with `reason`, then runs a frame.
    pub(super) fn fail_prompt(
        &mut self,
        owner: uuid::Uuid,
        item: uuid::Uuid,
        reason: crate::agent::types::event::Rejection,
    ) {
        self.commands_rx.reply_to_prompt(
            owner,
            item,
            crate::agent::protocol::Reply::Rejected { reason },
        );
        self.model.observe_sent();
    }

    /// Actions sent to the agent loop since the last call, in order.
    pub(super) fn commands(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.commands_rx.try_recv().ok()).collect()
    }

    /// As `commands`, with the Session each action was addressed to.
    pub(super) fn requests(&mut self) -> Vec<(uuid::Uuid, Action)> {
        std::iter::from_fn(|| self.commands_rx.try_recv_to().ok()).collect()
    }

    /// Types `/permissions`: the panel opens in the Client, and nothing is sent.
    pub(super) fn open_permissions(&mut self) {
        self.model.submit_composer("/permissions".into());
        let sent = self.commands();
        assert!(sent.is_empty(), "expected no command, got {sent:?}");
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
        self.model.accept_submission(
            &self.commands_rx,
            submission_id,
            crate::agent::protocol::Outcome::Config(vec![crate::agent::protocol::ProviderStatus {
                kind: crate::config::ProviderId::new("openai").unwrap(),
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

    pub(super) fn focus(&self) -> Option<Id> {
        self.model.app.focus().copied()
    }
}

/// A clock that never moves, so the first spinner frame and the cursor are stable in tests.
pub(super) fn frozen_clock() -> Clock {
    let now = Instant::now();
    Arc::new(move || now)
}

/// A wall clock stopped at `session_fixtures::timestamp`, so a turn that began then is no time old.
pub(super) fn fixed_wall_clock() -> WallClock {
    Arc::new(timestamp)
}
