//! The application's Stream Section: it is planned at the UI Store's width, theme and phase,
//! and committed to scrollback by the Runtime each frame.

use miso_core::types::Session;
use miso_ui_components::StreamProps;
use miso_ui_components::agent_header::TickReprojectionMemo;
use miso_ui_components::projection::render_session_lines_with_style_and_tick;
use miso_ui_components::theme::colors;
use miso_ui_store::turn::SessionTurns;
use miso_ui_store::ui::{active_theme, key_hints, verbosity};
use miso_ui_store::{Shared, UiStore};
use ratatui::text::Line;
use section::{StreamSection, SyncInputs};
use std::io;

mod section;
mod view;

pub(crate) use view::Stream;

/// The Stream Section beside the UI Store it is planned from, shared by the Runtime, which commits
/// it, and the Stream View, which draws its tail.
#[derive(Default)]
pub(crate) struct StreamPlanner {
    ui: Shared<UiStore>,
    section: StreamSection,
    /// Whether the root Session has a running reasoning item, so the Stream Section reads the
    /// animation phase; scanned once per root turns vector, not once per frame.
    root_needs_tick: TickReprojectionMemo,
}

impl StreamPlanner {
    pub(crate) fn new(ui: Shared<UiStore>) -> Self {
        Self {
            ui,
            ..Self::default()
        }
    }

    /// Plans the Stream Section for `session` at the current width, theme and phase, and hands each
    /// newly stable line to `insert` exactly once. Idempotent: repeating it with the same inputs
    /// replans nothing. A failed `insert` leaves the lines live, and the next call retries.
    pub(crate) fn commit(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let ui = self.ui.borrow();
        let thinking_tick = if *self.root_needs_tick.get(
            SessionTurns::of(session),
            SessionTurns::need_tick_reprojection,
        ) {
            ui.select(|ui| ui.phase)
        } else {
            0
        };
        let send_key = ui.select(key_hints).send_queued;
        let inputs = ui.select(|ui| SyncInputs {
            session,
            theme: colors(ui.theme),
            width: ui.size.0,
            thinking_tick,
            verbosity: verbosity(ui),
            clock_secs: ui.shell_clock_secs(session),
            send_key: send_key.as_ref(),
        });
        self.section.sync(&inputs, insert);
    }

    /// Commits every stable line of `session` not yet in scrollback, rendered as the live frame
    /// is, for the final flush before exit. A resize or a Verbosity toggle since the last frame is
    /// re-measured first, so each line is inserted once.
    pub(crate) fn flush_stable(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let inputs = self.ui.borrow().select(|ui| SyncInputs {
            session,
            theme: colors(ui.theme),
            width: ui.size.0,
            thinking_tick: ui.phase,
            verbosity: verbosity(ui),
            clock_secs: None,
            // Only stable lines are flushed, which never hold the queued hint.
            send_key: None,
        });
        let rendered = render_session_lines_with_style_and_tick(
            session,
            inputs.theme,
            inputs.width,
            inputs.thinking_tick,
            inputs.verbosity,
        );
        self.section.flush_stable(&inputs, &rendered, insert);
    }

    /// Selector: what the Stream Component cuts its tail from.
    pub(crate) fn live_tail(&self) -> StreamProps {
        self.section
            .props(colors(self.ui.borrow().select(active_theme)))
    }

    /// Selector: the lines not yet committed, which the layout reserves room for.
    pub(crate) fn live_line_count(&self) -> usize {
        self.section.live_line_count()
    }

    /// Arranges a Stream Section that already shows `rendered` with `committed_line_cursor` lines in
    /// scrollback.
    #[cfg(test)]
    pub(crate) fn show_stream_section_for_test(
        &mut self,
        rendered: std::sync::Arc<miso_ui_components::projection::RenderedSession>,
        committed_line_cursor: usize,
    ) {
        self.section = StreamSection::showing_for_test(rendered, committed_line_cursor);
    }

    /// Arranges that `committed_line_cursor` lines are already in scrollback.
    #[cfg(test)]
    pub(crate) fn set_committed_line_cursor_for_test(&mut self, committed_line_cursor: usize) {
        self.section
            .set_committed_line_cursor_for_test(committed_line_cursor);
    }

    #[cfg(test)]
    pub(crate) fn dispatch(&mut self, action: miso_ui_store::ui::UiAction) {
        self.ui.borrow_mut().dispatch(action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_ui_store::ui::UiAction;
    use std::io;
    use std::sync::Arc;
    use uuid::Uuid;

    fn user_session(text: &str) -> miso_core::types::Session {
        use miso_core::types::{Turn, UserTurn, UserTurnStatus};
        let mut session = miso_core::types::Session::default();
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

    fn thinking_session() -> miso_core::types::Session {
        use miso_core::types::{AssistantTurn, Item, ReasoningItem, ReasoningItemStatus};
        use miso_core::types::{Turn, TurnStatus};
        let mut session = miso_core::types::Session::default();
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
    fn commit(store: &mut StreamPlanner, session: &miso_core::types::Session) -> Vec<String> {
        let mut inserted = Vec::new();
        store.commit(session, |lines| {
            inserted.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        inserted
    }

    #[test]
    fn commit_hands_each_stable_line_to_insert_once() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");

        let first = commit(&mut store, &session);
        assert!(first.iter().any(|line| line.contains("hello")));
        assert!(commit(&mut store, &session).is_empty(), "same inputs");
        assert_eq!(store.live_line_count(), 0, "everything stable is committed");
    }

    #[test]
    fn a_queued_message_and_its_hint_stay_out_of_scrollback() {
        use miso_core::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
        use miso_core::types::{UserTurn, UserTurnStatus};
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let at = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mut session = user_session("hello");
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                at,
                vec![Item::Response(ResponseItem::for_test("on it"))],
            )));
        session
            .turns_mut_for_test()
            .push(Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                at,
                &["and this"],
                UserTurnStatus::Ready,
            )));

        let inserted = commit(&mut store, &session);
        let flushed = flush(&mut store, &session);

        let live = live_rows(&store);
        assert_eq!(
            live[live.len() - 2..],
            ["> and this", "⎿  Queued · ctrl+enter to send now"]
        );
        for lines in [inserted, flushed] {
            assert_eq!(count(&lines, "and this"), 0, "{lines:?}");
            assert_eq!(count(&lines, "Queued"), 0, "{lines:?}");
        }
    }

    #[test]
    fn a_failed_insert_leaves_the_lines_live_and_is_retried() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");
        store.commit(&session, |_| Err(io::Error::other("closed")));
        assert!(store.live_line_count() > 0);
        assert!(!commit(&mut store, &session).is_empty());
        assert_eq!(store.live_line_count(), 0);
    }

    #[test]
    fn a_width_change_replans_without_committing_again() {
        let mut store = StreamPlanner::default();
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
        let mut store = StreamPlanner::default();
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

    /// A user's shell call that has run since `started_secs`, as the Agent publishes it.
    fn running_shell_session(started_secs: i64) -> miso_core::types::Session {
        use miso_core::types::{
            ToolItem, ToolItemOrigin, ToolItemStatus, Turn, UserTurn, UserTurnStatus,
        };
        let id = Uuid::new_v4();
        let tool = ToolItem::fixture(
            "shell",
            r#"{"command":"sleep 20"}"#,
            ToolItemStatus::Running,
            None,
        )
        .with_id(id)
        .with_origin(ToolItemOrigin::user_context("user-shell"));
        let mut session = miso_core::types::Session::default();
        session.turns_mut_for_test().push(Turn::User(
            UserTurn::for_test(
                Uuid::new_v4(),
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                &["!sleep 20"],
                UserTurnStatus::Materializing,
            )
            .with_tool_item(tool),
        ));
        session.live_mut().set_tool_progress(
            id,
            miso_core::tool::context::ToolProgress {
                text: String::new(),
                data: None,
                started_at: chrono::DateTime::from_timestamp(started_secs, 0),
            },
        );
        session
    }

    fn frame_at(store: &mut StreamPlanner, millis: i64) {
        store.dispatch(UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::from_timestamp_millis(millis).unwrap(),
        });
    }

    fn live_rows(store: &StreamPlanner) -> Vec<String> {
        store
            .live_tail()
            .rendered
            .to_vec()
            .iter()
            .map(|line| line.to_string().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_running_shell_replans_once_a_second_for_its_timer_even_when_only_the_user_runs_it() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let session = running_shell_session(1_000);

        frame_at(&mut store, 1_014_100);
        commit(&mut store, &session);
        let first = store.live_tail().rendered;
        assert_eq!(live_rows(&store), ["> shell(sleep 20)", "  ⎿  (14s)"]);

        // Frames within the second draw the same section.
        frame_at(&mut store, 1_014_900);
        commit(&mut store, &session);
        assert!(Arc::ptr_eq(&first, &store.live_tail().rendered));

        frame_at(&mut store, 1_015_000);
        commit(&mut store, &session);
        assert!(!Arc::ptr_eq(&first, &store.live_tail().rendered));
        assert_eq!(live_rows(&store), ["> shell(sleep 20)", "  ⎿  (15s)"]);
    }

    #[test]
    fn the_clock_replans_nothing_while_no_shell_runs() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let idle = user_session("hello");
        frame_at(&mut store, 5_000);
        commit(&mut store, &idle);
        let before = store.live_tail().rendered;

        for millis in [6_000, 7_000, 8_500] {
            frame_at(&mut store, millis);
            commit(&mut store, &idle);
        }

        assert!(Arc::ptr_eq(&before, &store.live_tail().rendered));
    }

    #[test]
    fn flush_stable_commits_what_the_last_frame_left_out() {
        let mut store = StreamPlanner::default();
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

    #[test]
    fn a_recorded_turn_that_is_submitted_then_done_is_not_committed_again() {
        use miso_core::types::{
            ToolItem, ToolItemOrigin, ToolItemStatus, Turn, UserTurn, UserTurnStatus,
            fixture_tool_result,
        };
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let tool = ToolItem::fixture(
            "shell",
            r#"{"command":"ls"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(ToolItemStatus::Completed, "OUT".into())),
        )
        .with_origin(ToolItemOrigin::user_context("user-shell"));
        let mut session = miso_core::types::Session::default();
        session.turns_mut_for_test().push(Turn::User(
            UserTurn::for_test(
                Uuid::new_v4(),
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                &["!ls"],
                UserTurnStatus::Recorded,
            )
            .with_tool_item(tool),
        ));
        let recorded = commit(&mut store, &session);
        assert_eq!(count(&recorded, "shell(ls)"), 1, "{recorded:?}");
        assert_eq!(count(&recorded, "> !ls"), 0, "{recorded:?}");

        let set_status = |session: &mut miso_core::types::Session, status| {
            let Turn::User(user) = &mut session.turns_mut_for_test()[0] else {
                unreachable!()
            };
            user.set_status_for_test(status);
        };
        set_status(&mut session, UserTurnStatus::Submitting);
        assert!(commit(&mut store, &session).is_empty(), "submitting");
        store.dispatch(UiAction::Resized(40, 24));
        assert!(commit(&mut store, &session).is_empty(), "resized");
        store.dispatch(UiAction::ToggleVerbosity);
        assert!(commit(&mut store, &session).is_empty(), "verbosity toggled");

        set_status(&mut session, UserTurnStatus::Done);
        let session = with_read_and_answer(session, "BODY", "ANSWER");
        let done = commit(&mut store, &session);
        assert_eq!(count(&done, "!ls"), 0, "{done:?}");
        assert_eq!(count(&done, "shell(ls)"), 0, "{done:?}");
        assert_eq!(count(&done, "ANSWER"), 1, "{done:?}");
    }

    fn with_read_and_answer(
        mut session: miso_core::types::Session,
        body: &str,
        answer: &str,
    ) -> miso_core::types::Session {
        use miso_core::types::{
            AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, Turn, TurnStatus,
            fixture_tool_result,
        };
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Finalized,
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                vec![
                    Item::Tool(ToolItem::fixture(
                        "read",
                        r#"{"path": "a.rs"}"#,
                        ToolItemStatus::Completed,
                        Some(fixture_tool_result(
                            ToolItemStatus::Completed,
                            body.to_string(),
                        )),
                    )),
                    Item::Response(ResponseItem::for_test(answer)),
                ],
            )));
        session
    }

    fn flush(store: &mut StreamPlanner, session: &miso_core::types::Session) -> Vec<String> {
        let mut flushed = Vec::new();
        store.flush_stable(session, |lines| {
            flushed.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        flushed
    }

    fn count(lines: &[String], needle: &str) -> usize {
        lines.iter().filter(|line| line.contains(needle)).count()
    }

    #[test]
    fn commit_follows_the_verbosity_in_the_store() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let first = with_read_and_answer(user_session("hello"), "BODY-A", "ANSWER-A");
        let normal = commit(&mut store, &first);
        assert_eq!(count(&normal, "read(a.rs)"), 1, "{normal:?}");
        assert_eq!(count(&normal, "BODY-A"), 0, "{normal:?}");

        store.dispatch(UiAction::ToggleVerbosity);
        let second = with_read_and_answer(first, "BODY-B", "ANSWER-B");
        let verbose = commit(&mut store, &second);
        assert_eq!(count(&verbose, "BODY-B"), 1, "{verbose:?}");
        assert_eq!(count(&verbose, "ANSWER-B"), 1, "{verbose:?}");
        assert_eq!(count(&verbose, "ANSWER-A"), 0, "{verbose:?}");
    }

    #[test]
    fn a_toggle_right_before_the_final_flush_is_measured_first() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let first = with_read_and_answer(user_session("hello"), "BODY-A", "ANSWER-A");
        commit(&mut store, &first);

        // The user toggles and quits before another frame ran.
        store.dispatch(UiAction::ToggleVerbosity);
        let second = with_read_and_answer(first, "BODY-B", "ANSWER-B");
        let flushed = flush(&mut store, &second);

        assert_eq!(count(&flushed, "ANSWER-B"), 1, "{flushed:?}");
        assert_eq!(
            count(&flushed, "BODY-B"),
            1,
            "flushed in Verbose: {flushed:?}"
        );
        // Only the second turn's own header is flushed, not the first turn's again.
        assert_eq!(count(&flushed, "read(a.rs)"), 1, "{flushed:?}");
        for earlier in ["hello", "ANSWER-A"] {
            assert_eq!(count(&flushed, earlier), 0, "{earlier}: {flushed:?}");
        }
        assert!(commit(&mut store, &second).is_empty(), "nothing left");
    }

    #[test]
    fn a_resize_right_before_the_final_flush_is_measured_first() {
        let long_answer = "ANSWER-A one two three four five six seven eight nine ten eleven twelve";
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(80, 24));
        let first = with_read_and_answer(user_session("hello"), "BODY-A", long_answer);
        commit(&mut store, &first);

        // The answer wraps at 20 columns but not at 80, so the physical line counts differ.
        store.dispatch(UiAction::Resized(20, 24));
        let second = with_read_and_answer(first, "BODY-B", "ANSWER-B");
        let flushed = flush(&mut store, &second);

        assert_eq!(count(&flushed, "ANSWER-B"), 1, "{flushed:?}");
        assert_eq!(count(&flushed, "ANSWER-A"), 0, "{flushed:?}");
        assert_eq!(count(&flushed, "eleven"), 0, "{flushed:?}");
        assert!(commit(&mut store, &second).is_empty(), "nothing left");
    }

    #[test]
    fn toggling_back_after_a_failed_insert_does_not_skip_new_lines() {
        let mut store = StreamPlanner::default();
        store.dispatch(UiAction::Resized(60, 24));
        let first = with_read_and_answer(user_session("hello"), "BODY-A", "ANSWER-A");
        commit(&mut store, &first);

        // Verbose re-measures the cursor, then the insert of the new turn fails.
        store.dispatch(UiAction::ToggleVerbosity);
        let second = with_read_and_answer(first, "BODY-B", "ANSWER-B");
        store.commit(&second, |_| Err(io::Error::other("closed")));
        store.dispatch(UiAction::ToggleVerbosity);

        let inserted = commit(&mut store, &second);
        assert_eq!(count(&inserted, "ANSWER-B"), 1, "{inserted:?}");
        assert_eq!(count(&inserted, "ANSWER-A"), 0, "{inserted:?}");
        assert_eq!(count(&inserted, "read(a.rs)"), 1, "{inserted:?}");
        assert_eq!(count(&inserted, "BODY-B"), 0, "Normal again: {inserted:?}");
    }
}
