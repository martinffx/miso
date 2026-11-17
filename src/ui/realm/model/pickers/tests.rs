use super::*;

fn pickers() -> Pickers {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    Pickers::new(false, tx)
}

fn open_with(pickers: &mut Pickers, kind: PickerKind, draft: &str) -> PickerEffect {
    let agents = AgentViews::default();
    let metadata = StartupSelectionMetadata::default();
    pickers.open(
        kind,
        OpenSources {
            agents: &agents,
            metadata: &metadata,
            provider: None,
            model: "gpt-5.5".to_string(),
            mode: "code".to_string(),
            theme: "default",
            draft: draft.to_string(),
        },
    )
}

fn open(pickers: &mut Pickers, kind: PickerKind) -> PickerEffect {
    open_with(pickers, kind, "")
}

fn rows(pickers: &Pickers) -> Vec<String> {
    pickers
        .shown()
        .unwrap()
        .state()
        .visible_items()
        .iter()
        .map(|item| item.value.clone())
        .collect()
}

fn type_str(pickers: &mut Pickers, text: &str) {
    for ch in text.chars() {
        pickers.input(PickerInput::Append(ch));
    }
}

#[test]
fn agent_mentions_completion_prioritizes_agents_and_disambiguates_files() {
    let mut pickers = pickers();
    pickers.set_agent_catalog(Arc::new(AgentCatalog::default()));
    pickers.file_references = vec![
        FileReference::from_path("general"),
        FileReference::from_path("general.rs"),
    ];
    let items = pickers.file_items("gen");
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
    let forced = pickers.file_items("./general");
    assert!(forced.iter().all(|item| item.description == "file"));
    assert!(forced.iter().any(|item| item.value == "./general"));
}

#[test]
fn opening_the_provider_picker_kind_opens_nothing() {
    let mut pickers = pickers();
    assert_eq!(
        open(&mut pickers, PickerKind::Providers),
        PickerEffect::None
    );
    assert!(!pickers.is_open());
}

#[test]
fn agents_without_children_open_nothing() {
    let mut pickers = pickers();
    assert_eq!(open(&mut pickers, PickerKind::Agents), PickerEffect::None);
    assert!(!pickers.is_open());
}

#[test]
fn a_modal_reports_itself_and_a_composer_picker_does_not() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Themes);
    assert!(pickers.shown().unwrap().modal());
    open(&mut pickers, PickerKind::Files);
    assert!(!pickers.shown().unwrap().modal());
}

#[test]
fn help_keys_dismiss_only_on_q_or_question_mark() {
    for ch in ['q', '?'] {
        let mut pickers = pickers();
        open(&mut pickers, PickerKind::Help);
        assert_eq!(
            pickers.input(PickerInput::Append(ch)),
            PickerEffect::Close { restore: None }
        );
        assert!(!pickers.is_open());
    }
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Help);
    assert_eq!(pickers.input(PickerInput::Append('x')), PickerEffect::None);
    assert_eq!(pickers.input(PickerInput::Backspace), PickerEffect::None);
    assert_eq!(pickers.input(PickerInput::Next), PickerEffect::None);
    assert!(pickers.is_open());
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::Close { restore: None }
    );
}

fn agents_picker(id: uuid::Uuid) -> Pickers {
    let pickers = pickers();
    *pickers.active.borrow_mut() = Some(ActivePicker::Modal(PickerState::new(
        PickerKind::Agents,
        vec![PickerItem::new(id.to_string(), "worker", "running")],
    )));
    pickers
}

#[test]
fn space_in_the_agents_picker_toggles_the_selected_agent() {
    let id = uuid::Uuid::new_v4();
    let mut pickers = agents_picker(id);
    assert_eq!(
        pickers.input(PickerInput::Append(' ')),
        PickerEffect::ToggleAgent(id)
    );
    assert_eq!(pickers.query(), "");
}

#[test]
fn enter_in_the_agents_picker_inspects_the_selected_agent() {
    let id = uuid::Uuid::new_v4();
    let mut pickers = agents_picker(id);
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::Inspect(id)
    );
    assert!(pickers.is_open(), "the Model closes it before inspecting");
}

#[test]
fn refresh_agents_replaces_rows_only_while_the_agents_picker_is_open() {
    let id = uuid::Uuid::new_v4();
    let mut pickers = agents_picker(id);
    pickers.refresh_agents(|| vec![PickerItem::new("other", "other", "")]);
    assert_eq!(rows(&pickers), vec!["other"]);

    open(&mut pickers, PickerKind::Themes);
    let before = rows(&pickers);
    pickers.refresh_agents(|| panic!("rows are read only for the Agents picker"));
    assert_eq!(rows(&pickers), before);
}

#[test]
fn files_query_is_replayed_onto_each_rebuilt_list() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Files);
    pickers.search_finished(
        pickers.file_search.generation(),
        vec![
            FileReference::from_path("src/main.rs"),
            FileReference::from_path("README.md"),
        ],
    );
    type_str(&mut pickers, "main");
    assert_eq!(pickers.query(), "main");
    assert_eq!(rows(&pickers), vec!["src/main.rs"]);

    pickers.input(PickerInput::Backspace);
    assert_eq!(pickers.query(), "mai");
    pickers.input(PickerInput::Paste("n.r".to_string()));
    assert_eq!(pickers.query(), "main.r");
    assert_eq!(pickers.input(PickerInput::Append('s')), PickerEffect::None);
    assert_eq!(rows(&pickers), vec!["src/main.rs"]);
}

#[test]
fn a_search_result_rebuilds_the_open_files_rows_with_the_typed_query() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Files);
    type_str(&mut pickers, "read");
    pickers.search_finished(
        pickers.file_search.generation(),
        vec![
            FileReference::from_path("README.md"),
            FileReference::from_path("src/main.rs"),
        ],
    );
    assert_eq!(pickers.query(), "read");
    assert_eq!(rows(&pickers), vec!["README.md"]);
}

#[test]
fn a_superseded_or_late_search_result_is_dropped() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Files);
    let stale = pickers.file_search.generation();
    open(&mut pickers, PickerKind::Files);
    pickers.search_finished(stale, vec![FileReference::from_path("old.rs")]);
    assert!(pickers.file_references.is_empty());

    let current = pickers.file_search.generation();
    pickers.input(PickerInput::Close);
    assert!(pickers.file_search.is_cancelled());
    pickers.search_finished(current, vec![FileReference::from_path("late.rs")]);
    assert!(pickers.file_references.is_empty());
}

#[test]
fn enter_in_the_files_picker_inserts_the_row_or_closes_on_the_loading_row() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Files);
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::Close { restore: None },
        "the scanning row has no value"
    );

    open(&mut pickers, PickerKind::Files);
    pickers.search_finished(
        pickers.file_search.generation(),
        vec![FileReference::from_path("src/main.rs")],
    );
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::InsertReference("src/main.rs".to_string())
    );
}

#[test]
fn enter_in_a_catalog_picker_names_the_selection() {
    for (kind, expected) in [
        (
            PickerKind::Themes,
            PickerEffect::ApplyTheme as fn(String) -> _,
        ),
        (PickerKind::Modes, PickerEffect::SetMode),
    ] {
        let mut pickers = pickers();
        open(&mut pickers, kind);
        let value = pickers.selected_item().unwrap().value;
        assert_eq!(pickers.input(PickerInput::Select), expected(value));
    }

    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Models);
    let model = pickers
        .selected_item()
        .unwrap()
        .value
        .parse::<ModelId>()
        .unwrap();
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::SetModel(model)
    );
}

fn provider_entries(openrouter: CredentialStatus) -> Vec<ProviderEntry> {
    vec![
        ProviderEntry {
            provider: ProviderKind::OpenAi,
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderEntry {
            provider: ProviderKind::OpenRouter,
            status: openrouter,
            current: false,
        },
    ]
}

fn open_providers(pickers: &mut Pickers, openrouter: CredentialStatus) {
    pickers.open_providers(provider_entries(openrouter));
}

/// Enter on the highlighted provider, then the Model's answer to `ChooseModels`: the Session's
/// model, read at that moment, is `current` when it belongs to the provider.
fn choose_models(pickers: &mut Pickers, current: (ProviderKind, &str)) {
    let PickerEffect::ChooseModels(provider) = pickers.input(PickerInput::Select) else {
        panic!("Enter on a provider with a credential asks for its models");
    };
    let model = if provider == current.0 { current.1 } else { "" };
    pickers.open_models(provider, model);
}

#[test]
fn opening_the_provider_chain_shows_a_modal_of_providers() {
    let mut pickers = pickers();
    open_providers(&mut pickers, CredentialStatus::Available);
    let shown = pickers.shown().unwrap();
    assert_eq!(shown.state().kind(), PickerKind::Providers);
    assert!(shown.modal());
    assert_eq!(rows(&pickers), vec!["openai", "openrouter"]);
    assert_eq!(pickers.route()(), PickerRoute::Open);
}

#[test]
fn enter_on_a_provider_with_a_credential_asks_the_model_for_its_models() {
    let mut pickers = pickers();
    open_providers(&mut pickers, CredentialStatus::Available);
    pickers.input(PickerInput::Next);
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::ChooseModels(ProviderKind::OpenRouter)
    );
    assert_eq!(
        pickers.shown().unwrap().state().kind(),
        PickerKind::Providers,
        "the chain moves on only when the Model opens the models"
    );
    pickers.open_models(ProviderKind::OpenRouter, "");
    let shown = pickers.shown().unwrap();
    assert_eq!(shown.state().kind(), PickerKind::Models);
    assert!(shown.modal());
}

#[test]
fn the_current_model_is_marked_only_in_its_own_providers_catalog() {
    let mut pickers = pickers();
    open_providers(&mut pickers, CredentialStatus::Available);
    // OpenAi is the current provider: its catalog marks gpt-5.5.
    choose_models(&mut pickers, (ProviderKind::OpenAi, "gpt-5.5"));
    let marked = |pickers: &Pickers| {
        pickers
            .shown()
            .unwrap()
            .state()
            .visible_items()
            .iter()
            .any(|item| item.current)
    };
    assert!(marked(&pickers));

    let mut other = self::pickers();
    open_providers(&mut other, CredentialStatus::Available);
    other.input(PickerInput::Next);
    choose_models(&mut other, (ProviderKind::OpenAi, "gpt-5.5"));
    assert!(!marked(&other));
}

#[test]
fn enter_on_a_model_in_the_chain_sets_it_and_keeps_the_picker_for_the_model_to_close() {
    let mut pickers = pickers();
    open_providers(&mut pickers, CredentialStatus::Available);
    choose_models(&mut pickers, (ProviderKind::OpenAi, "gpt-5.5"));
    let model = pickers
        .selected_item()
        .unwrap()
        .value
        .parse::<ModelId>()
        .unwrap();
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::SetModel(model)
    );
    assert!(pickers.is_open());
}

#[test]
fn enter_on_a_provider_without_a_credential_reports_it_and_ends_the_chain() {
    let mut pickers = pickers();
    open_providers(
        &mut pickers,
        CredentialStatus::Missing {
            hint: "set OPENROUTER_API_KEY".to_string(),
        },
    );
    pickers.input(PickerInput::Next);
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::CredentialMissing(
            "openrouter has no credential: set OPENROUTER_API_KEY".to_string()
        )
    );
    assert!(!pickers.is_open());
    assert_eq!(pickers.route()(), PickerRoute::Closed);
}

#[test]
fn escape_in_the_chain_closes_it() {
    let mut pickers = pickers();
    open_providers(&mut pickers, CredentialStatus::Available);
    choose_models(&mut pickers, (ProviderKind::OpenAi, "gpt-5.5"));
    assert_eq!(
        pickers.input(PickerInput::Close),
        PickerEffect::Close { restore: None }
    );
    assert!(!pickers.is_open());
}

#[test]
fn the_route_follows_the_open_picker() {
    let mut pickers = pickers();
    let route = pickers.route();
    assert_eq!(route(), PickerRoute::Closed);
    open(&mut pickers, PickerKind::Themes);
    assert_eq!(route(), PickerRoute::Open);
    pickers.input(PickerInput::Close);
    open(&mut pickers, PickerKind::Files);
    assert_eq!(route(), PickerRoute::Files);
    pickers.input(PickerInput::Close);
    assert_eq!(route(), PickerRoute::Closed);
}

#[test]
fn the_command_picker_previews_into_the_composer_and_restores_the_draft() {
    let mut pickers = pickers();
    assert_eq!(
        open_with(&mut pickers, PickerKind::Commands, "hello"),
        PickerEffect::Preview(Preview {
            text: "/ hello".to_string(),
            cursor: 2
        })
    );
    assert_eq!(
        pickers.shown().unwrap().state().kind(),
        PickerKind::Commands
    );
    assert_eq!(
        pickers.input(PickerInput::Append('x')),
        PickerEffect::Preview(Preview {
            text: "/x hello".to_string(),
            cursor: 3
        })
    );
    pickers.input(PickerInput::Backspace);
    assert_eq!(
        pickers.input(PickerInput::Backspace),
        PickerEffect::Close {
            restore: Some("hello".to_string())
        },
        "backspacing past the slash cancels"
    );
    assert!(!pickers.is_open());
}

#[test]
fn enter_in_the_command_picker_runs_a_builtin_and_inserts_anything_else() {
    let mut pickers = pickers();
    open_with(&mut pickers, PickerKind::Commands, "draft");
    let builtin = pickers.selected_item().unwrap().value;
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::RunBuiltin {
            text: format!("/{builtin}"),
            draft: "draft".to_string()
        }
    );
    assert!(!pickers.is_open(), "the draft is consumed with the picker");

    open_with(&mut pickers, PickerKind::Commands, "");
    type_str(&mut pickers, "zzzz-no-such-command");
    assert_eq!(
        pickers.input(PickerInput::Select),
        PickerEffect::Insert {
            text: "/zzzz-no-such-command".to_string(),
            cursor: 21
        }
    );
}

#[test]
fn closing_a_modal_restores_no_draft() {
    let mut pickers = pickers();
    open_with(&mut pickers, PickerKind::Themes, "draft");
    assert_eq!(
        pickers.input(PickerInput::Close),
        PickerEffect::Close { restore: None }
    );
    assert_eq!(
        pickers.input(PickerInput::Close),
        PickerEffect::Close { restore: None },
        "closing with nothing open is still a close"
    );
}

#[test]
fn the_footer_takes_a_fixed_body_for_help_and_the_visible_rows_otherwise() {
    let mut pickers = pickers();
    open(&mut pickers, PickerKind::Help);
    assert_eq!(pickers.shown().unwrap().footer().body_rows, 3);
    open(&mut pickers, PickerKind::Themes);
    let footer = pickers.shown().unwrap().footer();
    assert!(footer.modal);
    assert_eq!(usize::from(footer.body_rows), rows(&pickers).len());
}
