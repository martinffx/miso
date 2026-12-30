use super::*;
use crate::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::transcript::position::Position;
use miso_core::types::{PlanDecision, fixture_tool_result};
use std::sync::Arc;

const PATH: &str = "/home/u/.miso/plans/add-login.md";
const VERBOSITIES: [Verbosity; 3] = [Verbosity::Quiet, Verbosity::Normal, Verbosity::Verbose];

/// The call as the Transcript draws it, its quiet Work Group closed or `open`.
fn drawn(
    input: &str,
    status: ToolItemStatus,
    output: &str,
    verbosity: Verbosity,
    open: bool,
) -> Vec<String> {
    let result = (!status.is_open()).then(|| fixture_tool_result(status, output.to_string()));
    let tool = ToolItem::fixture("plan", input, status, result);
    let opened = open.then(|| Opened::Tools(tool.id())).into_iter().collect();
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(tool)],
    ));
    let mut cache = TranscriptCache::default();
    let layout = cache.lay_out(TranscriptProps {
        session,
        theme: default_theme(),
        width: 80,
        thinking_tick: 0,
        verbosity,
        opened: Some(Arc::new(opened)),
        clock_secs: None,
        thinking_clock_secs: None,
        send_key: None,
    });
    trimmed_line_texts(&layout.rows(Position::Latest, 20))
        .into_iter()
        .filter(|row| !row.is_empty())
        .collect()
}

fn lines(input: &str, status: ToolItemStatus, output: &str, verbosity: Verbosity) -> Vec<String> {
    drawn(input, status, output, verbosity, false)
}

/// Each action's input, its completed result and the header it then has, with and without the name.
fn calls() -> Vec<(String, String, &'static str, &'static str)> {
    let write = r##""topic":"login","markdown":"# Secret""##;
    let edit = r#""old_string":"Secret","new_string":"Other""#;
    let path = || PATH.to_string();
    let cases = [
        (
            "write",
            write,
            path(),
            "WritePlan(add-login.md)",
            "WritePlan",
        ),
        (
            "start",
            write,
            path(),
            "WritePlan(add-login.md)",
            "WritePlan",
        ),
        (
            "edit",
            edit,
            path(),
            "UpdatePlan(add-login.md)",
            "UpdatePlan",
        ),
        (
            "update",
            write,
            path(),
            "UpdatePlan(add-login.md)",
            "UpdatePlan",
        ),
        (
            "read",
            "",
            format!("{PATH}\n# Secret"),
            "ReadPlan(add-login.md)",
            "ReadPlan",
        ),
        (
            "enter",
            "",
            "Entered Plan Mode.".into(),
            "EnterPlanMode",
            "EnterPlanMode",
        ),
        (
            "request_approval",
            "",
            format!("Implement the approved plan at {PATH}.\n\n# Secret"),
            "RequestApproval",
            "RequestApproval",
        ),
    ];
    cases
        .into_iter()
        .map(|(action, fields, output, done, open)| {
            let comma = if fields.is_empty() { "" } else { "," };
            let input = format!(r#"{{"action":"{action}"{comma}{fields}}}"#);
            (input, output, done, open)
        })
        .collect()
}

#[test]
fn a_completed_plan_call_is_its_header_alone() {
    for (input, output, header, _) in calls() {
        for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
            assert_eq!(
                lines(&input, ToolItemStatus::Completed, &output, verbosity),
                [format!("⏺ {header}")],
                "{input} {verbosity:?}"
            );
        }
        assert_eq!(
            lines(&input, ToolItemStatus::Completed, &output, Verbosity::Quiet),
            ["▸ 1 tool called"],
            "{input}"
        );
        assert_eq!(
            drawn(
                &input,
                ToolItemStatus::Completed,
                &output,
                Verbosity::Quiet,
                true
            ),
            ["▾ 1 tool called".to_string(), format!("  ⏺ {header}")],
            "{input}"
        );
    }
}

#[test]
fn a_running_plan_call_names_no_file_and_shows_no_input() {
    for (input, _, _, header) in calls() {
        for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
            assert_eq!(
                lines(&input, ToolItemStatus::Running, "", verbosity),
                [format!("⏺ {header}")],
                "{input} {verbosity:?}"
            );
        }
        assert_eq!(
            lines(&input, ToolItemStatus::Running, "", Verbosity::Quiet),
            ["▸ 1 tool called"],
            "{input}"
        );
    }
}

#[test]
fn a_failed_plan_call_shows_its_error_and_no_input() {
    for (input, _, _, header) in calls() {
        for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
            let drawn = lines(&input, ToolItemStatus::Failed, "no match", verbosity);
            assert_eq!(drawn.len(), 2, "{input} {verbosity:?} {drawn:?}");
            assert_eq!(drawn[0], format!("⏺ {header}"));
            assert!(drawn[1].contains("no match"), "{drawn:?}");
        }
        let quiet = lines(&input, ToolItemStatus::Failed, "no match", Verbosity::Quiet);
        assert_eq!(
            quiet,
            [
                "▸ 1 tool called".to_string(),
                format!("  ⎿  {header} failed")
            ],
            "{input}"
        );
        let open = drawn(
            &input,
            ToolItemStatus::Failed,
            "no match",
            Verbosity::Quiet,
            true,
        );
        assert_eq!(open[1], format!("  ⏺ {header}"), "{open:?}");
        assert!(open[2].contains("no match"), "{open:?}");
        assert_eq!(open.len(), 3, "{open:?}");
    }
}

#[test]
fn an_unreadable_plan_call_is_the_tool_name_without_input() {
    for input in [
        r##"{"action":"write","markdown":"# Secr"##,
        r#"{"action":"approve"}"#,
        "{}",
    ] {
        for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
            assert_eq!(
                lines(input, ToolItemStatus::Pending, "", verbosity),
                ["⏺ plan"],
                "{input} {verbosity:?}"
            );
        }
    }
}

#[test]
fn the_revise_note_shows_when_the_call_is_open() {
    let input = r#"{"action":"request_approval"}"#;
    let drawn = lines(
        input,
        ToolItemStatus::Completed,
        &PlanDecision::revision_result("split step 2"),
        Verbosity::Verbose,
    );
    assert_eq!(
        drawn,
        [
            "⏺ RequestApproval",
            "  - Plan feedback: split step 2",
            "    Read the draft before you change it; the user may have edited it.",
        ]
    );
}

#[test]
fn the_draft_name_is_one_sanitized_line() {
    for verbosity in VERBOSITIES {
        let drawn = lines(
            r#"{"action":"read"}"#,
            ToolItemStatus::Completed,
            "/plans/a\u{1b}[31mb\t c.md\n# Secret",
            verbosity,
        );
        assert!(!drawn.join("\n").contains('\u{1b}'), "{drawn:?}");
        assert!(!drawn.join("\n").contains("Secret"), "{drawn:?}");
        assert_eq!(drawn.len(), 1, "{drawn:?}");
    }
}
