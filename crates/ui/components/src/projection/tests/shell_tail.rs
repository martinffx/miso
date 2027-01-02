//! A running shell call shows its last lines, a count of the earlier ones and a timer; a
//! finished User Shell Call is one line, or shows its last lines when it failed.
use super::*;

const COMMAND: &str = "bd ready";

fn shell_input() -> String {
    format!(r#"{{"command":"{COMMAND}"}}"#)
}

/// A session with the model's shell call, `⏺`, in `status`.
fn model_shell(tool_id: Uuid, status: ToolItemStatus) -> Session {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", shell_input(), status, None).with_id(tool_id),
        )],
    ));
    session
}

/// A session with the user's shell call, `>`, in `status`; a settled one holds `result`.
fn user_shell(
    tool_id: Uuid,
    status: ToolItemStatus,
    result: Option<miso_core::tool::ToolResult>,
) -> Session {
    let running = status == ToolItemStatus::Running;
    let tool = ToolItem::fixture("shell", shell_input(), status, result)
        .with_id(tool_id)
        .with_origin(ToolItemOrigin::user_context("user-shell"));
    let mut session = Session::default();
    session.turns_mut_for_test().push(Turn::User(
        UserTurn::for_test(
            Uuid::new_v4(),
            timestamp(),
            &[&format!("!{COMMAND}")],
            if running {
                UserTurnStatus::Materializing
            } else {
                UserTurnStatus::Recorded
            },
        )
        .with_tool_item(tool),
    ));
    session
}

fn output(text: &str, total_lines: usize, elapsed_secs: Option<u64>) -> LiveOutput {
    LiveOutput {
        chunks: vec![ShellOutputChunk::Stdout(text.to_string())],
        total_lines: Some(total_lines),
        elapsed_secs,
    }
}

fn render(session: &Session, tool_id: Uuid, live: LiveOutput, verbosity: Verbosity) -> Vec<String> {
    render_width(session, tool_id, live, verbosity, 60)
}

fn render_width(
    session: &Session,
    tool_id: Uuid,
    live: LiveOutput,
    verbosity: Verbosity,
    width: u16,
) -> Vec<String> {
    let rendered = render_session_lines_with_live_shell_output(
        &session.into(),
        RenderContext {
            theme: &default_theme(),
            width,
            thinking_tick: 0,
            verbosity,
            last_queued: None,
        },
        &HashMap::from([(tool_id, live)]),
    );
    trimmed_line_texts(&rendered.to_vec())
}

/// The last ten of a hundred lines, which is all the Live Output cap keeps.
fn hundred_lines() -> LiveOutput {
    let text = (91..=100)
        .map(|n| format!("line {n}\n"))
        .collect::<String>();
    output(&text, 100, Some(14))
}

#[test]
fn a_running_user_shell_call_shows_its_last_three_lines_the_earlier_count_and_the_timer() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);

    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        assert_eq!(
            render(&session, id, hundred_lines(), verbosity),
            [
                "> shell(bd ready)",
                "  ⎿  ... 97 earlier lines",
                "     line 98",
                "     line 99",
                "     line 100  (14s)",
            ],
            "{verbosity:?}"
        );
    }
}

#[test]
fn a_running_model_shell_call_looks_the_same_under_the_circle() {
    let id = Uuid::new_v4();
    let session = model_shell(id, ToolItemStatus::Running);

    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        assert_eq!(
            render(&session, id, hundred_lines(), verbosity),
            [
                "⏺ shell(bd ready)",
                "  ⎿  ... 97 earlier lines",
                "     line 98",
                "     line 99",
                "     line 100  (14s)",
            ],
            "{verbosity:?}"
        );
    }
}

#[test]
fn a_running_shell_call_with_no_output_yet_shows_only_its_timer() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);
    let silent = LiveOutput {
        elapsed_secs: Some(14),
        ..LiveOutput::default()
    };

    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        assert_eq!(
            render(&session, id, silent.clone(), verbosity),
            ["> shell(bd ready)", "  ⎿  (14s)"],
            "{verbosity:?}"
        );
    }
}

#[test]
fn three_lines_or_fewer_have_no_earlier_lines_row() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);

    assert_eq!(
        render(
            &session,
            id,
            output("a\nb\n", 2, Some(3)),
            Verbosity::Normal
        ),
        ["> shell(bd ready)", "  ⎿  a", "     b  (3s)"]
    );
    assert_eq!(
        render(
            &session,
            id,
            output("a\nb\nc\n", 3, Some(3)),
            Verbosity::Normal
        ),
        ["> shell(bd ready)", "  ⎿  a", "     b", "     c  (3s)"]
    );
}

#[test]
fn a_single_earlier_line_is_not_plural_and_a_line_being_written_counts() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);

    assert_eq!(
        render(
            &session,
            id,
            output("a\nb\nc\nd", 4, None),
            Verbosity::Normal
        ),
        [
            "> shell(bd ready)",
            "  ⎿  ... 1 earlier line",
            "     b",
            "     c",
            "     d"
        ]
    );
}

#[test]
fn a_running_shell_call_without_a_clock_shows_no_timer() {
    let id = Uuid::new_v4();
    let session = model_shell(id, ToolItemStatus::Running);

    assert_eq!(
        render(&session, id, output("a\n", 1, None), Verbosity::Normal),
        ["⏺ shell(bd ready)", "  ⎿  a"]
    );
}

#[test]
fn long_lines_are_cut_to_the_width_and_keep_the_timer() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);
    let long = "x".repeat(200);

    let rows = render_width(
        &session,
        id,
        output(&format!("{long}\n{long}\n"), 2, Some(7)),
        Verbosity::Normal,
        30,
    );

    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(
        rows[1].starts_with("  ⎿  xxxx") && rows[1].chars().count() < 30,
        "{rows:?}"
    );
    assert!(
        rows[2].ends_with("  (7s)") && rows[2].chars().count() < 30,
        "{rows:?}"
    );
}

#[test]
fn output_is_sanitized_before_it_is_drawn() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);

    assert_eq!(
        render(
            &session,
            id,
            output("\u{1b}[31mred\u{1b}[0m\n", 1, None),
            Verbosity::Normal
        ),
        ["> shell(bd ready)", "  ⎿  red"]
    );
}

#[test]
fn a_line_one_stream_leaves_unfinished_does_not_run_into_the_other() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);
    let live = LiveOutput {
        chunks: vec![
            ShellOutputChunk::Stdout("out".into()),
            ShellOutputChunk::Stderr("err".into()),
        ],
        ..LiveOutput::default()
    };

    assert_eq!(
        render(&session, id, live, Verbosity::Normal),
        ["> shell(bd ready)", "  ⎿  out", "     err"]
    );
}

fn finished_user_shell(status: ToolItemStatus, result: miso_core::tool::ToolResult) -> Session {
    user_shell(Uuid::new_v4(), status, Some(result))
}

fn shell_result(result: ShellResult) -> miso_core::tool::ToolResult {
    miso_core::tool::ToolResult::from_execution(
        miso_core::shell::shell_execution_result(result),
        true,
    )
}

#[test]
fn a_successful_or_stopped_user_shell_call_is_one_line_in_both_modes() {
    let completed = shell_result(ShellResult::completed(
        "lots\nof\noutput\n",
        "",
        Some(0),
        None,
        false,
        false,
        false,
    ));
    let interrupted = shell_result(ShellResult::interrupted("partial", ""));
    let cancelled = miso_core::tool::ToolResult::from_execution(
        Err(miso_core::tool::ToolError::cancelled()),
        false,
    );
    let cases = [
        (
            ToolItemStatus::Completed,
            completed,
            default_theme().badge_ok,
        ),
        (
            ToolItemStatus::Interrupted,
            interrupted,
            default_theme().badge_warn,
        ),
        (
            ToolItemStatus::Cancelled,
            cancelled,
            default_theme().badge_warn,
        ),
    ];

    for (status, result, marker_style) in cases {
        let session = finished_user_shell(status, result);
        for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
            let rendered = render_session_lines_with_verbosity(
                &(&session).into(),
                &default_theme(),
                60,
                verbosity,
            );
            let lines = rendered.to_vec();
            assert_eq!(
                trimmed_line_texts(&lines),
                ["> shell(bd ready)"],
                "{status:?} {verbosity:?}"
            );
            // The colour of the `>` says how it ended, as the `⏺` does.
            assert_eq!(lines[0].spans[0].style, marker_style, "{status:?}");
        }
    }
}

/// The rows of a settled User Shell Call, checked to be the same in both Verbosity modes.
fn settled_rows(status: ToolItemStatus, result: miso_core::tool::ToolResult) -> Vec<String> {
    let session = finished_user_shell(status, result);
    let [normal, verbose] = [Verbosity::Normal, Verbosity::Verbose].map(|verbosity| {
        let rendered = render_session_lines_with_verbosity(
            &(&session).into(),
            &default_theme(),
            60,
            verbosity,
        );
        trimmed_line_texts(&rendered.to_vec())
    });
    assert_eq!(normal, verbose);
    normal
}

fn exited(stdout: &str, stderr: &str, exit_code: i32) -> miso_core::tool::ToolResult {
    shell_result(ShellResult::completed(
        stdout,
        stderr,
        Some(exit_code),
        None,
        false,
        false,
        false,
    ))
}

#[test]
fn a_user_shell_call_that_exits_non_zero_shows_its_last_three_lines_stderr_included() {
    let result = exited(
        "one\ntwo\nthree\n",
        "\u{1b}[31mbd: operation not permitted\u{1b}[0m\n",
        1,
    );

    assert_eq!(
        settled_rows(ToolItemStatus::Completed, result),
        [
            "> shell(bd ready)",
            "  ⎿  ... 1 earlier line",
            "     two",
            "     three",
            "     bd: operation not permitted",
        ]
    );
}

#[test]
fn a_user_shell_call_that_timed_out_or_was_signalled_shows_its_output() {
    for (signal, timed_out) in [(None, true), (Some(9), false)] {
        let result = shell_result(ShellResult::completed(
            "waiting\n",
            "",
            None,
            signal,
            timed_out,
            false,
            false,
        ));
        assert_eq!(
            settled_rows(ToolItemStatus::Completed, result),
            ["> shell(bd ready)", "  ⎿  waiting"]
        );
    }
}

#[test]
fn a_user_shell_call_that_could_not_run_shows_why() {
    let failed = miso_core::tool::ToolResult::from_execution(
        Err(miso_core::tool::ToolError::failure(
            "spawn_failed",
            "no shell",
        )),
        true,
    );

    assert_eq!(
        settled_rows(ToolItemStatus::Failed, failed),
        ["> shell(bd ready)", "  ⎿  Error [spawn_failed]: no shell"]
    );
}

#[test]
fn truncated_output_gives_no_count_of_earlier_lines_it_cannot_know() {
    let result = shell_result(ShellResult::completed(
        "head\n... [900 bytes omitted] ...\na\nb\nc\n",
        "",
        Some(2),
        None,
        false,
        true,
        false,
    ));

    assert_eq!(
        settled_rows(ToolItemStatus::Completed, result),
        ["> shell(bd ready)", "  ⎿  a", "     b", "     c"]
    );
}

#[test]
fn a_finished_model_shell_call_keeps_its_card() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            "shell",
            shell_input(),
            ToolItemStatus::Completed,
            Some(shell_result(ShellResult::completed(
                "hidden",
                "",
                Some(1),
                None,
                false,
                false,
                false,
            ))),
        ))],
    ));

    let verbose = trimmed_line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert_eq!(verbose[0], "⏺ shell(bd ready)");
    assert!(
        verbose.iter().any(|line| line.contains("exit code 1")),
        "{verbose:?}"
    );
}

#[test]
fn a_blank_output_line_keeps_its_row_and_the_bracket() {
    let id = Uuid::new_v4();
    let session = user_shell(id, ToolItemStatus::Running, None);

    assert_eq!(
        render(
            &session,
            id,
            output("\nfirst\n", 2, Some(14)),
            Verbosity::Normal
        ),
        ["> shell(bd ready)", "  ⎿", "     first  (14s)"],
    );
}
