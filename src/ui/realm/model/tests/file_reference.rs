use super::*;

#[test]
fn agent_mentions_completion_prioritizes_agents_and_disambiguates_files() {
    let mut model = model_with_cwd(std::path::Path::new("."));
    model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
    model.file_references = vec![
        FileReference::from_path("general"),
        FileReference::from_path("general.rs"),
    ];
    let items = model.file_picker_items("gen");
    assert_eq!(items[0].agent_badge, Some(("general".into(), None)));
    assert!(items[1..].iter().all(|item| item.agent_badge.is_none()));
    assert_eq!(
        items
            .iter()
            .map(|item| (item.value.as_str(), item.description.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("general", "agent"),
            ("./general", "file"),
            ("general.rs", "file")
        ]
    );
    let forced = model.file_picker_items("./general");
    assert!(forced.iter().all(|item| item.description == "file"));
    assert!(forced.iter().any(|item| item.value == "./general"));
}

#[test]
fn typed_and_pasted_agent_mentions_submit_the_same_unnormalized_text() {
    for paste in [false, true] {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            agent: AgentStore::detached().with_sink(tx),
            clock: system_clock(),
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata::default(),
        })
        .unwrap();
        let catalog = Arc::new(crate::agent::definitions::AgentCatalog::default());
        model.set_agent_catalog(catalog.clone());
        let text = "Ask @general about @./general";
        if paste {
            paste_text(&mut model, text);
        } else {
            type_text(&mut model, text);
        }
        model.close_picker();
        send_key(&mut model, tuirealm::event::Key::Enter);
        let Command::SubmitComposer {
            text: submitted, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("expected parent submission")
        };
        assert_eq!(submitted, text);
        let references = crate::agent::file_reference::parse_file_references_with_catalog(
            &submitted,
            Some(&catalog),
        );
        assert!(
            matches!(references.as_slice(), [crate::agent::file_reference::ParsedFileReference::Reference(reference)] if reference.token == "@./general")
        );
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn typed_and_pasted_agent_mentions_select_without_launching() {
    for paste in [false, true] {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            agent: AgentStore::detached().with_sink(tx),
            clock: system_clock(),
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata::default(),
        })
        .unwrap();
        model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
        type_text(&mut model, "@");
        if paste {
            paste_text(&mut model, "gen");
        } else {
            type_text(&mut model, "gen");
        }
        finish_file_search(&mut model, &["general"]);
        model.update(UiMsg::PickerSelect);
        assert_eq!(model.composer_text(), "@general ");
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn selecting_file_reference_replaces_active_token_without_submitting() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let clock = FakeClock::new();
    let mut model = Model::<FakeTerminal>::new_test(ModelOpts {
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
    model.update(UiMsg::PickerSelect);
    // The blink restarts: shown, and a full period passes before it hides again.
    assert!(cursor_shown(&mut model));
    clock.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut model));

    assert_eq!(model.composer_text(), "@src/main.rs ");
    assert_eq!(
        model
            .active_file_reference_search_generation
            .load(Ordering::Acquire),
        0,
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
fn selecting_file_reference_replaces_complete_multi_word_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "open @tests main");
    finish_file_search(&mut model, &["tests/main.rs"]);
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "open @tests/main.rs ");
}

#[test]
fn selecting_file_reference_quotes_whitespace_paths() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "path with space.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@path");
    finish_file_search(&mut model, &["path with space.rs"]);
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@\"path with space.rs\" ");
}

#[test]
fn closing_file_reference_picker_without_selection_leaves_query_unchanged() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@zzzz");
    assert!(
        !rendered_picker(&mut model)
            .iter()
            .any(|row| row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)),
        "no row must be selected when the query has no match"
    );
    model.update(UiMsg::PickerClose);

    assert_eq!(model.composer_text(), "@zzzz");
}

#[test]
fn closing_picker_clears_picker_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    assert!(
        frame_text(&mut model).contains("/help"),
        "the Commands picker must be showing before it is closed"
    );

    model.update(UiMsg::PickerClose);

    assert!(
        !frame_text(&mut model).contains("/help"),
        "PickerClose must clear the picker"
    );
}

#[test]
fn picker_state_changes_do_not_affect_projection_state() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Finalized));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.publish(session);
    let before_projection = (
        model.stream.borrow().committed_line_cursor(),
        live_text(&model),
    );

    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.update(UiMsg::PickerClose);

    assert_eq!(
        (
            model.stream.borrow().committed_line_cursor(),
            live_text(&model)
        ),
        before_projection
    );
}
