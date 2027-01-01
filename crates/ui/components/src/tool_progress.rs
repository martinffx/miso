//! The live output of running tools, read from the Tool Progress the Agent published.

use super::projection::LiveOutput;
use miso_core::shell::ShellOutputChunk;
use miso_core::turn::live_end_start;
use miso_core::types::{Excerpt, Item, ItemId, ToolItem, ToolItemStatus, ToolKind, Turn};
use std::collections::HashMap;

/// The Tool Progress of every running tool of `session`, as what it has shown so far. A tool that
/// is no longer running has none. Shell progress keeps its stdout/stderr chunks, the count of
/// lines written and how long it has run at `clock_secs` (Unix seconds; no timer without it);
/// every other tool shows its progress text.
pub fn tool_progress_output(
    session: &Excerpt,
    clock_secs: Option<i64>,
) -> HashMap<ItemId, LiveOutput> {
    let progress = session.live().tool_progress();
    if progress.is_empty() {
        return HashMap::new();
    }
    let turns = session.turns();
    // A running tool is in the live end, so no older turn is read.
    turns
        .iter()
        .rev()
        .take(turns.len() - live_end_start(turns))
        .flat_map(|turn| -> Vec<&ToolItem> {
            match &**turn {
                Turn::Assistant(assistant) => assistant
                    .items()
                    .iter()
                    .filter_map(|item| match &**item {
                        Item::Tool(tool) => Some(tool),
                        _ => None,
                    })
                    .collect(),
                // A User Shell Call runs inside its User Turn; its other tool items never show
                // progress.
                Turn::User(user) => user
                    .tool_items()
                    .iter()
                    .filter(|tool| tool.kind() == ToolKind::Shell)
                    .map(|tool| &**tool)
                    .collect(),
                Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
                    Vec::new()
                }
            }
        })
        .filter(|tool| tool.status() == ToolItemStatus::Running)
        .filter_map(|tool| {
            let progress = progress.get(&tool.id())?;
            if tool.name() != "shell" {
                let chunks = vec![ShellOutputChunk::Stdout(progress.text.clone())];
                return Some((tool.id(), LiveOutput::from(chunks)));
            }
            let data = progress.data.as_ref();
            let chunks = data
                .and_then(|data| data.get("chunks"))
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_else(|| vec![ShellOutputChunk::Stdout(progress.text.clone())]);
            let total_lines = data
                .and_then(|data| data.get("lines"))
                .and_then(serde_json::Value::as_u64)
                .map(|lines| lines as usize);
            let elapsed_secs = clock_secs.zip(progress.started_at).map(|(now, started)| {
                u64::try_from(now.saturating_sub(started.timestamp())).unwrap_or(0)
            });
            Some((
                tool.id(),
                LiveOutput {
                    chunks,
                    total_lines,
                    elapsed_secs,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::{
        RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
    };
    use crate::theme::UiTheme;
    use crate::transcript::cache::{TranscriptCache, TranscriptProps};
    use crate::transcript::position::Position;
    use crate::{AgentRow, AgentRowsProps, AgentRowsView};
    use miso_core::tool::context::ToolProgress;
    use miso_core::types::Session;
    use miso_core::types::{
        AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, ToolItem,
        TurnStatus,
    };
    use uuid::Uuid;

    fn timestamp() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    /// `session` with one tool called `name` in `status`, showing `progress` when given.
    fn with_tool(
        mut session: Session,
        name: &str,
        status: ToolItemStatus,
        progress: Option<ToolProgress>,
    ) -> Session {
        let id = Uuid::new_v4();
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                timestamp(),
                vec![Item::Tool(
                    ToolItem::fixture(name, "{}", status, None).with_id(id),
                )],
            )));
        if let Some(progress) = progress {
            session.live_mut().set_tool_progress(id, progress);
        }
        session
    }

    fn child() -> Session {
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn".into(),
                "reviewer".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                "reviewer label".into(),
            ),
        )
    }

    fn chunked(text: &str) -> ToolProgress {
        ToolProgress {
            started_at: None,
            text: text.into(),
            data: Some(Box::new(serde_json::json!({
                "chunks": [{ "stdout": "out line" }, { "stderr": "err line" }]
            }))),
        }
    }

    fn rendered_text(rendered: &RenderedSession) -> Vec<String> {
        rendered
            .range(0..rendered.len())
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    /// The root's lines as the block renderer draws them.
    fn planned(session: &Session, verbosity: Verbosity, clock_secs: Option<i64>) -> Vec<String> {
        let theme = UiTheme::default();
        rendered_text(&render_session_cached(
            &session.into(),
            RenderContext {
                theme: &theme,
                width: 60,
                thinking_tick: 0,
                verbosity,
                last_queued: None,
            },
            &tool_progress_output(&session.into(), clock_secs),
            true,
            &mut TurnRenderCache::default(),
        ))
    }

    fn root_text(session: &Session) -> Vec<String> {
        planned(session, Verbosity::Verbose, None)
    }

    fn row_text(child: &Session) -> Vec<String> {
        let theme = UiTheme::default();
        let mut view = AgentRowsView::default();
        let props = AgentRowsProps::new(
            std::iter::once(AgentRow {
                id: child.id(),
                definition: child.delegation().unwrap().definition.clone(),
                label: child.delegation().unwrap().label.clone(),
                color: child.delegation().unwrap().color,
                session: Some(child.clone().into()),
                outcome: None,
                progress: None,
                wait: None,
            })
            .collect(),
            None,
            None,
            60,
            &theme,
        );
        view.desired_height(&props, 20);
        rendered_text(&view.rendered_for_test(child.id()).unwrap())
    }

    fn transcript_text(child: &Session) -> Vec<String> {
        let props = TranscriptProps {
            session: child.clone().into(),
            theme: UiTheme::default(),
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
            clock_secs: None,
            thinking_clock_secs: None,
            opened: Default::default(),
            send_key: None,
            edges: Default::default(),
        };
        TranscriptCache::default()
            .lay_out(props)
            .rows(Position::Latest, u16::MAX)
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    fn contains(rows: &[String], needle: &str) -> bool {
        rows.iter().any(|row| row.contains(needle))
    }

    #[test]
    fn a_non_shell_tool_shows_its_progress_text_in_the_root_and_the_inspector() {
        let root = with_tool(
            Session::new(),
            "grep",
            ToolItemStatus::Running,
            Some(chunked("progress text")),
        );
        let child = with_tool(
            child(),
            "grep",
            ToolItemStatus::Running,
            Some(chunked("progress text")),
        );

        // A running child's row is Normal: it shows the call's header, not its progress.
        assert!(!contains(&row_text(&child), "progress text"));
        for rows in [root_text(&root), transcript_text(&child)] {
            assert!(contains(&rows, "progress text"), "{rows:?}");
            assert!(!contains(&rows, "out line"), "{rows:?}");
            assert!(!contains(&rows, "stdout:"), "{rows:?}");
            assert!(!contains(&rows, "stderr:"), "{rows:?}");
        }
    }

    #[test]
    fn a_shell_tool_shows_stdout_and_stderr_in_the_root_and_the_inspector() {
        let root = with_tool(
            Session::new(),
            "shell",
            ToolItemStatus::Running,
            Some(chunked("ignored")),
        );
        let child = with_tool(
            child(),
            "shell",
            ToolItemStatus::Running,
            Some(chunked("ignored")),
        );

        // A running child's row is Normal: it shows the call's header, not its output.
        assert!(!contains(&row_text(&child), "out line"));
        for rows in [root_text(&root), transcript_text(&child)] {
            assert!(contains(&rows, "out line"), "{rows:?}");
            assert!(contains(&rows, "err line"), "{rows:?}");
            assert!(!contains(&rows, "ignored"), "{rows:?}");
        }
    }

    #[test]
    fn a_running_user_shell_call_shows_stdout_and_stderr_in_the_root() {
        use miso_core::types::{ToolItemOrigin, UserTurn, UserTurnStatus};
        let id = Uuid::new_v4();
        let tool = ToolItem::fixture(
            "shell",
            r#"{"command":"make"}"#,
            ToolItemStatus::Running,
            None,
        )
        .with_id(id)
        .with_origin(ToolItemOrigin::user_context("user-shell"));
        let mut session = Session::new();
        session.turns_mut_for_test().push(Turn::User(
            UserTurn::for_test(
                Uuid::new_v4(),
                timestamp(),
                &["!make"],
                UserTurnStatus::Materializing,
            )
            .with_tool_item(tool),
        ));
        session.live_mut().set_tool_progress(id, chunked("ignored"));

        let rows = root_text(&session);
        assert!(contains(&rows, "out line"), "{rows:?}");
        assert!(contains(&rows, "err line"), "{rows:?}");
    }

    /// Shell progress as the Agent publishes it: the capped last ten lines, how many were
    /// written in all, and when the command started.
    fn shell_progress(lines_written: u64, started_at: Option<i64>) -> ToolProgress {
        let capped = (lines_written - 9..=lines_written)
            .map(|n| format!("line {n}\n"))
            .collect::<String>();
        ToolProgress {
            text: String::new(),
            data: Some(Box::new(
                serde_json::json!({ "chunks": [{ "stdout": capped }], "lines": lines_written }),
            )),
            started_at: started_at.and_then(|secs| chrono::DateTime::from_timestamp(secs, 0)),
        }
    }

    fn root_text_at(session: &Session, clock_secs: Option<i64>) -> Vec<String> {
        planned(session, Verbosity::Normal, clock_secs)
            .into_iter()
            .map(|line| line.trim_end().to_string())
            .collect()
    }

    #[test]
    fn the_earlier_line_count_keeps_climbing_after_the_live_output_cap() {
        let mut session = with_tool(
            Session::new(),
            "shell",
            ToolItemStatus::Running,
            Some(shell_progress(100, Some(1_000))),
        );
        let id = *session.live().tool_progress().keys().next().unwrap();

        let rows = root_text_at(&session, Some(1_014));
        assert!(contains(&rows, "... 97 earlier lines"), "{rows:?}");
        assert!(contains(&rows, "line 100  (14s)"), "{rows:?}");

        // The cap keeps ten lines however many are written; the count follows the source.
        session
            .live_mut()
            .set_tool_progress(id, shell_progress(250, Some(1_000)));
        let rows = root_text_at(&session, Some(1_015));
        assert!(contains(&rows, "... 247 earlier lines"), "{rows:?}");
        assert!(contains(&rows, "line 250  (15s)"), "{rows:?}");
    }

    #[test]
    fn a_silent_shell_shows_its_timer_from_the_start_time_alone() {
        let started_only = ToolProgress {
            text: String::new(),
            data: None,
            started_at: chrono::DateTime::from_timestamp(1_000, 0),
        };
        let session = with_tool(
            Session::new(),
            "shell",
            ToolItemStatus::Running,
            Some(started_only),
        );

        assert!(contains(&root_text_at(&session, Some(1_014)), "⎿  (14s)"));
        assert!(!contains(&root_text_at(&session, None), "⎿"));
    }

    #[test]
    fn a_running_tool_without_chunks_shows_its_progress_text() {
        let session = with_tool(
            Session::new(),
            "shell",
            ToolItemStatus::Running,
            Some(ToolProgress {
                started_at: None,
                text: "plain".into(),
                data: None,
            }),
        );
        let output = tool_progress_output(&(&session).into(), None);
        assert_eq!(
            output.into_values().collect::<Vec<_>>(),
            [LiveOutput::from(vec![ShellOutputChunk::Stdout(
                "plain".into()
            )])]
        );
    }

    #[test]
    fn a_tool_that_is_not_running_or_has_no_progress_has_no_output() {
        let settled = with_tool(
            Session::new(),
            "shell",
            ToolItemStatus::Pending,
            Some(chunked("x")),
        );
        assert!(tool_progress_output(&(&settled).into(), None).is_empty());
        let silent = with_tool(Session::new(), "shell", ToolItemStatus::Running, None);
        assert!(tool_progress_output(&(&silent).into(), None).is_empty());
    }
}
