//! What the Transcript does once turns it does not hold have come: the copy of a selection that
//! spans them, gathered a page each Tick, and the return to a place that has been dropped.

use super::mouse_selection::Gesture;
use super::{Doing, Transcript};
use miso_core::protocol::RequestId;
use miso_core::types::TurnId;
use miso_core::view_state::CopyOutcome;
use miso_ui_components::transcript::gather::Gather;
use miso_ui_components::transcript::position::Position;
use miso_ui_store::ui::{CopyId, CopyNotice, CopyResult, UiAction, inspected, transcript_mode};
use uuid::Uuid;

/// The id a copy that never reached the clipboard is told under, which no copy of it has.
const NOT_COPIED: CopyId = CopyId(u64::MAX);
/// What a copy says when its selection went before its turns had come.
const CANCELLED: &str = "cancelled before the selected turns had loaded";

/// A copy whose turns are being read.
pub(super) struct Gathering {
    gather: Gather,
    /// The page that is out.
    asked: Option<RequestId>,
}

impl Gathering {
    pub(super) fn new(gather: Gather) -> Self {
        Self {
            gather,
            asked: None,
        }
    }
}

/// A return to `origin`, waiting for the turns around it.
pub(super) struct Returning {
    viewed: Option<Uuid>,
    session: Uuid,
    turn: TurnId,
    origin: Position,
    /// Where the view is meanwhile: a move from there gives the return up.
    from: Position,
}

impl Transcript {
    /// Takes the page that has come of a copy being gathered, and asks for the next or copies.
    /// A selection that has gone, as by Esc, takes its copy with it.
    pub(super) fn tick_copy(&mut self) {
        let Some(selecting) = self
            .doing
            .selection_mut()
            .filter(|selecting| selecting.gathering.is_some())
        else {
            if std::mem::take(&mut self.gathering) {
                self.agent.borrow_mut().cancel_read();
                self.copy_failed(CANCELLED);
            }
            return;
        };
        let session = selecting.selection.pinned.session.id();
        let Some(gathering) = selecting.gathering.as_mut() else {
            return;
        };
        let mut agent = self.agent.borrow_mut();
        let mut failed = None;
        if let Some(id) = gathering.asked {
            match agent.take_page(id) {
                None => return,
                Some(Err(reason)) => failed = Some(reason.to_string()),
                Some(Ok(page)) => {
                    if !gathering.gather.page(&page.turns, page.more_after) {
                        failed = Some("no turns came".into());
                    }
                }
            }
        }
        if failed.is_none()
            && let Some(after) = gathering.gather.wants()
        {
            gathering.asked = agent.read_turns(session, after);
            if gathering.asked.is_some() {
                return;
            }
            failed = Some("the daemon is not reachable".into());
        }
        drop(agent);
        self.gathering = false;
        let gathered = selecting.gathering.take();
        if let Some(reason) = failed {
            // The selection stays, as after a copy the clipboard refused.
            self.copy_failed(&reason);
            return;
        }
        let copy = gathered.and_then(|gathered| gathered.gather.copied());
        let id = copy.and_then(|copied| {
            let mut clipboard = self.clipboard.borrow_mut();
            clipboard.as_mut().map(|clipboard| clipboard.copy(copied))
        });
        match id {
            Some(id) => selecting.gesture = Gesture::Copying(id),
            None => self.leave_transcript_mode(),
        }
    }

    /// Starts gathering the copy of the selection, if turns it spans are not held.
    pub(super) fn gather_copy(&mut self) -> bool {
        let viewed = self.ui.borrow().select(inspected);
        let cache = &mut self.panes.of(viewed).cache;
        let Some(selecting) = self.doing.selection_mut() else {
            return false;
        };
        let Some(gather) = selecting.selection.gather(cache) else {
            return false;
        };
        selecting.gathering = Some(Box::new(Gathering::new(gather)));
        selecting.gesture = Gesture::Copying(NOT_COPIED);
        self.gathering = true;
        true
    }

    fn copy_failed(&mut self, reason: &str) {
        let result = CopyResult {
            id: NOT_COPIED,
            outcome: CopyOutcome::Failed(reason.into()),
        };
        let at = (self.clock)();
        self.ui
            .borrow_mut()
            .dispatch(UiAction::CopyFinished(CopyNotice { result, at }));
    }

    /// Gives up a jump that find waits for: its turns would move a view the user has left.
    pub(super) fn cancel_find_jump(&mut self) {
        if let Doing::Finding(find) = &mut self.doing {
            find.wanted = None;
            self.agent.borrow_mut().cancel_jump();
        }
    }

    /// Reads `viewed` from `origin` again, loading the turns around it first when they have been
    /// dropped.
    pub(super) fn return_to(&mut self, viewed: Option<Uuid>, origin: Position) {
        let dropped = match (origin, self.drawn_view()) {
            (Position::Reading(anchor), Some(drawn)) => {
                let turns = drawn.props.session.turns();
                let session = drawn.props.session.id();
                anchor
                    .entry
                    .turn()
                    .filter(|turn| turns.iter().all(|held| held.id() != *turn))
                    .map(|turn| (session, turn))
            }
            _ => None,
        };
        let Some((session, turn)) = dropped else {
            self.read_from(origin);
            return;
        };
        let from = self.position();
        // So that a view at the end of what is held does not start following meanwhile.
        self.panes.of(viewed).stayed = Some(from);
        self.returning = Some(Returning {
            viewed,
            session,
            turn,
            origin,
            from,
        });
        self.agent.borrow_mut().load_around(session, turn);
    }

    /// Makes the return once its turns are drawn, or gives it up.
    pub(super) fn tick_return(&mut self) {
        let Some(returning) = &self.returning else {
            return;
        };
        let (session, turn, origin) = (returning.session, returning.turn, returning.origin);
        let moved = self.ui.borrow().select(inspected) != returning.viewed
            || self.position() != returning.from
            || self.ui.borrow().select(transcript_mode).is_some();
        let drawn = self.drawn_view().is_some_and(|drawn| {
            let turns = drawn.props.session.turns();
            turns.iter().any(|held| held.id() == turn)
        });
        let coming = {
            let agent = self.agent.borrow();
            let pinned = agent
                .root()
                .filter(|root| root.id() == session)
                .or_else(|| agent.copies().get(session));
            agent.jumping()
                || pinned.is_some_and(|held| held.turns().iter().any(|held| held.id() == turn))
        };
        if moved {
            self.agent.borrow_mut().cancel_jump();
        } else if drawn {
            self.read_from(origin);
        } else if coming {
            return;
        }
        self.returning = None;
    }
}
