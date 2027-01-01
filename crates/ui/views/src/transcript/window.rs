//! What the Transcript tells the Agent Store of the turns it holds: which are in use, so that
//! they are not dropped, and where the view nears turns not held, so that they are loaded.

use super::{Doing, Pane, Transcript};
use miso_core::types::{Excerpt, TurnId};
use miso_ui_store::ui::inspected;

impl Transcript {
    pub(super) fn tick_window(&mut self) {
        self.note_view();
        // Both views' turns, shown or not: each keeps its place. So does find's, where Esc goes.
        let panes = [&self.panes.root, &self.panes.child];
        let mut held: Vec<(&Pane, &[TurnId])> = panes
            .iter()
            .map(|&pane| (pane, pane.near.as_slice()))
            .collect();
        if let Doing::Finding(find) = &self.doing {
            let pane = panes[usize::from(find.viewed.is_some())];
            held.push((pane, &find.origin_turns));
        }
        let turns = held
            .into_iter()
            .filter_map(|(pane, turns)| Some((pane.session?, turns)))
            .flat_map(|(session, turns)| turns.iter().map(move |&turn| (session, turn)))
            .collect();
        self.agent.borrow_mut().use_turns(turns);
    }

    /// Takes what is near the view the last draw made, and asks for the turns missing there. A
    /// view that is not drawn keeps what it had.
    fn note_view(&mut self) {
        let position = self.position();
        let viewed = self.ui.borrow().select(inspected);
        let Some(drawn) = self.drawn.as_ref().filter(|drawn| drawn.viewed == viewed) else {
            return;
        };
        let pane = self.panes.of(viewed);
        let Some(layout) = pane.cache.laid_out() else {
            return;
        };
        let near = layout.near(position, drawn.height);
        let mut turns = between(&drawn.props.session, &near.turns);
        if let Some(selecting) = self.doing.selection() {
            let selected = selecting.selection.turns(&mut pane.cache);
            turns.extend(between(&selecting.selection.pinned.session, &selected));
        }
        pane.near = turns;
        // A selection shows the Session as it was, which loads would not reach.
        if drawn.pinned {
            return;
        }
        let session = drawn.props.session.id();
        let mut agent = self.agent.borrow_mut();
        for (gap, newer) in near.edges {
            agent.load_edge(session, gap, newer);
        }
    }
}

/// The held turns from the first of `turns` to the last, those that draw nothing included.
fn between(session: &Excerpt, turns: &[TurnId]) -> Vec<TurnId> {
    let held = session.turns();
    let at = |id: Option<&TurnId>| {
        let id = *id?;
        held.iter().position(|turn| turn.id() == id)
    };
    match (at(turns.first()), at(turns.last())) {
        (Some(first), Some(last)) => held
            .iter()
            .skip(first)
            .take(last + 1 - first.min(last))
            .map(|turn| turn.id())
            .collect(),
        _ => turns.to_vec(),
    }
}
