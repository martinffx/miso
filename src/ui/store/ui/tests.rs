use super::*;

#[test]
fn size_is_the_fallback_until_resized() {
    let store = UiStore::default();
    assert_eq!(store.select(terminal_size), FALLBACK_TERMINAL_SIZE);
}

#[test]
fn resized_replaces_the_size() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::Resized(120, 40));
    assert_eq!(store.select(terminal_size), (120, 40));
    store.dispatch(UiAction::Resized(30, 10));
    assert_eq!(store.select(terminal_size), (30, 10));
}

#[test]
fn the_checklist_toggles_and_collapses() {
    let mut store = UiStore::default();
    assert!(!store.select(checklist_expanded));
    store.dispatch(UiAction::ToggleChecklist);
    assert!(store.select(checklist_expanded));
    store.dispatch(UiAction::Resized(10, 10));
    assert!(store.select(checklist_expanded));
    store.dispatch(UiAction::CollapseChecklist);
    assert!(!store.select(checklist_expanded));
    store.dispatch(UiAction::CollapseChecklist);
    store.dispatch(UiAction::ToggleChecklist);
    store.dispatch(UiAction::ToggleChecklist);
    assert!(!store.select(checklist_expanded));
}

#[test]
fn verbosity_is_quiet_until_toggled_and_toggles_back() {
    let mut store = UiStore::default();
    assert_eq!(store.select(verbosity), Verbosity::Quiet);
    store.dispatch(UiAction::ToggleVerbosity);
    assert_eq!(store.select(verbosity), Verbosity::Verbose);
    store.dispatch(UiAction::Resized(10, 10));
    assert_eq!(store.select(verbosity), Verbosity::Verbose);
    store.dispatch(UiAction::ToggleVerbosity);
    assert_eq!(store.select(verbosity), Verbosity::Quiet);
}

#[test]
fn phase_and_git_replace_what_was_there() {
    let mut store = UiStore::default();
    assert_eq!(store.select(phase), 0);
    store.dispatch(UiAction::Phase {
        phase: 3,
        now: chrono::DateTime::UNIX_EPOCH,
    });
    store.dispatch(UiAction::Resized(10, 10));
    assert_eq!(store.select(phase), 3);
    store.dispatch(UiAction::Git(GitSnapshot::NoBranch));
    assert_eq!(
        store.select(|ui| ui.git.clone()),
        Some(GitSnapshot::NoBranch)
    );
}

#[test]
fn phase_sets_the_frames_wall_clock_time() {
    let mut store = UiStore::default();
    assert_eq!(store.select(|ui| ui.now), chrono::DateTime::UNIX_EPOCH);
    let at = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    store.dispatch(UiAction::Phase { phase: 1, now: at });
    assert_eq!(store.select(|ui| ui.now), at);
}

#[test]
fn spinner_verbs_are_off_until_the_startup_config_says_otherwise() {
    let mut store = UiStore::default();
    assert_eq!(
        store.select(|ui| ui.spinner_verbs.clone()),
        SpinnerVerbs::Off
    );
    store.dispatch(UiAction::SpinnerVerbs(SpinnerVerbs::Default));
    assert_eq!(
        store.select(|ui| ui.spinner_verbs.clone()),
        SpinnerVerbs::Default
    );
}

#[test]
fn exit_is_armed_until_disarmed_while_the_draft_is_the_one_it_was_armed_on() {
    let mut store = UiStore::default();
    let now = Instant::now();
    let draft: Arc<str> = Arc::from("");
    assert!(!store.select(|ui| exit_armed(ui, now, &draft)));
    store.dispatch(UiAction::ArmExit {
        at: now,
        draft: draft.clone(),
    });
    assert!(store.select(|ui| exit_armed(ui, now, &draft)));
    store.dispatch(UiAction::DisarmExit);
    assert!(!store.select(|ui| exit_armed(ui, now, &draft)));
}

#[test]
fn exit_is_disarmed_after_any_draft_change() {
    let mut store = UiStore::default();
    let now = Instant::now();
    let armed_on: Arc<str> = Arc::from("");
    store.dispatch(UiAction::ArmExit {
        at: now,
        draft: armed_on.clone(),
    });

    let same_text_replaced: Arc<str> = Arc::from("");
    assert!(store.select(|ui| exit_armed(ui, now, &armed_on)));
    assert!(
        !store.select(|ui| exit_armed(ui, now, &same_text_replaced)),
        "a replaced draft is a changed draft, even with equal text"
    );
}

#[test]
fn quit_is_off_until_asked_then_stays_on_until_withdrawn() {
    let mut store = UiStore::default();
    assert!(!store.select(quit));
    store.dispatch(UiAction::Resized(10, 10));
    assert!(!store.select(quit));
    store.dispatch(UiAction::Quit(true));
    store.dispatch(UiAction::Phase {
        phase: 1,
        now: chrono::DateTime::UNIX_EPOCH,
    });
    assert!(store.select(quit));
    store.dispatch(UiAction::Quit(false));
    assert!(!store.select(quit));
}

#[test]
fn theme_defaults_then_is_replaced() {
    let mut store = UiStore::default();
    assert_eq!(store.select(|ui| ui.theme.name), "default");
    assert_eq!(store.select(theme), theme::resolve("default"));
    store.dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
    store.dispatch(UiAction::Resized(10, 10));
    assert_eq!(store.select(|ui| ui.theme.name), "dracula");
    assert_eq!(store.select(theme), theme::resolve("dracula"));
}

#[test]
fn hiding_toggles_inspecting_replaces_and_a_new_session_forgets_both() {
    let mut store = UiStore::default();
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    store.dispatch(UiAction::ToggleChildHidden(first));
    store.dispatch(UiAction::ToggleChildHidden(second));
    store.dispatch(UiAction::ToggleChildHidden(first));
    let hidden = store.select(hidden_children);
    assert!(hidden.contains(&second) && !hidden.contains(&first));

    assert_eq!(store.select(inspected), None);
    store.dispatch(UiAction::Inspect(Some(first)));
    store.dispatch(UiAction::Inspect(Some(second)));
    assert_eq!(store.select(inspected), Some(second));

    store.dispatch(UiAction::ForgetChildren);
    assert!(store.select(hidden_children).is_empty());
    assert_eq!(store.select(inspected), None);
}

#[test]
fn a_top_zeroes_the_pages_before_it_and_a_page_needs_an_expanded_checklist() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::PageChecklist { down: true });
    assert_eq!(store.select(checklist_scroll), ChecklistScroll::default());
    store.dispatch(UiAction::ToggleChecklist);
    store.dispatch(UiAction::PageChecklist { down: true });
    store.dispatch(UiAction::PageChecklist { down: true });
    store.dispatch(UiAction::PageChecklist { down: false });
    assert_eq!(
        store.select(checklist_scroll),
        ChecklistScroll { tops: 1, pages: 1 }
    );
    store.dispatch(UiAction::CollapseChecklist);
    store.dispatch(UiAction::ToggleChecklist);
    store.dispatch(UiAction::PageChecklist { down: true });
    assert_eq!(
        store.select(checklist_scroll),
        ChecklistScroll { tops: 3, pages: 1 }
    );
}

#[test]
fn config_counts_an_opening_from_closed_and_a_reopen_while_open_only_refreshes() {
    let mut store = UiStore::default();
    assert_eq!(store.select(config_opening), (0, None));
    store.dispatch(UiAction::OpenConfig(Vec::new()));
    store.dispatch(UiAction::OpenConfig(Vec::new()));
    assert_eq!(store.select(config_opening), (1, Some(Vec::new())));
    assert!(store.select(config_open));
    store.dispatch(UiAction::CloseConfig);
    assert!(!store.select(config_open));
    store.dispatch(UiAction::OpenConfig(Vec::new()));
    assert_eq!(store.select(config_opening).0, 2);
}

#[test]
fn permissions_counts_an_opening_from_closed() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::OpenPermissions);
    store.dispatch(UiAction::OpenPermissions);
    assert!(store.select(permissions_open));
    assert_eq!(store.select(permissions_opens), 1);
    store.dispatch(UiAction::ClosePermissions);
    assert!(!store.select(permissions_open));
    store.dispatch(UiAction::OpenPermissions);
    assert_eq!(store.select(permissions_opens), 2);
}
