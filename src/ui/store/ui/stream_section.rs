//! The UI Store's Stream Section: it is planned at the state's width, theme and phase,
//! and committed to scrollback by the Runtime each frame.

use super::UiStore;
use crate::agent::types::Session;
use crate::ui::store::turn::SessionTurns;
use crate::ui::views::projection::{Verbosity, render_session_lines_with_style_and_tick};
use crate::ui::views::{StreamProps, SyncInputs};
use ratatui::text::Line;
use std::io;

impl UiStore {
    /// Plans the Stream Section for `session` at the current width, theme and phase, and hands each
    /// newly stable line to `insert` exactly once. Idempotent: repeating it with the same inputs
    /// replans nothing. A failed `insert` leaves the lines live, and the next call retries.
    pub(crate) fn commit(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let thinking_tick = if *self.root_needs_tick.get(
            SessionTurns::of(session),
            SessionTurns::need_tick_reprojection,
        ) {
            self.state.phase
        } else {
            0
        };
        self.stream_section.sync(
            &SyncInputs {
                session,
                theme: &self.state.theme.theme,
                width: self.state.size.0,
                thinking_tick,
            },
            insert,
        );
    }

    /// Commits every stable line of `session` not yet in scrollback, rendered as the live frame
    /// is, for the final flush before exit.
    pub(crate) fn flush_stable(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let rendered = render_session_lines_with_style_and_tick(
            session,
            &self.state.theme.theme,
            self.state.size.0,
            self.state.phase,
            // T3 wires the real Verbosity.
            Verbosity::Verbose,
        );
        self.stream_section
            .flush_stable(session.id(), &rendered, insert);
    }

    /// Selector: what the Stream Component cuts its tail from.
    pub(crate) fn live_tail(&self) -> StreamProps {
        self.stream_section.props(&self.state.theme.theme)
    }

    /// Selector: the lines not yet committed, which the layout reserves room for.
    pub(crate) fn live_line_count(&self) -> usize {
        self.stream_section.live_line_count()
    }

    /// Arranges a Stream Section that already shows `rendered` with `committed_line_cursor` lines in
    /// scrollback.
    #[cfg(test)]
    pub(crate) fn show_stream_section_for_test(
        &mut self,
        rendered: std::sync::Arc<crate::ui::views::projection::RenderedSession>,
        committed_line_cursor: usize,
    ) {
        self.stream_section =
            crate::ui::views::StreamSection::showing_for_test(rendered, committed_line_cursor);
    }

    /// Arranges that `committed_line_cursor` lines are already in scrollback.
    #[cfg(test)]
    pub(crate) fn set_committed_line_cursor_for_test(&mut self, committed_line_cursor: usize) {
        self.stream_section
            .set_committed_line_cursor_for_test(committed_line_cursor);
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use std::io;
    use std::sync::Arc;

    fn user_session(text: &str) -> crate::agent::types::Session {
        use crate::agent::types::{Turn, UserTurn, UserTurnStatus};
        let mut session = crate::agent::types::Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                &[text],
                UserTurnStatus::Done,
            )));
        session
    }

    fn thinking_session() -> crate::agent::types::Session {
        use crate::agent::types::{AssistantTurn, Item, ReasoningItem, ReasoningItemStatus};
        use crate::agent::types::{Turn, TurnStatus};
        let mut session = crate::agent::types::Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                vec![Item::Reasoning(ReasoningItem::new(
                    "checking",
                    ReasoningItemStatus::Running,
                ))],
            )));
        session
    }

    /// Commits `session`, returning the lines handed to scrollback.
    fn commit(store: &mut UiStore, session: &crate::agent::types::Session) -> Vec<String> {
        let mut inserted = Vec::new();
        store.commit(session, |lines| {
            inserted.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        inserted
    }

    #[test]
    fn commit_hands_each_stable_line_to_insert_once() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");

        let first = commit(&mut store, &session);
        assert!(first.iter().any(|line| line.contains("hello")));
        assert!(commit(&mut store, &session).is_empty(), "same inputs");
        assert_eq!(store.live_line_count(), 0, "everything stable is committed");
    }

    #[test]
    fn a_failed_insert_leaves_the_lines_live_and_is_retried() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");
        store.commit(&session, |_| Err(io::Error::other("closed")));
        assert!(store.live_line_count() > 0);
        assert!(!commit(&mut store, &session).is_empty());
        assert_eq!(store.live_line_count(), 0);
    }

    #[test]
    fn a_width_change_replans_without_committing_again() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(80, 24));
        let session = user_session("hello");
        commit(&mut store, &session);
        let before = store.live_tail().rendered;

        store.dispatch(UiAction::Resized(30, 24));
        assert!(commit(&mut store, &session).is_empty());
        assert!(!Arc::ptr_eq(&before, &store.live_tail().rendered));
    }

    #[test]
    fn the_phase_replans_only_while_something_is_thinking() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let idle = user_session("hello");
        commit(&mut store, &idle);
        let before = store.live_tail().rendered;
        store.dispatch(UiAction::Phase {
            phase: 1,
            now: chrono::DateTime::UNIX_EPOCH,
        });
        commit(&mut store, &idle);
        assert!(Arc::ptr_eq(&before, &store.live_tail().rendered));

        let thinking = thinking_session();
        commit(&mut store, &thinking);
        let before = store.live_tail().rendered;
        store.dispatch(UiAction::Phase {
            phase: 2,
            now: chrono::DateTime::UNIX_EPOCH,
        });
        commit(&mut store, &thinking);
        assert!(!Arc::ptr_eq(&before, &store.live_tail().rendered));
    }

    #[test]
    fn flush_stable_commits_what_the_last_frame_left_out() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");
        let mut flushed = Vec::new();
        store.flush_stable(&session, |lines| {
            flushed.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        assert!(flushed.iter().any(|line| line.contains("hello")));
        assert!(commit(&mut store, &session).is_empty(), "already flushed");
    }
}
