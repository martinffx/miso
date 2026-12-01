use super::*;
use crate::agent::types::apply_model;

#[test]
fn builtin_submissions_open_pickers_only_after_the_agent_accepts() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    for (text, picker, marker) in [
        ("/help", UiPicker::Help, "? for help menu"),
        ("/model", UiPicker::Models, "openai/gpt-5.5"),
        ("/theme", UiPicker::Themes, "Catppuccin Mocha theme"),
        ("/mode", UiPicker::Modes, "prompt mode"),
    ] {
        let (mut model, mut rx) = sink_model();
        // The published Session carries the model the Status Bar and the picker show.
        model.update_published(|session| apply_model(session, "openai/gpt-5.5".parse().unwrap()));
        // The Status Bar already shows some of these markers (the model name), so
        // "nothing opened" is a status area unchanged from before the submission.
        let closed = rendered_picker(&mut model);
        let id = submit_pasted(&mut model, &mut rx, text);
        assert_eq!(
            rendered_picker(&mut model),
            closed,
            "{text}: nothing opens before the Agent answers"
        );
        assert_eq!(
            model.composer_text(),
            text,
            "{text}: draft stays until accepted"
        );

        accept(
            &mut model,
            id,
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)),
        );

        assert!(frame_text(&mut model).contains(marker), "{text}");
        assert_ne!(
            rendered_picker(&mut model),
            closed,
            "{text}: a picker opened"
        );
        assert_eq!(
            model.composer_text(),
            "",
            "{text}: accepted draft is cleared"
        );
        assert_eq!(
            model.turn_summary(),
            TurnSummary::Idle,
            "{text}: no stuck streaming status"
        );
        assert!(rx.try_recv().is_err(), "{text}: no further command");
    }
}

#[test]
fn clear_acceptance_clears_the_draft_without_a_new_session_command() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/clear");

    model.publish(Session::default());
    accept(
        &mut model,
        id,
        AcceptedSubmission::Builtin(Builtin::NewSession),
    );

    assert_eq!(model.composer_text(), "");
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
    assert!(
        rx.try_recv().is_err(),
        "the UI no longer sends NewSession itself"
    );
}

#[test]
fn quit_and_exit_end_the_ui_only_after_exit_is_accepted() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::Builtin;
    for text in ["/quit", "/exit"] {
        let (mut model, mut rx) = sink_model();
        let id = submit_pasted(&mut model, &mut rx, text);
        assert!(!model.quit(), "{text}: not before the Agent shuts down");
        accept(&mut model, id, AcceptedSubmission::Builtin(Builtin::Exit));
        assert!(model.quit(), "{text}");
    }
}

#[test]
fn failed_submission_keeps_the_text_unlocks_and_shows_the_error() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut opts = RuntimeOpts::test(crate::ui::theme::default_theme())
        .with_command_sink(tx)
        .with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Runtime::new_test(opts).unwrap();

    // The UI no longer judges Skills: a disabled one is sent and rejected by the Agent.
    let id = submit_pasted(&mut model, &mut rx, "/hidden");
    model.fail_published(
        id,
        crate::agent::protocol::SubmissionError::SkillNotUserInvocable("hidden".into()).into(),
    );

    assert_eq!(model.composer_text(), "/hidden");
    assert!(activity_text(&model).contains("does not allow"));
    assert_no_exception_in_status_bar(&model);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(
        matches!(rx.try_recv(), Ok(Action::SubmitComposer { .. })),
        "the Composer is editable and submittable again"
    );
}

#[test]
fn results_for_other_submissions_change_nothing() {
    use crate::agent::protocol::AcceptedSubmission;
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    let stale = uuid::Uuid::new_v4();

    accept(&mut model, stale, AcceptedSubmission::UserTurn);
    model.fail_published(
        stale,
        crate::agent::protocol::AgentError::Other("late failure".into()),
    );

    assert_eq!(model.composer_text(), "hello");
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err(), "still awaiting the real answer");
    accept(&mut model, id, AcceptedSubmission::UserTurn);
    assert_eq!(model.composer_text(), "");
}
