use super::*;

#[test]
fn a_modal_hides_the_composer_and_returns_the_draft_untouched_on_close() {
    for close in [
        tuirealm::event::Key::Esc,
        tuirealm::event::Key::Enter,
        tuirealm::event::Key::Char('q'),
        tuirealm::event::Key::Char('?'),
    ] {
        let (mut model, mut rx) = sink_model();
        paste_text(&mut model, "fix this");
        open_picker(&mut model, PickerKind::Help);

        let frame = frame_text(&mut model);
        assert!(frame.contains("Help"), "{close:?}: titled\n{frame}");
        assert!(frame.contains("Esc to close"), "{close:?}\n{frame}");
        assert!(
            !frame.contains("fix this"),
            "{close:?}: the Composer is hidden\n{frame}"
        );

        type_text(&mut model, "x");
        assert_eq!(
            model.composer_text(),
            "fix this",
            "{close:?}: keys go to the Modal"
        );

        send_key(&mut model, close);
        assert!(
            !frame_text(&mut model).contains("Esc to close"),
            "{close:?}"
        );
        assert_eq!(model.composer_text(), "fix this", "{close:?}");
        assert!(frame_text(&mut model).contains("fix this"), "{close:?}");
        assert!(rx.try_recv().is_err(), "{close:?}: closing sends nothing");
    }
}

#[test]
fn every_modal_is_titled_and_hides_the_composer() {
    for (kind, title) in [
        (PickerKind::Models, "Models"),
        (PickerKind::Modes, "Modes"),
        (PickerKind::Themes, "Themes"),
    ] {
        let (mut model, _rx) = sink_model();
        paste_text(&mut model, "my draft");
        open_picker(&mut model, kind);

        let frame = frame_text(&mut model);
        assert!(frame.contains(title), "{title}\n{frame}");
        assert!(frame.contains("Esc to close"), "{title}\n{frame}");
        assert!(!frame.contains("my draft"), "{title}\n{frame}");

        send_key(&mut model, tuirealm::event::Key::Esc);
        assert!(frame_text(&mut model).contains("my draft"), "{title}");
    }
}

/// The space after the name closes the Command Picker, so the Enter that follows is the
/// Composer's.
#[test]
fn one_enter_sends_a_skill_or_plan_with_the_arguments_typed_after_it() {
    use tuirealm::event::Key;
    for (typed, sent_text) in [
        ("/spec-plan add search", "/spec-plan add search"),
        ("/plan add search", "add search"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let skills = std::sync::Arc::new(miso_ui_store::test_support::skill_catalog(
            root.path(),
            &[("spec-plan", "")],
        ));
        let clock = FakeClock::new();
        let terminal = FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        };
        let mut harness = UiHarness::build_with(terminal, clock.clock(), |mut opts| {
            opts.selection_metadata.skills = skills;
            opts
        });
        harness.root(Session::default());
        for ch in typed.chars() {
            harness.key(Key::Char(ch));
        }

        harness.key(Key::Enter);

        let submitted: Vec<_> = harness
            .commands()
            .into_iter()
            .filter_map(|action| match action {
                Action::SubmitComposer { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(submitted, [sent_text], "{typed}");
    }
}
