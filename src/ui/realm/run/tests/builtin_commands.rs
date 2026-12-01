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
