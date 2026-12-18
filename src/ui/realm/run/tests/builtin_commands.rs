use super::*;
use crate::agent::types::apply_model;

#[test]
fn pure_ui_builtins_open_their_picker_at_once_and_send_nothing() {
    for (text, marker) in [
        ("/help", "? for help menu"),
        ("/model", "openai/gpt-5.5"),
        ("/theme", "Catppuccin Mocha theme"),
        ("/mode", "prompt mode"),
        ("/agents", "Reviewing Authentication"),
    ] {
        let (mut model, mut rx) = sink_model();
        // The published Session carries the model the Status Bar and the picker show.
        model.update_published(|session| apply_model(session, "openai/gpt-5.5".parse().unwrap()));
        // `/agents` opens only when the root has a child to list.
        let child = viewport_child(&Session::default(), "Agent-A");
        model.update_published(|session| session.live_mut().put_child(child));
        // The Status Bar already shows some of these markers (the model name), so
        // "nothing opened" is a status area unchanged from before the submission.
        let closed = rendered_picker(&mut model);
        paste_text(&mut model, text);
        send_key(&mut model, tuirealm::event::Key::Enter);
        tick_picker(&mut model);

        assert!(rx.try_recv().is_err(), "{text}: no request is sent");
        assert!(frame_text(&mut model).contains(marker), "{text}");
        assert_ne!(
            rendered_picker(&mut model),
            closed,
            "{text}: a picker opened"
        );
        assert_eq!(model.composer_text(), "", "{text}: the draft is cleared");
        assert_eq!(
            model.turn_summary(),
            TurnSummary::Idle,
            "{text}: no stuck streaming status"
        );
    }
}

#[test]
fn a_typed_bare_slash_opens_the_command_picker_at_once_and_sends_nothing() {
    let (mut model, mut rx) = sink_model();
    let closed = rendered_picker(&mut model);

    model.submit(
        "/".into(),
        SubmissionSource::Composer {
            draft: "/".into(),
            kind: crate::ui::store::composer::DraftKind::Prompt,
            agent: None,
        },
    );
    tick_picker(&mut model);

    assert!(rx.try_recv().is_err(), "no request is sent");
    let rows = rendered_picker(&mut model);
    assert_ne!(rows, closed, "a picker opened");
    assert!(rows.join("\n").contains("/help"), "{rows:?}");
}

#[test]
fn permissions_opens_its_panel_at_once_and_sends_nothing() {
    let (mut model, mut rx) = sink_model();

    paste_text(&mut model, "/permissions");
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert!(model.permissions_open());
    assert!(rx.try_recv().is_err(), "no request is sent");
    assert_eq!(model.composer_text(), "");
}

#[test]
fn provider_and_config_wait_for_the_agent_to_answer() {
    use crate::agent::protocol::Outcome;
    for (text, outcome) in [
        ("/provider", Outcome::Providers(Vec::new())),
        ("/config", Outcome::Config(Vec::new())),
    ] {
        let (mut model, mut rx) = sink_model();
        let id = submit_pasted(&mut model, &mut rx, text);
        assert_eq!(
            model.composer_text(),
            text,
            "{text}: draft stays until accepted"
        );

        accept(&mut model, &rx, id, outcome);

        assert_eq!(
            model.composer_text(),
            "",
            "{text}: accepted draft is cleared"
        );
    }
}
