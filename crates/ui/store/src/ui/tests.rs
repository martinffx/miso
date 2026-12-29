use super::*;
use miso_core::config::ThemeName;

#[test]
fn the_footer_and_transcript_take_selection_from_each_other() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Selection)));
    store.dispatch(UiAction::FooterSelected(true));
    store.dispatch(UiAction::TranscriptMode(None));
    assert!(store.select(footer_selected));
    assert_eq!(store.select(transcript_mode), None);

    store.dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Find)));
    store.dispatch(UiAction::FooterSelected(false));
    assert!(!store.select(footer_selected));
    assert_eq!(store.select(transcript_mode), Some(TranscriptMode::Find));
}

#[test]
fn copying_from_the_footer_preserves_transcript_keyboard_modes() {
    let mut store = UiStore::default();
    for mode in [TranscriptMode::Find, TranscriptMode::Select] {
        store.dispatch(UiAction::TranscriptMode(Some(mode)));
        store.dispatch(UiAction::FooterSelected(true));
        assert!(store.select(footer_selected));
        assert_eq!(store.select(transcript_mode), Some(mode));
        store.dispatch(UiAction::FooterSelected(false));
        assert_eq!(store.select(transcript_mode), Some(mode));
        assert!(!store.select(footer_selected));
    }
}

#[test]
fn a_change_of_size_or_viewed_agent_ends_the_footer_selection() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::Resized(120, 40));
    store.dispatch(UiAction::FooterSelected(true));
    store.dispatch(UiAction::Resized(120, 40));
    assert!(store.select(footer_selected));
    store.dispatch(UiAction::Resized(80, 40));
    assert!(!store.select(footer_selected));
    store.dispatch(UiAction::FooterSelected(true));
    store.dispatch(UiAction::Inspect(Some(Uuid::new_v4())));
    assert!(!store.select(footer_selected));
}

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
fn fullscreen_toggles_between_the_launch_level_and_its_neighbour() {
    use Verbosity::{Normal, Quiet, Verbose};

    let mut store = UiStore::default();
    store.dispatch(UiAction::DisplayMode(DisplayMode::Fullscreen));
    assert_eq!(store.select(verbosity), Normal);
    for (start, next) in [(Normal, Verbose), (Verbose, Normal), (Quiet, Normal)] {
        store.dispatch(UiAction::Verbosity(start));
        assert_eq!(store.select(verbosity), start);
        store.dispatch(UiAction::ToggleVerbosity);
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(verbosity), next);
        store.dispatch(UiAction::ToggleVerbosity);
        assert_eq!(store.select(verbosity), start);
        store.dispatch(UiAction::ToggleVerbosity);
        assert_eq!(store.select(verbosity), next);
    }
}

#[test]
fn scrollback_toggles_from_the_level_it_draws() {
    use Verbosity::{Normal, Quiet, Verbose};

    let mut store = UiStore::default();
    store.dispatch(UiAction::DisplayMode(DisplayMode::Scrollback));
    for (start, drawn, next) in [
        (Quiet, Normal, Verbose),
        (Normal, Normal, Verbose),
        (Verbose, Verbose, Normal),
    ] {
        store.dispatch(UiAction::Verbosity(start));
        assert_eq!(store.select(verbosity), drawn);
        store.dispatch(UiAction::ToggleVerbosity);
        assert_eq!(store.select(verbosity), next);
        store.dispatch(UiAction::ToggleVerbosity);
        assert_eq!(store.select(verbosity), drawn);
    }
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
    assert_eq!(store.select(|ui| ui.theme.as_str()), "default");
    assert_eq!(store.select(active_theme), ThemeName::Default);
    store.dispatch(UiAction::Theme(ThemeName::Dracula));
    store.dispatch(UiAction::Resized(10, 10));
    assert_eq!(store.select(|ui| ui.theme.as_str()), "dracula");
    assert_eq!(store.select(active_theme), ThemeName::Dracula);
}

#[test]
fn inspecting_replaces_and_a_new_session_forgets_it() {
    let mut store = UiStore::default();
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());

    assert_eq!(store.select(inspected), None);
    store.dispatch(UiAction::Inspect(Some(first)));
    store.dispatch(UiAction::Inspect(Some(second)));
    assert_eq!(store.select(inspected), Some(second));

    store.dispatch(UiAction::ForgetChildren);
    assert_eq!(store.select(inspected), None);
}

#[test]
fn the_agent_list_asks_for_the_keys_and_gives_them_back_and_a_new_session_drops_the_ask() {
    let mut store = UiStore::default();
    assert_eq!(store.select(list_cursor), None);

    store.dispatch(UiAction::FocusList);
    assert_eq!(store.select(list_cursor), Some(ListCursor::Main));
    store.dispatch(UiAction::BlurList);
    assert_eq!(store.select(list_cursor), None);

    store.dispatch(UiAction::FocusList);
    store.dispatch(UiAction::ForgetChildren);
    assert_eq!(store.select(list_cursor), None);
}

#[test]
fn the_list_cursor_starts_on_the_viewed_agent_and_moves_without_viewing() {
    let mut store = UiStore::default();
    let (viewed, other) = (Uuid::new_v4(), ListCursor::Child(Uuid::new_v4()));
    store.dispatch(UiAction::Inspect(Some(viewed)));
    store.dispatch(UiAction::MoveListCursor(other));
    assert_eq!(store.select(list_cursor), None, "no cursor without focus");

    store.dispatch(UiAction::FocusList);
    assert_eq!(store.select(list_cursor), Some(ListCursor::Child(viewed)));
    store.dispatch(UiAction::MoveListCursor(other));
    assert_eq!(store.select(list_cursor), Some(other));
    assert_eq!(store.select(inspected), Some(viewed));
}

#[test]
fn config_counts_an_opening_from_closed_and_a_reopen_while_open_only_refreshes() {
    let mut store = UiStore::default();
    assert_eq!(store.select(config_opening), (0, ConfigTab::General, None));
    store.dispatch(UiAction::OpenConfig(Vec::new(), None));
    store.dispatch(UiAction::OpenConfig(Vec::new(), None));
    assert_eq!(
        store.select(config_opening),
        (1, ConfigTab::General, Some(Vec::new()))
    );
    assert!(store.select(config_open));
    store.dispatch(UiAction::CloseConfig);
    assert!(!store.select(config_open));
    store.dispatch(UiAction::OpenConfig(Vec::new(), None));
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

#[test]
fn keymap_is_the_default_until_one_is_dispatched() {
    let mut store = UiStore::default();
    assert_eq!(*store.select(keymap), miso_core::keymap::Keymap::default());
    let table: toml::Table = r#"leader = "ctrl+y""#.parse().unwrap();
    let custom = Arc::new(miso_core::keymap::Keymap::parse(Some(&table)).unwrap());
    store.dispatch(UiAction::Keymap(custom.clone()));
    assert_eq!(store.select(keymap), custom);
    assert_ne!(*store.select(keymap), miso_core::keymap::Keymap::default());
}

fn chord(text: &str) -> Chord {
    text.parse().unwrap()
}

#[test]
fn key_pending_appends_chords_and_clear_pending_forgets_them() {
    let mut store = UiStore::default();
    assert_eq!(store.select(pending), None);

    store.dispatch(UiAction::KeyPending(chord("ctrl+x")));
    store.dispatch(UiAction::Resized(10, 10));
    assert_eq!(
        store.select(pending).map(|p| p.chords().to_vec()),
        Some(vec![chord("ctrl+x")])
    );

    store.dispatch(UiAction::KeyPending(chord("t")));
    assert_eq!(
        store.select(pending).map(|p| p.chords().to_vec()),
        Some(vec![chord("ctrl+x"), chord("t")])
    );

    store.dispatch(UiAction::ClearPending);
    assert_eq!(store.select(pending), None);
    store.dispatch(UiAction::KeyPending(chord("a")));
    assert_eq!(
        store.select(pending).map(|p| p.chords().to_vec()),
        Some(vec![chord("a")])
    );
}

fn keymap_with(entries: &[(&str, &str)]) -> Arc<Keymap> {
    let table: toml::Table = entries
        .iter()
        .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
        .collect();
    Arc::new(Keymap::parse(Some(&table)).unwrap())
}

#[test]
fn key_hints_follow_the_keymap_and_are_none_when_unbound() {
    let mut store = UiStore::default();
    let hints = store.select(key_hints);
    assert_eq!(hints.exit.as_deref(), Some("ctrl+c"));
    assert_eq!(hints.cycle.as_deref(), Some("shift+tab"));
    assert_eq!(hints.checklist_toggle.as_deref(), Some("ctrl+t"));

    store.dispatch(UiAction::Keymap(keymap_with(&[(
        "composer.cycle_mode",
        "ctrl+y",
    )])));
    assert_eq!(store.select(key_hints).cycle.as_deref(), Some("ctrl+y"));

    store.dispatch(UiAction::Keymap(keymap_with(&[
        ("composer.cycle_mode", "none"),
        ("checklist.toggle", "none"),
    ])));
    let hints = store.select(key_hints);
    assert_eq!(hints.cycle, None);
    assert_eq!(hints.checklist_toggle, None);
    assert_eq!(hints.exit.as_deref(), Some("ctrl+c"));
}

#[test]
fn the_trust_prompt_counts_an_opening_from_closed() {
    let mut store = UiStore::default();
    store.dispatch(UiAction::OpenTrust);
    store.dispatch(UiAction::OpenTrust);
    assert!(store.select(trust_open));
    assert_eq!(store.select(trust_opens), 1);
    store.dispatch(UiAction::CloseTrust);
    assert!(!store.select(trust_open));
    store.dispatch(UiAction::OpenTrust);
    assert_eq!(store.select(trust_opens), 2);
}

#[test]
fn a_trust_answer_is_awaited_only_while_the_prompt_is_open() {
    let key = TrustKey::new(std::path::Path::new("/work")).unwrap();
    let awaited = || UiAction::AwaitTrust(key.clone(), DirectoryTrust::Trusted);
    let mut store = UiStore::default();
    store.dispatch(awaited());
    assert_eq!(store.select(trust_awaited), None);
    assert!(!store.select(trust_open));

    store.dispatch(UiAction::OpenTrust);
    store.dispatch(awaited());
    assert_eq!(
        store.select(trust_awaited),
        Some((key.clone(), DirectoryTrust::Trusted))
    );
    assert!(store.select(trust_open));
    // Asking again drops the wait and is not a new opening.
    store.dispatch(UiAction::OpenTrust);
    assert_eq!(store.select(trust_awaited), None);
    assert_eq!(store.select(trust_opens), 1);
}

#[test]
fn opening_on_a_tab_counts_each_time_and_a_plain_open_starts_on_the_first_tab_only_from_closed() {
    let mut store = UiStore::default();
    let opening = |store: &UiStore| {
        let (opens, tab, _) = store.select(config_opening);
        (opens, tab)
    };
    store.dispatch(UiAction::OpenConfig(Vec::new(), Some(ConfigTab::Mcp)));
    store.dispatch(UiAction::OpenConfig(Vec::new(), Some(ConfigTab::Mcp)));
    assert_eq!(opening(&store), (2, ConfigTab::Mcp));
    // `/config` over an open prompt only refreshes it.
    store.dispatch(UiAction::OpenConfig(Vec::new(), None));
    assert_eq!(opening(&store), (2, ConfigTab::Mcp));
    store.dispatch(UiAction::CloseConfig);
    store.dispatch(UiAction::OpenConfig(Vec::new(), None));
    assert_eq!(opening(&store), (3, ConfigTab::General));
}
