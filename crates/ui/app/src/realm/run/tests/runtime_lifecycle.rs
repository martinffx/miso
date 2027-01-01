use super::remote_transport::runtime_listing;
use super::*;
use miso_client::{
    ChildSnapshot, ClientCall, Inbound, ListedSubagent, ServerMessage, ServerResult,
};
use miso_core::types::{CallCost, CallUsage, ContextFill};
use miso_core::types::{SessionUsage, apply_certain_decider};
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::test_support::child_with_outcome;

#[test]
fn validation_app_mounts_initial_components() {
    let app = Runtime::<RealmTerminal>::validation_app().unwrap();

    assert!(app.mounted(&Id::Composer));
    assert!(app.mounted(&Id::GlobalEvents));
    assert_eq!(app.focus(), Some(&Id::Composer));
}

#[test]
fn run_restores_terminal_when_initial_view_fails() {
    let terminal = FakeTerminal {
        fail_draw: true,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    let result = model.run();

    assert!(result.is_err());
    assert!(model.terminal.as_ref().unwrap().restored);
}

#[test]
fn restore_terminal_reports_the_terminals_error_and_still_restores() {
    let terminal = FakeTerminal {
        fail_restore: true,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    let error = model.restore_terminal().unwrap_err();

    assert_eq!(error.to_string(), "restore failed");
    assert!(model.terminal.as_ref().unwrap().restored);
}

#[test]
fn startup_banner_is_set_once_before_first_view() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();

    model.insert_startup_banner_once();
    model.insert_startup_banner_once();

    let banner_row = |model: &mut Runtime<FakeTerminal>| {
        line_texts(
            &model
                .component_mut::<Transcript>(Id::Transcript)
                .unwrap()
                .exit_rows(),
        )[1]
        .clone()
    };
    let once = banner_row(&mut model);
    assert!(once.contains(concat!("version: ", env!("CARGO_PKG_VERSION"))));
    // A second call does not replace the banner.
    assert_eq!(banner_row(&mut model), once);
}

#[test]
fn current_theme_name_tracks_configured_theme() {
    let model = Runtime::<RealmTerminal>::new_test(RuntimeOpts {
        clock: system_clock(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_theme: "dracula".to_string(),
            ..StartupSelectionMetadata::default()
        },
        ..RuntimeOpts::test(miso_core::config::ThemeName::Dracula)
    })
    .unwrap();

    assert_eq!(model.ui.borrow().select(|ui| ui.theme.as_str()), "dracula");
}

#[test]
fn status_changes_on_submit_snapshot_interrupt_and_error() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        miso_core::config::ThemeName::Default,
    ))
    .unwrap();

    model.submit_composer("hello".to_string());
    assert_eq!(activity_text(&model), "⠋ working...");
    assert_no_exception_in_status_bar(&model);

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    model.publish(session);
    assert_no_exception_in_status_bar(&model);

    // Another Session replaced the one the text was sent to, so the text is a draft again.
    model.composer_store.borrow_mut().clear();
    model.write_turn(TurnSummary::Streaming);
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_row_props().visible());
    assert_no_exception_in_status_bar(&model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(miso_core::protocol::AgentError::Other("boom".to_string()))
    });
    assert_eq!(activity_text(&model), "error: boom");
    assert!(model.activity_row_props().visible());
    assert_no_exception_in_status_bar(&model);
}

#[test]
fn activity_row_hides_after_the_next_submit() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        miso_core::config::ThemeName::Default,
    ))
    .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(miso_core::protocol::AgentError::Other("boom".to_string()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    model.submit_composer("again".to_string());

    assert_eq!(activity_text(&model), "⠋ working...");
    assert!(!activity_text(&model).contains("error"));
}

#[test]
fn activity_text_spins_while_streaming() {
    let clock = FakeClock::new();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_clock(clock.clock()),
    )
    .unwrap();
    model.submit_composer("hello".to_string());
    let first = activity_text(&model);

    clock.advance(Duration::from_millis(249));
    model.begin_frame();
    let inside = activity_text(&model);
    clock.advance(Duration::from_millis(1));
    model.begin_frame();
    let second = activity_text(&model);

    assert_eq!(first, "⠋ working...");
    assert_eq!(inside, "⠋ working...");
    assert_eq!(second, "⠙ working...");
}

#[test]
fn a_root_with_turns_is_resumable_on_exit() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    let id = harness.root(session);

    let resumable = harness.model.resumable_session();
    assert_eq!(resumable.map(|session| session.id), Some(id));
}

#[test]
fn a_root_without_turns_is_not_resumable_on_exit() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());

    assert_eq!(harness.model.resumable_session(), None);
}

/// Records one call of `input` and `output` tokens on `session`.
fn spend(session: &mut Session, input: u64, output: u64) {
    let mut call = CallUsage {
        tokens: SessionUsage::default().tokens,
        cost: CallCost::Unknown,
        context: ContextFill {
            used: 0,
            window: None,
        },
    };
    call.tokens.input = input;
    call.tokens.output = output;
    apply_certain_decider(session, |session| {
        session.record_usage(&"openai/gpt-a".parse().unwrap(), call)
    });
}

#[test]
fn the_exit_usage_counts_each_running_subagent_once_loaded_or_not() {
    let mut root = Session::default();
    root.turns_mut_for_test().push(user_turn("hello"));
    spend(&mut root, 500, 20);
    let mut loaded = child_with_outcome(&root, "general", None);
    spend(&mut loaded, 1_000, 100);
    let mut unloaded = child_with_outcome(&root, "general", None);
    spend(&mut unloaded, 2_000, 200);
    let listed = [&loaded, &unloaded].map(|child| ListedSubagent::of(child).expect("a Subagent"));
    // Spent after the list was made, so only the loaded copy knows of it.
    spend(&mut loaded, 10, 1);
    let wire = FakeConnection::default();
    wire.withholding_subagents();
    let (mut runtime, wire) = runtime_listing(root, listed.into(), wire);
    runtime.draw();
    let ask = wire
        .sent()
        .into_iter()
        .find_map(|message| match message.call {
            ClientCall::Subagent(params) if params.subagent_id == loaded.id() => Some(message.id),
            _ => None,
        })
        .expect("the running Subagent is asked for");
    let snapshot = ChildSnapshot::of(loaded.id(), 1, loaded.clone(), loaded.live());
    wire.arrive(Inbound::Message(ServerMessage::ok(
        ask,
        ServerResult::Subagent(Box::new(snapshot)),
    )));
    runtime.draw();

    let usage = runtime.resumable_session().expect("resumable").usage;

    assert_eq!(usage.tokens.input, 3_510);
    assert_eq!(usage.tokens.output, 321);
}

#[test]
fn the_exit_header_shows_the_selection_in_force_at_quit() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());

    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    miso_core::types::apply_certain_decider(&mut session, |session| {
        session.set_model(&"openrouter/vendor/next".parse().unwrap())
    });
    harness.root(session);
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(miso_core::config::ThemeName::Dracula));
    harness.model.selection_metadata.sandbox = SandboxStatus::On(SandboxBackend::Bubblewrap);

    let header = harness.model.exit_header();

    let text: Vec<String> = header.iter().map(ToString::to_string).collect();
    let text = text.join("\n");
    for expected in [
        "provider: openrouter",
        "model: vendor/next",
        "theme: dracula",
        "sandbox: bubblewrap (on)",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    let dracula = miso_ui_components::theme::colors(miso_core::config::ThemeName::Dracula);
    assert!(
        header
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.style.fg == dracula.primary.fg),
        "{header:?}"
    );
}

const LONG_CWD: &str = "/Users/someone/code/a-long-project/.worktrees/banner";

#[test]
fn the_exit_header_fits_the_terminal_as_it_is_at_quit() {
    let mut harness = UiHarness::new();
    harness.model.selection_metadata.current_working_directory = LONG_CWD.into();
    harness.model.terminal.as_mut().unwrap().width = 120;
    harness.frame();
    assert!(line_texts(&harness.model.exit_header())[3].ends_with(LONG_CWD));

    harness.model.terminal.as_mut().unwrap().width = 70;

    let header = harness.model.exit_header();
    assert!(
        header[..7].iter().all(|row| row.width() <= 70),
        "{header:?}"
    );
    assert!(line_texts(&header)[3].ends_with("cwd: …/.worktrees/banner"));
}

#[test]
fn the_startup_banner_keeps_the_whole_cwd_and_its_draw_clips_it() {
    let mut harness = UiHarness::new();
    harness.model.selection_metadata.current_working_directory = LONG_CWD.into();
    harness.model.terminal.as_mut().unwrap().width = 70;
    harness.frame();
    let cwd = |harness: &UiHarness| line_texts(&harness.model.startup_banner())[4].clone();

    assert!(cwd(&harness).ends_with(LONG_CWD));
}

#[test]
fn startup_keymap_reaches_the_ui_store() {
    let table: toml::Table = r#"leader = "ctrl+y""#.parse().unwrap();
    let custom = Arc::new(miso_core::keymap::Keymap::parse(Some(&table)).unwrap());
    let model = Runtime::<RealmTerminal>::new_test(RuntimeOpts {
        clock: system_clock(),
        selection_metadata: StartupSelectionMetadata {
            keymap: custom.clone(),
            ..StartupSelectionMetadata::default()
        },
        ..RuntimeOpts::test(miso_core::config::ThemeName::Default)
    })
    .unwrap();

    assert_eq!(model.ui.borrow().select(miso_ui_store::ui::keymap), custom);
}
