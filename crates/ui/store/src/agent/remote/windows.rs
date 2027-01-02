//! The Windows the store holds (`miso_client::Window`): the root's and each Subagent's. Here are
//! the `turns` calls that fill them, after an `attach` and for a Subagent, and what is published of
//! the root.
//!
//! A reply replaces a Window's state, so what the store set on it (the saved settings, a Subagent
//! settled by its root) is set again after each one. A load into the root also keeps the root's
//! error, which the replies carry anew.

use super::*;

/// The `turns` call out for one Session.
pub(super) struct Pull {
    asked: RequestId,
    range: TurnRange,
    pub(super) into: Target,
}

/// Where the reply goes.
pub(super) enum Target {
    /// Into the Window held.
    Held,
    /// Into a Window that takes the held one's place once it holds the live end and what is in
    /// view; none before the first reply.
    Replacing(Option<Box<Window>>),
}

/// The `attach` answer of a root whose turns are on the way.
pub(super) struct Attaching {
    snapshot: Box<Snapshot>,
    /// The Subagents' updates and the root's news of them, to apply once the root is here.
    later: Vec<(Uuid, Update)>,
}

/// What `window` still lacks: the live end, then the turn the view is at (`anchor`), then, for a
/// Session the user looks at (`full`), the turns it opens with. Other turns are asked for as the
/// view nears them (`edges.rs`).
fn wanted(window: &Window, full: bool, anchor: Option<TurnId>) -> Option<TurnRange> {
    if let Some(range) = window.missing() {
        return Some(range);
    }
    let held = window.turns();
    if let Some(turn) = anchor.filter(|turn| held.iter().all(|held| held.id() != *turn)) {
        let n = OPENING_TURNS;
        return Some(TurnRange::Around { n, turn });
    }
    let turn = held.front()?.id();
    let n = NonZeroUsize::new(OPENING_TURNS.get().saturating_sub(held.len()))?;
    (full && window.gap_before(turn)).then_some(TurnRange::Before { n, turn })
}

impl Remote {
    /// `attach` was answered: asks for the turns of the root it is of.
    pub(super) fn assemble(&mut self, snapshot: Box<Snapshot>) {
        let range = TurnRange::Last { n: OPENING_TURNS };
        self.assemble_from(snapshot, range, None);
    }

    /// Asks for `range` of the root `snapshot` is of, into `window`, and installs it once it holds
    /// what is needed.
    pub(super) fn assemble_from(
        &mut self,
        snapshot: Box<Snapshot>,
        range: TurnRange,
        window: Option<Box<Window>>,
    ) {
        let root = snapshot.session.id();
        self.pulls.clear();
        self.attaching = Some(Attaching {
            snapshot,
            later: Vec::new(),
        });
        // A call that cannot be sent leaves the Window as it is: the reconnect that follows
        // brings a new one.
        self.recovery = if self.ask_turns(root, range, Target::Replacing(window)) {
            Recovery::Assembling
        } else {
            Recovery::Following
        };
    }

    /// Asks for the last turns of Session `id`, for a Window that takes the place of any held.
    pub(super) fn ask_opening(&mut self, id: Uuid) -> bool {
        let range = TurnRange::Last { n: OPENING_TURNS };
        self.ask_turns(id, range, Target::Replacing(None))
    }

    fn ask_turns(&mut self, session_id: Uuid, range: TurnRange, into: Target) -> bool {
        let asked = Uuid::new_v4();
        let call = ClientCall::Turns(TurnsParams { session_id, range });
        let sent = self.write_unasked(asked, call);
        if sent {
            let loading = matches!(into, Target::Replacing(_));
            let pull = Pull { asked, range, into };
            self.pulls.insert(session_id, pull);
            if loading {
                self.update_subagent(session_id, |entry| entry.fetch = Fetch::Asking(asked));
            }
        }
        sent
    }

    /// Asks for the live end of Session `id` when the Window held lacks some of it.
    pub(super) fn pull(&mut self, id: Uuid) {
        self.fill(id, false);
    }

    /// As `pull`, and for a Session the user looks at also for the turns it opens with.
    pub(super) fn open_up(&mut self, id: Uuid) {
        let full = id == self.root || self.viewed == Some(id) || self.chosen == Some(id);
        self.fill(id, full);
    }

    fn fill(&mut self, id: Uuid, full: bool) {
        if self.pulls.contains_key(&id) {
            return;
        }
        let window = if id == self.root {
            Some(&self.window)
        } else {
            self.windows.get(&id)
        };
        if let Some(range) = window.and_then(|window| wanted(window, full, None)) {
            self.ask_turns(id, range, Target::Held);
        }
    }

    /// The turn at the top of a held view, which an attach after a lag loads around.
    pub(in crate::agent) fn view_from(&mut self, turn: Option<TurnId>) {
        self.anchor = turn;
    }

    /// An update that arrived while the root's turns are on the way.
    pub(super) fn assembling(&mut self, session_id: Uuid, update: Update) {
        let Some(attaching) = &mut self.attaching else {
            return;
        };
        let root = attaching.snapshot.session.id();
        if session_id != root {
            attaching.later.push((session_id, update));
            return;
        }
        let update = match SessionUpdate::try_from(update) {
            Ok(update) => update,
            Err(Unfollowable::Closed) => return self.reopen(),
            Err(Unfollowable::Lagged) => return self.attach(),
        };
        if let SessionUpdate::Live {
            change: LiveChange::ChildStarted { .. } | LiveChange::ChildEnded { .. },
            ..
        } = &update
        {
            attaching.later.push((session_id, update.clone().into()));
        }
        // Updates before the first reply are in it.
        if let Some(Pull {
            into: Target::Replacing(Some(window)),
            ..
        }) = self.pulls.get_mut(&root)
            && let Err(error) = window.apply(&update, self.now)
        {
            tracing::warn!(%error, "an update did not fold; attaching again");
            self.attach();
        }
    }

    fn asked(&self, id: RequestId) -> Option<Uuid> {
        self.pulls
            .iter()
            .find(|(_, pull)| pull.asked == id)
            .map(|(session_id, _)| *session_id)
    }

    /// The Daemon answered `turns` call `id`, about the root or a Subagent.
    pub(super) fn turns_answered(&mut self, id: RequestId, reply: TurnsReply) {
        let Some(reply) = self.read_answered(id, reply) else {
            return;
        };
        let Some(reply) = self.edge_answered(id, reply) else {
            return;
        };
        let Some(session_id) = self.asked(id) else {
            return;
        };
        let Some(Pull { range, into, .. }) = self.pulls.remove(&session_id) else {
            return;
        };
        let now = self.now;
        match into {
            Target::Held => self.filled(session_id, range, reply),
            Target::Replacing(window) => {
                let window = match window {
                    None => Window::new(reply, now),
                    Some(mut window) => {
                        if !window.loaded(range, reply, now) {
                            self.ask_opening(session_id);
                            return;
                        }
                        *window
                    }
                };
                // The view is of one Session: main's, or the Viewed Subagent's.
                let viewed = self.viewed.unwrap_or(self.root) == session_id;
                let around = matches!(range, TurnRange::Around { .. });
                let anchor = self.anchor.filter(|_| viewed && !around);
                match wanted(&window, false, anchor) {
                    Some(next) if next != range => {
                        let into = Target::Replacing(Some(Box::new(window)));
                        self.ask_turns(session_id, next, into);
                    }
                    _ => self.install(session_id, window),
                }
            }
        }
    }

    /// Takes a reply into the Window held.
    fn filled(&mut self, session_id: Uuid, range: TurnRange, reply: TurnsReply) {
        if !self.load_into(session_id, range, reply) {
            let n = OPENING_TURNS;
            self.ask_turns(session_id, TurnRange::Last { n }, Target::Held);
        } else if !self.pulls.contains_key(&session_id) {
            self.open_up(session_id);
        }
    }

    /// Loads a reply into the Window held, and says whether it found its place (`loaded`).
    pub(super) fn load_into(
        &mut self,
        session_id: Uuid,
        range: TurnRange,
        reply: TurnsReply,
    ) -> bool {
        let root = session_id == self.root;
        let window = if root {
            Some(&mut self.window)
        } else {
            self.windows.get_mut(&session_id)
        };
        let Some(window) = window else { return true };
        let report = window.live().context_breakdown().cloned();
        let error = window.live().error().cloned();
        let placed = window.loaded(range, reply, self.now);
        if root {
            restore_settings(window);
            // The updates keep the root's error; a load leaves it as it is. The same `Arc`, so a
            // dismissed one stays dismissed.
            window.restore_error(error);
        } else {
            if window.live().context_breakdown().is_none() && report.is_some() {
                window.apply_live(&LiveChange::ContextBreakdown(report));
            }
            self.settle_by_root(session_id);
            self.publish_copy(session_id);
        }
        placed
    }

    /// A Window that holds what is needed of it takes its place.
    fn install(&mut self, session_id: Uuid, window: Window) {
        match self
            .attaching
            .take_if(|attaching| attaching.snapshot.session.id() == session_id)
        {
            Some(Attaching { snapshot, later }) => {
                self.install_root(snapshot, window);
                for (session_id, update) in later {
                    self.message(ServerMessage::SessionUpdate { session_id, update });
                }
            }
            None => self.install_subagent(session_id, window),
        }
    }

    /// Replaces the root with `window`, which `attached` is the `attach` answer of, and asks for
    /// each Subagent that is running or looked at (`subagents.rs`).
    pub(super) fn install_root(&mut self, mut attached: Box<Snapshot>, mut window: Window) {
        if attached.sandbox.is_some() {
            self.sandbox = attached.sandbox.take();
        }
        let listed = std::mem::take(&mut attached.subagents);
        self.pulls.clear();
        self.clear_edges();
        self.cancel_jump();
        self.attaching = None;
        let running = self.list_subagents(listed);
        self.root = window.id();
        self.appeared.clear();
        self.claim_missed_restorations(&window);
        restore_settings(&mut window);
        self.window = window;
        self.recovery = Recovery::Following;
        self.report_unanswered();
        for id in running {
            self.ask_opening(id);
        }
        self.open_up(self.root);
    }

    /// The Daemon refused call `id`; whether it was a `turns` call, which is then dealt with.
    pub(super) fn turns_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        if self.read_refused(id, error) || self.edge_refused(id, error) {
            return true;
        }
        let Some(session_id) = self.asked(id) else {
            return false;
        };
        let Some(Pull { range, into, .. }) = self.pulls.remove(&session_id) else {
            return false;
        };
        let moved = matches!(error, RpcError::Server(ServerError::UnknownTurn { .. }))
            && !matches!(range, TurnRange::Last { .. });
        if moved {
            // The turn asked beside is gone: start again from the last ones.
            self.anchor = None;
            let n = OPENING_TURNS;
            let into = match into {
                Target::Held => Target::Held,
                Target::Replacing(_) => Target::Replacing(None),
            };
            self.ask_turns(session_id, TurnRange::Last { n }, into);
        } else if self.recovery == Recovery::Assembling {
            self.lose(&format!("the daemon would not reopen the session: {error}"));
        } else if matches!(into, Target::Replacing(_)) {
            tracing::warn!(%session_id, %error, "a Subagent's Session could not be loaded");
            self.load_failed(session_id, &error.to_string());
        } else {
            tracing::warn!(%session_id, %error, "turns could not be loaded");
        }
        true
    }

    /// As `claim_restorations`, for a rejection whose news came while the store attached again:
    /// `next`, the Window it now follows, names the submission and holds the turn it restored.
    fn claim_missed_restorations(&mut self, next: &Window) {
        let held = &self.window;
        let submission = next.live().preparation_submission();
        if held.id() == next.id()
            && submission != held.live().preparation_submission()
            && submission.is_some_and(|id| self.submissions.contains(&id))
            && !next.live().preparation_failures().is_empty()
        {
            let added: Vec<TurnId> = pending_ids(next)
                .filter(|id| !pending_ids(held).any(|held| held == *id))
                .collect();
            self.entitled.extend(added);
        }
    }

    /// The root without the Pending Restorations this store is not entitled to.
    pub(super) fn visible(&self) -> Excerpt {
        let pending = self.window.pending_restorations();
        let shown: imbl::Vector<RestoredUserTurn> = pending
            .iter()
            .filter(|turn| self.entitled.contains(&turn.turn_id))
            .cloned()
            .collect();
        if shown.len() == pending.len() {
            return self.window.excerpt();
        }
        let mut window = self.window.clone();
        if let Err(error) = window.set_field(SessionField::Restorations(shown)) {
            // Fail closed: show none rather than another Client's restoration.
            tracing::warn!(%error, "could not hide restorations; showing none");
            let none = SessionField::Restorations(imbl::Vector::new());
            if window.set_field(none).is_err() {
                return Excerpt::default();
            }
        }
        window.excerpt()
    }
}

pub(super) fn pending_ids(window: &Window) -> impl Iterator<Item = TurnId> + '_ {
    window
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
}

/// Gives `window` the runtime model and effort a Session's serde skips: the model the loop
/// stored (at start and on every switch), else the saved one, and the saved effort.
pub(super) fn restore_settings(window: &mut Window) {
    let config = window.live().config().cloned();
    let stored = match window.kind() {
        SessionKind::Root { model, .. } => model.clone(),
        SessionKind::Delegated(_) => None,
    };
    let Some(model) = stored.or_else(|| config.as_ref().map(|config| config.effective_model()))
    else {
        return;
    };
    let reasoning_effort = match &config {
        Some(config) => config.effective_reasoning_effort(),
        None => window.settings().reasoning_effort,
    };
    let settings = CallSettings {
        model,
        reasoning_effort,
    };
    if *window.settings() != settings {
        window.set_settings(settings);
    }
}
