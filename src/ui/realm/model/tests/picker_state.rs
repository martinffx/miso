use super::*;
use crate::ui::realm::slash::model_catalog;

#[test]
fn startup_selection_metadata_is_stored_in_ui_model_state() {
    let model = Model::<RealmTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENROUTER_PROVIDER.to_string(),
            current_model: "moonshotai/kimi-k2.6".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    assert_eq!(
        model.selection_metadata.provider_profile,
        crate::config::OPENROUTER_PROVIDER
    );
    assert_eq!(
        model.selection_metadata.current_model,
        "moonshotai/kimi-k2.6"
    );
}

#[test]
fn picker_marks_exactly_one_current_entry_for_the_default_model_of_each_provider() {
    use crate::config::{Config, ModelId, ProviderKind};

    let openrouter = ModelId::from_legacy(ProviderKind::OpenRouter, "moonshotai/kimi-k2.6");
    for (configured, expected) in [
        (Config::default().model, "openai/gpt-6.1-sol"),
        (openrouter, "moonshotai/kimi-k2.6"),
    ] {
        let current = StartupSelectionMetadata::picker_model_name(&configured);
        assert_eq!(current, expected);

        let catalog = model_catalog(&configured.provider().to_string(), &current);
        let marked: Vec<_> = catalog.iter().filter(|item| item.current).collect();
        assert_eq!(marked.len(), 1, "exactly one Current entry for {current}");
        assert_eq!(marked[0].label, expected);
    }

    // The OpenAI default is a real catalog entry, not an appended custom one.
    let default = Config::default().model;
    let provider = default.provider().to_string();
    assert_eq!(
        model_catalog(
            &provider,
            &StartupSelectionMetadata::picker_model_name(&default)
        )
        .len(),
        model_catalog(&provider, "").len(),
    );
}

#[test]
fn model_catalog_includes_the_current_configured_model() {
    let mut model = Model::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Models));

    let frame = frame_text(&mut model);
    assert!(
        frame.contains("custom/model - Current session model [current]"),
        "the current model must appear in the picker, marked current:\n{frame}"
    );
}

#[test]
fn opening_command_picker_updates_model_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    // "/help" is a permanent builtin command, always present in the Commands
    // picker's catalog.
    assert!(frame_text(&mut model).contains("/help"));
}

#[test]
fn opening_help_picker_updates_model_state_and_redraws() {
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    model.update(UiMsg::OpenPicker(PickerKind::Help));

    // The Help picker's render path shows its fixed hint lines instead of a
    // catalog (see `render_picker_inline`'s `PickerKind::Help` special case).
    assert!(frame_text(&mut model).contains("? for help menu"));
}
