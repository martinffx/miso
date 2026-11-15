use super::*;

#[test]
fn command_picker_runs_a_builtin_at_once_and_the_agent_opens_its_modal() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    for (query, text, picker, marker) in [
        ("mod", "/model", UiPicker::Models, "openai/gpt-5.5"),
        (
            "theme",
            "/theme",
            UiPicker::Themes,
            "Catppuccin Mocha theme",
        ),
    ] {
        let (mut model, mut rx) = sink_model();
        model.update_published(|session| session.set_model("openai/gpt-5.5".parse().unwrap()));
        let closed = rendered_picker(&mut model);
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in query.chars() {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        let Command::SubmitComposer {
            submission_id,
            text: sent,
        } = rx
            .try_recv()
            .expect("a built-in is submitted by the picker")
        else {
            panic!("submission")
        };
        assert_eq!(sent, text);
        assert!(rx.try_recv().is_err(), "exactly one command");
        assert_eq!(model.composer_text(), "", "{text}: no draft was typed");
        assert_eq!(
            rendered_picker(&mut model),
            closed,
            "{text}: nothing opened yet"
        );

        accept(
            &mut model,
            submission_id,
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)),
        );
        let rows = rendered_picker(&mut model);
        assert_ne!(rows, closed, "{text}: a picker opened");
        assert!(rows.join("\n").contains(marker), "{rows:?}");
    }
}

#[test]
fn file_reference_search_state_starts_a_new_worker_after_idle_shutdown() {
    let mut state = FileReferenceSearchState::default();

    assert!(state.enqueue(1, PathBuf::from("first")));
    assert!(state.running);
    assert!(!state.enqueue(2, PathBuf::from("latest")));
    assert_eq!(state.take_or_stop(), Some((2, PathBuf::from("latest"))));
    assert!(state.running);
    assert_eq!(state.take_or_stop(), None);
    assert!(!state.running);

    assert!(state.enqueue(3, PathBuf::from("next")));
    assert_eq!(state.take_or_stop(), Some((3, PathBuf::from("next"))));
}

#[test]
fn file_reference_search_worker_releases_liveness_after_panic() {
    let state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
    assert!(state.lock().unwrap().enqueue(1, PathBuf::from("first")));

    let worker_state = state.clone();
    let result = std::panic::catch_unwind(move || {
        let _worker = FileReferenceSearchWorker {
            state: worker_state,
        };
        panic!("simulated file reference scanner panic");
    });

    assert!(result.is_err());
    let mut state = state.lock().unwrap();
    assert!(!state.running);
    assert!(state.enqueue(2, PathBuf::from("replacement")));
}

#[test]
fn command_picker_help_opens_a_read_only_modal_that_hides_the_composer() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerSelect);
    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help");
    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );

    let help = rendered_picker(&mut model);
    assert!(
        help.iter().any(|row| row.contains("? for help menu")),
        "/help must open the read-only Help Modal:\n{help:?}"
    );

    model.update(UiMsg::PickerMoveNext);
    model.update(UiMsg::PickerAppend('m'));

    assert_eq!(
        rendered_picker(&mut model),
        help,
        "the Help Modal ignores navigation and query input"
    );

    model.update(UiMsg::PickerSelect);
    assert!(
        !frame_text(&mut model).contains("? for help menu"),
        "PickerSelect must close the Help Modal"
    );
}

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
        model.open_picker(PickerKind::Help);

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
        model.open_picker(kind);

        let frame = frame_text(&mut model);
        assert!(frame.contains(title), "{title}\n{frame}");
        assert!(frame.contains("Esc to close"), "{title}\n{frame}");
        assert!(!frame.contains("my draft"), "{title}\n{frame}");

        send_key(&mut model, tuirealm::event::Key::Esc);
        assert!(frame_text(&mut model).contains("my draft"), "{title}");
    }
}

#[test]
fn backspace_on_an_empty_command_query_dismisses_the_picker() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/");
    assert!(frame_text(&mut model).contains("Show available commands"));

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "");
    assert!(!frame_text(&mut model).contains("Show available commands"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn backspace_only_dismisses_the_command_picker_once_the_query_is_empty() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "abc");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/he");

    send_key(&mut model, tuirealm::event::Key::Backspace);
    send_key(&mut model, tuirealm::event::Key::Backspace);
    assert_eq!(model.composer_text(), "/ abc");
    assert!(frame_text(&mut model).contains("Show available commands"));

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "abc", "the draft comes back");
    assert!(!frame_text(&mut model).contains("Show available commands"));
}

#[test]
fn help_picker_renders_minimal_shortcuts_only() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Help));

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    let rendered = terminal
        .terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains("! for bash mode"));
    assert!(rendered.contains("/ for commands"));
    assert!(rendered.contains("@ for file paths"));
    assert!(rendered.contains("? for help menu"));
    assert!(!rendered.contains("/clear"));
    assert!(!rendered.contains("/model"));
}

#[test]
fn unknown_slash_submission_is_sent_raw() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::SubmitComposer("/unknown".to_string()));

    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "/unknown"
    ));
}

#[test]
fn command_picker_unknown_query_commits_editable_text_without_submitting() {
    let (mut model, mut rx) = sink_model();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    for ch in ['u', 'n', 'k', 'n', 'o', 'w', 'n'] {
        model.update(UiMsg::PickerAppend(ch));
    }
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "/unknown");
    assert!(
        rx.try_recv().is_err(),
        "an unmatched query is not submitted"
    );
    assert!(
        !frame_text(&mut model).contains("/help"),
        "committing must close the picker"
    );
}

#[test]
fn slash_picker_previews_the_highlighted_row_and_escape_restores_the_draft() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "/");

    send_key(&mut model, tuirealm::event::Key::Down);
    assert_eq!(model.composer_text(), "/clear ");

    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.composer_text(), "");
    assert!(
        !frame_text(&mut model).contains("Show available commands"),
        "Escape closes the picker"
    );
    assert!(rx.try_recv().is_err(), "browsing sends nothing");
}

#[test]
fn picker_builtin_runs_without_the_draft_and_the_draft_survives() {
    use crate::agent::protocol::AcceptedSubmission;
    use crate::agent::protocol::{Builtin, UiPicker};
    let (mut model, mut rx) = sink_model();
    paste_text(&mut model, "fix the parser");
    send_key(&mut model, tuirealm::event::Key::Home);

    type_text(&mut model, "/he");
    assert_eq!(model.composer_text(), "/he fix the parser");
    send_key(&mut model, tuirealm::event::Key::Enter);

    let Command::SubmitComposer {
        submission_id,
        text,
    } = rx.try_recv().unwrap()
    else {
        panic!("submission")
    };
    assert_eq!(text, "/help", "only the built-in is sent");
    assert!(rx.try_recv().is_err());
    assert_eq!(model.composer_text(), "fix the parser");

    accept(
        &mut model,
        submission_id,
        AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Help)),
    );
    assert_eq!(
        model.composer_text(),
        "fix the parser",
        "acceptance must not clear a draft the picker never sent"
    );
    send_key(&mut model, tuirealm::event::Key::Char('q'));
    assert_eq!(model.composer_text(), "fix the parser");
    assert!(frame_text(&mut model).contains("fix the parser"));
}

#[test]
fn a_failed_picker_builtin_keeps_the_draft_and_unlocks_the_composer() {
    let (mut model, mut rx) = sink_model();
    paste_text(&mut model, "keep me");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/he");
    send_key(&mut model, tuirealm::event::Key::Enter);
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("submission")
    };

    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("nope".into()),
    );

    assert_eq!(model.composer_text(), "keep me");
    type_text(&mut model, "!");
    assert_eq!(model.composer_text(), "!keep me");
}

#[test]
fn escape_restores_the_draft_with_the_cursor_at_the_start() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "foo");
    send_key(&mut model, tuirealm::event::Key::Home);
    type_text(&mut model, "/x");
    assert_eq!(model.composer_text(), "/x foo");

    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.composer_text(), "foo");
    type_text(&mut model, "Y");
    assert_eq!(model.composer_text(), "Yfoo");
}

#[test]
fn unmatched_slash_query_stays_editable_after_enter() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "/zzz");
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(model.composer_text(), "/zzz");
    type_text(&mut model, "x");
    assert_eq!(model.composer_text(), "/zzzx");
    assert!(rx.try_recv().is_err());
}

#[test]
fn slash_in_a_multiline_draft_is_ordinary_text() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "a\nb");
    type_text(&mut model, "/");
    assert_eq!(model.composer_text(), "a\nb/");
    assert!(
        !frame_text(&mut model).contains("Show available commands"),
        "no command picker opens inside multiline text"
    );
}
