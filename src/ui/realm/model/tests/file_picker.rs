use super::*;

#[test]
fn opening_file_picker_builds_results_from_current_working_directory() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "README.md");
    write_file(temp.path(), ".hidden.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["README.md", "src/main.rs"]);

    let rows = rendered_picker(&mut model);
    let readme = rows.iter().position(|row| row.contains("README.md"));
    let main_rs = rows.iter().position(|row| row.contains("src/main.rs"));
    assert!(
        readme.is_some() && main_rs.is_some() && readme < main_rs,
        "the file picker must list ranked results in order:\n{rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains(".hidden.rs")),
        "only the finished search's results must be listed:\n{rows:?}"
    );
}

#[test]
fn opening_file_picker_shows_loading_without_scan_completion() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("scanning files")),
        "the file picker must show a loading row before the scan completes:\n{rows:?}"
    );
}

#[test]
fn selecting_loading_file_picker_row_closes_without_inserting() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    let loading = rendered_picker(&mut model);
    assert!(
        loading.iter().any(|row| row.contains("scanning files")),
        "{loading:?}"
    );
    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@");
    assert!(
        !frame_text(&mut model).contains("scanning files"),
        "selecting the loading row must close the picker without inserting"
    );
}

#[test]
fn file_reference_search_completion_populates_results() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![FileReference::from_path("src/main.rs")],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "the completed search result must be selected:\n{rows:?}"
    );
}

#[test]
fn closing_file_picker_ignores_late_search_completion() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::PickerClose);
    assert!(model.pickers.file_search().is_cancelled());
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![FileReference::from_path("src/main.rs")],
    });

    assert!(
        !frame_text(&mut model).contains("src/main.rs"),
        "a late search completion after close must not reopen the picker"
    );
}

#[test]
fn search_completion_preserves_current_file_query() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FilePickerAppend { ch: 't' });
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![
            FileReference::from_path("src/main.rs"),
            FileReference::from_path("tests/main.rs"),
        ],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the query typed before the search finished must still rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn stale_file_reference_search_generation_is_ignored() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    model.update(UiMsg::FilePickerAppend { ch: 't' });
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 0,
        files: vec![FileReference::from_path("tests/main.rs")],
    });

    let rows = rendered_picker(&mut model);
    assert!(
        !rows.iter().any(|row| row.contains("tests/main.rs")),
        "a stale generation's results must be ignored:\n{rows:?}"
    );

    // Ignoring the stale completion must leave the picker open with its
    // query intact: the current generation's results still arrive and rank.
    model.update(UiMsg::FileReferenceSearchFinished {
        generation: 1,
        files: vec![
            FileReference::from_path("src/main.rs"),
            FileReference::from_path("tests/main.rs"),
        ],
    });
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the picker must still be open with query \"t\" after a stale completion:\n{rows:?}"
    );
}

#[test]
fn bare_file_picker_query_shows_results_after_scan_completion() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs"]);

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "the only scan result must start selected:\n{rows:?}"
    );
}

#[test]
fn file_picker_query_updates_ranked_results() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    for ch in "tests main".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the query must rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn pasting_file_reference_query_updates_picker_query_and_results() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    paste_text(&mut model, "tests main");

    assert_eq!(model.composer_text(), "@tests main");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "pasting the query must rank tests/main.rs first:\n{rows:?}"
    );

    model.update(UiMsg::PickerSelect);

    assert_eq!(model.composer_text(), "@tests/main.rs ");
}

#[test]
fn file_picker_append_after_a_newline_keeps_the_draft_height_and_ranks_the_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    let one_line_height = model.measure_layout(80, 24, 0).composer_height;
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    type_text(&mut model, "t");

    assert_eq!(model.composer_store.borrow().line_count(), 2);
    assert_eq!(
        model.measure_layout(80, 24, 0).composer_height,
        one_line_height + 1
    );
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the appended query must rank tests/main.rs first:\n{rows:?}"
    );
}

#[test]
fn file_picker_backspace_keeps_the_draft_height_and_reranks_the_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
    type_text(&mut model, "t");
    let one_line_height = model.measure_layout(80, 24, 0).composer_height;
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    assert_eq!(model.composer_store.borrow().line_count(), 2);
    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_store.borrow().line_count(), 1);
    assert_eq!(
        model.measure_layout(80, 24, 0).composer_height,
        one_line_height
    );
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "the query must still rank tests/main.rs first:\n{rows:?}"
    );

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/main.rs")
        }),
        "backspacing the query must rerank src/main.rs first:\n{rows:?}"
    );
}

#[test]
fn deleting_bare_file_reference_trigger_closes_picker() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    assert!(
        rendered_picker(&mut model)
            .iter()
            .any(|row| row.contains("scanning files")),
        "the file picker must be open before Backspace closes it"
    );

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "");
    assert!(
        !frame_text(&mut model).contains("scanning files"),
        "deleting the bare @ trigger must close the picker"
    );
}

#[test]
fn deleting_newline_after_bare_file_reference_keeps_picker_open() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@");
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    assert_eq!(model.composer_text(), "@\n");

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@");
    assert!(
        rendered_picker(&mut model)
            .iter()
            .any(|row| row.contains("scanning files")),
        "the file picker must remain open after deleting only the newline"
    );
}

#[test]
fn deleting_newline_after_file_reference_query_preserves_picker_query() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/foo.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@foo");
    finish_file_search(&mut model, &["src/foo.rs"]);
    send_key_with_modifiers(
        &mut model,
        tuirealm::event::Key::Enter,
        tuirealm::event::KeyModifiers::SHIFT,
    );
    assert_eq!(model.composer_text(), "@foo\n");

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@foo");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("src/foo.rs")
        }),
        "the query must survive deleting only the newline:\n{rows:?}"
    );
}

#[test]
fn backspacing_file_reference_query_with_spaces_updates_query_without_closing() {
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "tests/main.rs");
    let mut model = model_with_cwd(temp.path());

    type_text(&mut model, "@tests main");
    finish_file_search(&mut model, &["tests/main.rs"]);

    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(model.composer_text(), "@tests mai");
    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| {
            row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)
                && row.contains("tests/main.rs")
        }),
        "backspacing a space within the query must not close the picker:\n{rows:?}"
    );
}

#[test]
fn file_picker_enter_with_no_match_closes_without_submit() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let temp = TempDir::new().unwrap();
    write_file(temp.path(), "src/main.rs");
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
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

    model.update(UiMsg::OpenPicker(PickerKind::Files));
    for ch in "zzzz".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    assert!(
        !rendered_picker(&mut model)
            .iter()
            .any(|row| row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL)),
        "no row must be selected when the query has no match"
    );

    model.update(UiMsg::PickerSelect);

    assert!(
        model.pickers.file_search().is_cancelled(),
        "PickerSelect with no match must close the Files picker"
    );
    assert!(rx.try_recv().is_err());
}
