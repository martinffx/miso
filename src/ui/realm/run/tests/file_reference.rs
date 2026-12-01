use super::*;

#[test]
fn selecting_file_reference_replaces_active_token_without_submitting() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let clock = FakeClock::new();
    let mut model = Runtime::<FakeTerminal>::new_test(RuntimeOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: clock.clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_working_directory: temp.path().display().to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap();

    type_text(&mut model, "@sr");
    finish_file_search(&mut model, &["src/main.rs"]);
    clock.advance(Duration::from_millis(500));
    send_key(&mut model, tuirealm::event::Key::Enter);
    // The blink restarts: shown, and a full period passes before it hides again.
    assert!(cursor_shown(&mut model));
    clock.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut model));

    assert_eq!(model.composer_text(), "@src/main.rs ");
    assert!(
        picker(&model).search_cancelled(),
        "selecting a file reference must close the Files picker"
    );
    assert!(
        model
            .app
            .query(&Id::Composer, Attribute::Focus)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_flag()
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn picker_state_changes_do_not_affect_projection_state() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Finalized));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.publish(session);
    let text = live_text(&mut model);
    let before_projection = (model.ui.borrow().live_tail().committed_line_cursor, text);

    type_text(&mut model, "/");
    send_key(&mut model, tuirealm::event::Key::Esc);

    let text = live_text(&mut model);
    assert_eq!(
        (model.ui.borrow().live_tail().committed_line_cursor, text),
        before_projection
    );
}

fn write_file(root: &Path, relative: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "content").unwrap();
}

/// A File Reference search numbered `generation` finds `files`; the next Tick takes them in.
fn deliver_file_search<T: MisoTerminal>(model: &mut Runtime<T>, generation: u64, files: &[&str]) {
    picker(model).deliver_search(
        generation,
        files
            .iter()
            .copied()
            .map(FileReference::from_path)
            .collect(),
    );
    model.forward_to_picker(&tuirealm::event::Event::Tick);
}

/// The latest File Reference search finishes with `files`.
fn finish_file_search<T: MisoTerminal>(model: &mut Runtime<T>, files: &[&str]) {
    let generation = picker(model).search_generation();
    deliver_file_search(model, generation, files);
}
