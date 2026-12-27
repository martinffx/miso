//! A running shell's timer moves the Stream Section once a second and nothing else does, and no
//! line of a running shell call ever enters scrollback.

use super::*;
use crate::agent::types::{
    AssistantTurn, Item, ToolItem, ToolItemOrigin, ToolItemStatus, TurnStatus, UserTurn,
    UserTurnStatus, fixture_tool_result,
};
use crate::tool::context::ToolProgress;
use uuid::Uuid;

fn timestamp() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

/// The shell call's progress as published: its capped output, the lines written and its start.
fn progress(lines_written: u64) -> ToolProgress {
    ToolProgress {
        text: String::new(),
        data: Some(Box::new(serde_json::json!({
            "chunks": [{ "stdout": format!("line {lines_written}\n") }],
            "lines": lines_written,
        }))),
        started_at: chrono::DateTime::from_timestamp(1_000, 0),
    }
}

fn done_prompt() -> Turn {
    Turn::User(UserTurn::for_test(
        Uuid::new_v4(),
        timestamp(),
        &["earlier"],
        UserTurnStatus::Done,
    ))
}

/// The user's `!bd ready`, running or settled.
fn user_shell(id: Uuid, running: bool) -> Turn {
    let tool = if running {
        ToolItem::fixture(
            "shell",
            r#"{"command":"bd ready"}"#,
            ToolItemStatus::Running,
            None,
        )
    } else {
        ToolItem::fixture(
            "shell",
            r#"{"command":"bd ready"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "done".into(),
            )),
        )
    }
    .with_id(id)
    .with_origin(ToolItemOrigin::user_context("user-shell"));
    Turn::User(
        UserTurn::for_test(
            Uuid::new_v4(),
            timestamp(),
            &["!bd ready"],
            if running {
                UserTurnStatus::Materializing
            } else {
                UserTurnStatus::Recorded
            },
        )
        .with_tool_item(tool),
    )
}

/// The model's `bd ready`, running or settled.
fn model_shell(id: Uuid, running: bool) -> Turn {
    let tool = if running {
        ToolItem::fixture(
            "shell",
            r#"{"command":"bd ready"}"#,
            ToolItemStatus::Running,
            None,
        )
    } else {
        ToolItem::fixture(
            "shell",
            r#"{"command":"bd ready"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "done".into(),
            )),
        )
    }
    .with_id(id);
    Turn::Assistant(AssistantTurn::for_test(
        if running {
            TurnStatus::Streaming
        } else {
            TurnStatus::Finalized
        },
        timestamp(),
        vec![Item::Tool(tool)],
    ))
}

fn session_with(turn: Turn, progress: Option<(Uuid, ToolProgress)>) -> Session {
    let mut session = Session::default();
    session.turns_mut_for_test().push(done_prompt());
    session.turns_mut_for_test().push(turn);
    if let Some((id, progress)) = progress {
        session.live_mut().set_tool_progress(id, progress);
    }
    session
}

fn sync(
    section: &mut StreamSection,
    session: &Session,
    clock_secs: Option<i64>,
    inserted: &mut Vec<String>,
) {
    let theme = crate::ui::components::theme::default_theme();
    section.sync(
        &SyncInputs {
            session,
            theme: &theme,
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Quiet,
            clock_secs,
        },
        |lines| {
            inserted.extend(
                lines
                    .iter()
                    .map(|line| line.to_string().trim_end().to_string()),
            );
            Ok(())
        },
    );
}

#[test]
fn a_running_shell_replans_when_the_second_changes_and_not_within_it() {
    let id = Uuid::new_v4();
    let session = session_with(user_shell(id, true), Some((id, progress(5))));
    let mut section = StreamSection::default();
    let mut inserted = Vec::new();

    sync(&mut section, &session, Some(1_014), &mut inserted);
    let first = Arc::clone(section.rendered());
    sync(&mut section, &session, Some(1_014), &mut inserted);
    assert!(Arc::ptr_eq(&first, section.rendered()), "within the second");

    sync(&mut section, &session, Some(1_015), &mut inserted);
    assert!(!Arc::ptr_eq(&first, section.rendered()), "the second moved");
    assert!(
        section
            .rendered()
            .to_vec()
            .iter()
            .any(|line| line.to_string().contains("(15s)"))
    );
}

#[test]
fn without_a_running_shell_the_clock_replans_nothing() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(done_prompt());
    let mut section = StreamSection::default();
    let mut inserted = Vec::new();

    sync(&mut section, &session, None, &mut inserted);
    let first = Arc::clone(section.rendered());
    sync(&mut section, &session, None, &mut inserted);

    assert!(Arc::ptr_eq(&first, section.rendered()));
}

/// Syncs a running shell through `seconds`, then settles it, and returns every line committed.
fn committed_through(
    running: impl Fn(Uuid) -> Turn,
    settled: impl Fn(Uuid) -> Turn,
) -> Vec<String> {
    let id = Uuid::new_v4();
    let mut section = StreamSection::default();
    let mut inserted = Vec::new();
    for (second, lines) in [(1_000, 0), (1_001, 3), (1_002, 40), (1_003, 41)] {
        let session = session_with(running(id), Some((id, progress(lines.max(1)))));
        sync(&mut section, &session, Some(second), &mut inserted);
        assert!(
            inserted.iter().all(|line| !line.contains("⎿")
                && !line.contains("earlier line")
                && !line.contains("s)")),
            "a running shell reached scrollback: {inserted:?}"
        );
    }
    // The call settles, its progress goes with it, and the clock stops.
    sync(
        &mut section,
        &session_with(settled(id), None),
        None,
        &mut inserted,
    );
    inserted
}

#[test]
fn no_running_user_shell_line_is_committed_and_finishing_leaves_one_line() {
    let inserted = committed_through(|id| user_shell(id, true), |id| user_shell(id, false));

    assert_eq!(
        inserted
            .iter()
            .filter(|line| line.contains("shell(bd ready)"))
            .count(),
        1,
        "{inserted:?}"
    );
    assert!(
        inserted.iter().any(|line| line == "> shell(bd ready)"),
        "{inserted:?}"
    );
    assert!(
        !inserted
            .iter()
            .any(|line| line.contains("⎿") || line.contains("line ")),
        "{inserted:?}"
    );
}

#[test]
fn no_running_model_shell_line_is_committed_and_finishing_leaves_one_line() {
    let inserted = committed_through(|id| model_shell(id, true), |id| model_shell(id, false));

    assert_eq!(
        inserted
            .iter()
            .filter(|line| line.contains("shell(bd ready)"))
            .count(),
        1,
        "{inserted:?}"
    );
    assert!(
        inserted.iter().any(|line| line == "⏺ shell(bd ready)"),
        "{inserted:?}"
    );
    assert!(
        !inserted.iter().any(|line| line.contains("⎿")),
        "{inserted:?}"
    );
}

/// The user's `!bd ready`, which exited non-zero.
fn failed_user_shell(id: Uuid) -> Turn {
    let result = crate::tool::ToolResult::from_execution(
        crate::agent::tools::shell::shell_execution_result(
            crate::agent::shell::ShellResult::completed(
                "",
                "operation not permitted\n",
                Some(1),
                None,
                false,
                false,
                false,
            ),
        ),
        true,
    );
    let tool = ToolItem::fixture(
        "shell",
        r#"{"command":"bd ready"}"#,
        ToolItemStatus::Completed,
        Some(result),
    )
    .with_id(id)
    .with_origin(ToolItemOrigin::user_context("user-shell"));
    let turn = UserTurn::for_test(
        Uuid::new_v4(),
        timestamp(),
        &["!bd ready"],
        UserTurnStatus::Recorded,
    );
    Turn::User(turn.with_tool_item(tool))
}

#[test]
fn a_failed_user_shell_call_commits_its_header_and_tail_once() {
    let inserted = committed_through(|id| user_shell(id, true), failed_user_shell);

    let card: Vec<_> = inserted
        .iter()
        .skip_while(|line| *line != "> shell(bd ready)")
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        card,
        ["> shell(bd ready)", "  ⎿  operation not permitted"],
        "{inserted:?}"
    );
}
