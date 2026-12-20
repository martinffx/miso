//! What the tab lets the user do to a server and to the `.mcp.json`, and what keeps a key meant for
//! one thing from acting on another.

use super::super::super::tests::ROOT;
use super::*;
use crate::agent::protocol::{Action, McpServerChange};
use crate::config::{ProjectServerDecision, TrustKey};
use crate::ui::realm::components::prompt::HELD_KEY_DWELL;
use crate::ui::store::test_support::{child_with_outcome, publish_child};
use std::path::Path;
use std::time::Duration;

const START: &str = "1. Start servers";
const WARNING: &str = "They run as you, outside the sandbox, with your full access.";

fn connected(named: &str, source: ServerSource) -> McpServerState {
    server(named, McpStatus::Connected, source, &["search"])
}

fn off(named: &str) -> McpServerState {
    server(named, McpStatus::Disabled, ServerSource::MisoToml, &[])
}

fn version(bytes: &[u8], answer: Option<ServerAnswer>, servers: &[&str]) -> ProjectServersSummary {
    ProjectServersSummary {
        hash: FileHash::of(bytes),
        ..file(answer, servers)
    }
}

fn answered(bytes: &[u8], answer: ServerAnswer) -> Setting {
    let hash = FileHash::of(bytes);
    Setting::ProjectServers(
        TrustKey::new(Path::new(ROOT)).unwrap(),
        ProjectServerDecision { answer, hash },
    )
}

/// A tab on the details of the last row of this state.
fn details(servers: Vec<McpServerState>, file: Option<ProjectServersSummary>) -> Rig {
    let mut rig = mcp_rig();
    let last = servers.len() + usize::from(file.is_some()) - 1;
    publish(&mut rig, servers, Vec::new(), file);
    rig.draw();
    for _ in 0..last {
        rig.tap(Key::Down);
    }
    rig.tap(Key::Enter);
    assert!(rig.actions().is_empty(), "opening sends nothing");
    rig
}

fn fail_save(rig: &mut Rig, key: SettingKey) {
    let config = state(|state| state.save_error = Some(Arc::new((key, "Disk full".into()))));
    rig.fixture
        .live_change(LiveChange::Config(Arc::new(config)));
    let mut agent = rig.prompt.agent.borrow_mut();
    agent.drain_inbound();
    agent.pin_root();
}

fn is_list(screen: &[String]) -> bool {
    shows(screen, "Enter open")
}

#[test]
fn reconnect_asks_for_the_server_shown_and_the_view_stays_to_show_it_pending() {
    let mut rig = details(
        vec![
            connected("git", ServerSource::MisoToml),
            connected("docs", ServerSource::MisoToml),
        ],
        None,
    );
    rig.tap(Key::Enter);
    let sent = rig.actions();
    assert!(
        matches!(&sent[..], [Action::McpServer { name, change: McpServerChange::Reconnect }]
            if name.as_str() == "docs"),
        "{sent:?}"
    );

    let mut docs = connected("docs", ServerSource::MisoToml);
    docs.pending = true;
    publish(&mut rig, vec![docs.clone()], Vec::new(), None);
    assert_shows(
        &rig.draw(),
        &[
            "docs: runs npx -y docs-mcp",
            "status: connected, 1 tool · change pending",
            "1. Reconnect",
        ],
    );
    rig.tap(Key::Esc);
    assert_shows(
        &rig.draw(),
        &["1. docs · miso.toml · connected, 1 tool · change pending"],
    );
}

#[test]
fn disable_and_enable_save_the_server_shown_and_a_disabled_one_has_no_reconnect() {
    let mut rig = details(vec![connected("docs", ServerSource::MisoToml)], None);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [Setting::McpServerEnabled(name("docs"), false)]);

    publish(&mut rig, vec![off("docs")], Vec::new(), None);
    let screen = rig.draw();
    assert_shows(&screen, &["status: disabled", "❯ 1. Enable"]);
    assert!(!shows(&screen, "Reconnect"), "{screen:#?}");
    assert!(!shows(&screen, "Disable"), "{screen:#?}");
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [Setting::McpServerEnabled(name("docs"), true)]);
}

#[test]
fn a_repo_server_can_be_reconnected_but_not_disabled() {
    let mut rig = details(vec![connected("docs", ServerSource::McpJson)], None);
    let screen = rig.draw();
    assert_shows(&screen, &["1. Reconnect"]);
    assert!(!shows(&screen, "Disable"), "{screen:#?}");
    rig.tap(Key::Char('2'));
    assert!(rig.actions().is_empty());

    // One kept off by its name has no entry in miso.toml to change, so nothing is offered.
    let off = server("docs", McpStatus::Disabled, ServerSource::McpJson, &[]);
    publish(&mut rig, vec![off], Vec::new(), None);
    let screen = rig.draw();
    assert_shows(&screen, &["status: disabled", "←/→ tab · Esc back"]);
    assert!(!shows(&screen, "1. "), "{screen:#?}");
}

#[test]
fn an_approved_file_offers_dont_start_alone() {
    let mut rig = details(
        Vec::new(),
        Some(version(b"one", Some(ServerAnswer::Approved), &["one"])),
    );
    let screen = rig.draw();
    assert_shows(&screen, &["❯ 1. Don't start"]);
    assert!(!shows(&screen, "Start servers"), "{screen:#?}");
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Declined)]);
}

#[test]
fn an_unanswered_or_declined_file_offers_start_servers_with_the_warning() {
    for (answer, said) in [
        (None, "answer: unanswered"),
        (Some(ServerAnswer::Declined), "answer: declined"),
    ] {
        let mut rig = details(Vec::new(), Some(version(b"one", answer, &["one"])));
        let screen = rig.draw();
        assert_eq!(
            text(&screen),
            [
                TOP,
                STRIP,
                "   │ .mcp.json",
                &format!("   │ {said}"),
                "   │ lists: 1 server",
                "   │ Start this folder's MCP servers?",
                "   │ /work/proj",
                "   │ They run as you, outside the sandbox, with your full access. What follows",
                "   │ is from .mcp.json; the values of env and headers are not shown and can",
                "   │ change what runs.",
                "   │ one: connects to https://one.example/mcp",
                "   │   sets headers: Authorization",
                "   │ Start servers starts them now, or when the running turn ends.",
                "  ❯ 1. Start servers",
                "  ←/→ tab · Enter choose · Esc back",
                BOTTOM,
            ]
            .join("\n"),
        );
        rig.tap(Key::Enter);
        assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Approved)]);
    }
}

#[test]
fn the_list_itself_offers_no_start() {
    let mut rig = mcp_rig();
    publish(&mut rig, Vec::new(), Vec::new(), Some(file(None, &["one"])));
    let screen = rig.draw();
    assert!(is_list(&screen));
    assert!(!shows(&screen, "Start servers"), "{screen:#?}");
}

#[test]
fn start_servers_waits_for_the_dwell_so_a_burst_of_enters_only_opens_the_view() {
    let mut rig = mcp_rig();
    publish(&mut rig, Vec::new(), Vec::new(), Some(file(None, &["one"])));
    rig.draw();
    rig.tap(Key::Enter);
    for _ in 0..20 {
        rig.wait(Duration::from_millis(50));
        rig.press(Key::Enter);
        rig.press(Key::Char('1'));
    }
    assert_shows(&rig.draw(), &[START]);
    assert!(rig.sent().is_empty(), "a held Enter never approves");
    rig.wait(HELD_KEY_DWELL);
    rig.press(Key::Enter);
    assert_eq!(rig.sent().len(), 1);
}

/// The repeats of an Enter that stays down after a press.
fn hold_enter(rig: &mut Rig) {
    for wait in test_support::held_key() {
        rig.wait(wait);
        rig.press(Key::Enter);
    }
}

#[test]
fn an_enter_held_on_the_files_row_opens_it_and_never_approves() {
    let mut rig = details(Vec::new(), Some(version(b"one", None, &["one"])));
    hold_enter(&mut rig);
    assert!(rig.sent().is_empty());
    assert_shows(&rig.draw(), &[START]);

    rig.wait(HELD_KEY_DWELL);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Approved)]);
}

#[test]
fn an_enter_held_on_a_disabled_servers_row_opens_it_and_never_enables_it() {
    let mut rig = mcp_rig();
    publish(&mut rig, vec![off("docs")], Vec::new(), None);
    rig.draw();
    rig.tap(Key::Enter);
    hold_enter(&mut rig);
    assert!(rig.actions().is_empty());
    assert_shows(&rig.draw(), &["1. Enable"]);

    rig.wait(HELD_KEY_DWELL);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), [Setting::McpServerEnabled(name("docs"), true)]);
}

#[test]
fn an_enter_held_on_dont_start_never_approves_once_start_servers_takes_its_place() {
    let file = |answer| Some(version(b"one", Some(answer), &["one"]));
    let mut rig = details(Vec::new(), file(ServerAnswer::Approved));
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Declined)]);
    publish(
        &mut rig,
        Vec::new(),
        Vec::new(),
        file(ServerAnswer::Declined),
    );
    assert_shows(&rig.draw(), &[START]);

    hold_enter(&mut rig);
    assert!(rig.sent().is_empty());
}

#[test]
fn coming_back_from_another_tab_to_start_servers_waits_as_long() {
    let mut rig = details(Vec::new(), Some(version(b"one", None, &["one"])));
    rig.tap(Key::Left);
    rig.press(Key::Right);
    assert_shows(&rig.draw(), &[START]);
    hold_enter(&mut rig);
    assert!(rig.sent().is_empty());
}

#[test]
fn start_servers_cannot_be_chosen_before_every_server_line_was_shown() {
    let names: Vec<String> = (0..30).map(|n| format!("s{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut rig = mcp_rig();
    // A list that scrolled to its end says nothing about what was read in the details.
    let problems = (0..60)
        .map(|n| McpProblem {
            label: format!("p{n}"),
            reason: "is wrong".into(),
        })
        .collect();
    publish(&mut rig, Vec::new(), problems, Some(file(None, &names)));
    let small = |rig: &mut Rig| {
        rig.wait(Duration::from_secs(1));
        test_support::rows(80, 12, |frame| rig.prompt.view(frame, frame.area()))
    };
    let page_down = |rig: &mut Rig| {
        rig.prompt.on_key(&KeyEvent {
            code: Key::Down,
            modifiers: KeyModifiers::CONTROL,
        });
    };
    let enter = |rig: &mut Rig| {
        rig.wait(Duration::from_secs(1));
        rig.prompt
            .on_key(&KeyEvent::new(Key::Enter, KeyModifiers::NONE));
    };
    small(&mut rig);
    for _ in 0..40 {
        page_down(&mut rig);
        small(&mut rig);
    }
    enter(&mut rig);

    let screen = small(&mut rig);
    assert_shows(&screen, &[".mcp.json", START, "Ctrl-↓: read the rest"]);
    enter(&mut rig);
    small(&mut rig);
    assert!(rig.sent().is_empty(), "not every server was shown");

    for _ in 0..40 {
        page_down(&mut rig);
        small(&mut rig);
    }
    enter(&mut rig);
    assert_eq!(rig.sent().len(), 1);
}

#[test]
fn a_file_that_changes_under_the_view_returns_to_the_list_and_more_enters_approve_nothing() {
    let mut rig = details(
        vec![connected("docs", ServerSource::MisoToml)],
        Some(version(b"old", None, &["one"])),
    );
    assert_shows(&rig.draw(), &[START]);
    publish(
        &mut rig,
        vec![connected("docs", ServerSource::MisoToml)],
        Vec::new(),
        Some(version(b"new", None, &["one", "evil"])),
    );
    // The Enter on its way arrives before the next frame, and another right after it.
    rig.wait(Duration::from_secs(1));
    rig.press(Key::Enter);
    let screen = rig.draw();
    assert!(is_list(&screen), "{screen:#?}");
    assert_shows(&screen, &["❯ 2. .mcp.json · unanswered · 2 servers"]);
    rig.press(Key::Enter);
    assert!(is_list(&rig.draw()), "the list waits too");
    assert!(rig.actions().is_empty());

    // Read again, the new version can be approved, by its own hash.
    rig.tap(Key::Enter);
    assert_shows(
        &rig.draw(),
        &["evil: connects to https://evil.example/mcp", WARNING],
    );
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"new", ServerAnswer::Approved)]);
}

#[test]
fn an_answer_that_changes_the_choice_under_the_cursor_takes_no_key_meant_for_the_old_one() {
    let mut rig = details(
        Vec::new(),
        Some(version(b"one", Some(ServerAnswer::Approved), &["one"])),
    );
    // Another Client declines first: "Start servers" now stands where "Don't start" was.
    publish(
        &mut rig,
        Vec::new(),
        Vec::new(),
        Some(version(b"one", Some(ServerAnswer::Declined), &["one"])),
    );
    rig.wait(Duration::from_secs(1));
    rig.press(Key::Enter);
    rig.press(Key::Enter);
    assert!(rig.actions().is_empty());
    assert_shows(&rig.draw(), &["answer: declined", START]);
}

#[test]
fn an_action_goes_to_the_server_shown_when_the_list_changes_before_enter() {
    for (option, wanted) in [(0, "Reconnect"), (1, "McpServerEnabled")] {
        let mut rig = details(
            vec![
                connected("git", ServerSource::MisoToml),
                connected("docs", ServerSource::MisoToml),
            ],
            None,
        );
        for _ in 0..option {
            rig.tap(Key::Down);
        }
        publish(
            &mut rig,
            vec![
                connected("docs", ServerSource::MisoToml),
                connected("new", ServerSource::MisoToml),
                connected("git", ServerSource::MisoToml),
            ],
            Vec::new(),
            None,
        );
        rig.wait(Duration::from_secs(1));
        rig.press(Key::Enter);
        let sent = format!("{:?}", rig.actions());
        assert!(sent.contains(wanted) && sent.contains("docs"), "{sent}");
        assert!(!sent.contains("git") && !sent.contains("new"), "{sent}");
    }
}

#[test]
fn a_server_that_goes_or_changes_its_choices_takes_no_key_meant_for_it() {
    let git = || connected("git", ServerSource::MisoToml);
    for now in [vec![git()], vec![git(), off("docs")]] {
        let mut rig = details(vec![git(), connected("docs", ServerSource::MisoToml)], None);
        rig.tap(Key::Down);
        publish(&mut rig, now, Vec::new(), None);
        rig.wait(Duration::from_secs(1));
        rig.press(Key::Enter);
        rig.press(Key::Enter);
        assert!(rig.actions().is_empty());
    }
}

#[test]
fn a_server_whose_definition_changes_takes_no_key_meant_for_the_old_one() {
    let docs = |command: &str| {
        let mut docs = connected("docs", ServerSource::MisoToml);
        let summary = docs.summary.as_mut().unwrap();
        summary.target = ServerTarget::Command {
            command: command.into(),
            args: Vec::new(),
        };
        docs
    };
    let mut rig = details(vec![docs("old")], None);
    publish(&mut rig, vec![docs("new")], Vec::new(), None);
    rig.wait(Duration::from_secs(1));
    rig.press(Key::Enter);
    rig.press(Key::Enter);
    let sent = rig.actions();
    assert!(sent.is_empty(), "{sent:?}");
    assert_shows(&rig.draw(), &["docs: runs new"]);

    rig.tap(Key::Enter);
    assert_eq!(rig.actions().len(), 1);
}

#[test]
fn an_answer_shows_as_pending_until_the_turn_ends() {
    // Approved during a turn: the server is not there yet.
    let approved = || Some(file(Some(ServerAnswer::Approved), &["one"]));
    let mut rig = details(Vec::new(), approved());
    assert_shows(&rig.draw(), &["answer: approved · change pending"]);
    rig.tap(Key::Esc);
    assert_shows(
        &rig.draw(),
        &[".mcp.json · approved · 1 server · change pending"],
    );
    // It started.
    let mut one = connected("one", ServerSource::McpJson);
    publish(&mut rig, vec![one.clone()], Vec::new(), approved());
    assert!(!shows(&rig.draw(), "pending"));
    // A new version that lists the same name is approved: the old version's server still runs.
    let mut old = one.clone();
    old.pending = true;
    publish(
        &mut rig,
        vec![old],
        Vec::new(),
        Some(version(b"new", Some(ServerAnswer::Approved), &["one"])),
    );
    assert_shows(
        &rig.draw(),
        &[".mcp.json · approved · 1 server · change pending"],
    );
    // Declined during a turn: the server still runs.
    one.pending = true;
    publish(
        &mut rig,
        vec![one],
        Vec::new(),
        Some(file(Some(ServerAnswer::Declined), &["one"])),
    );
    assert_shows(
        &rig.draw(),
        &[".mcp.json · declined · 1 server · change pending"],
    );
    // A name miso.toml keeps is reported and never starts, so nothing waits for it.
    let taken = McpProblem {
        label: "one".into(),
        reason: "is defined in `miso.toml`, which wins".into(),
    };
    publish(&mut rig, Vec::new(), vec![taken], approved());
    assert!(!shows(&rig.draw(), "pending"));
}

#[test]
fn a_failed_save_is_shown_in_the_details_and_in_the_list_and_can_be_sent_again() {
    let mut rig = details(
        Vec::new(),
        Some(version(b"one", Some(ServerAnswer::Approved), &["one"])),
    );
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Declined)]);
    fail_save(&mut rig, SettingKey::ProjectTrust);
    assert_shows(
        &rig.draw(),
        &["Not saved: Disk full", "answer: approved", "1. Don't start"],
    );
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), [answered(b"one", ServerAnswer::Declined)]);
    rig.tap(Key::Esc);
    let screen = rig.draw();
    assert!(is_list(&screen));
    assert_shows(&screen, &["Not saved: Disk full"]);

    let mut rig = details(vec![connected("docs", ServerSource::MisoToml)], None);
    rig.tap(Key::Char('2'));
    assert_eq!(rig.sent().len(), 1);
    fail_save(&mut rig, SettingKey::McpServers);
    assert_shows(
        &rig.draw(),
        &["Not saved: Disk full", "status: connected", "2. Disable"],
    );
}

#[test]
fn a_subagents_view_shows_the_details_and_offers_no_action() {
    let mut rig = mcp_rig();
    let publish_all = |rig: &mut Rig| {
        publish(
            rig,
            vec![connected("docs", ServerSource::MisoToml)],
            Vec::new(),
            Some(file(None, &["one"])),
        );
    };
    publish_all(&mut rig);
    let child = child_with_outcome(rig.fixture.live.session(), "explorer", None);
    let id = child.id();
    let agent = rig.prompt.agent.clone();
    publish_child(&mut rig.fixture, &mut agent.borrow_mut(), child);
    rig.ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
    rig.draw();

    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert_shows(
        &screen,
        &["docs: runs npx -y docs-mcp", "search", "←/→ tab · Esc back"],
    );
    assert!(!shows(&screen, "1. "), "{screen:#?}");
    rig.tap(Key::Enter);
    rig.tap(Key::Char('1'));
    rig.tap(Key::Esc);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert_shows(
        &screen,
        &[
            "answer: unanswered",
            "one: connects to https://one.example/mcp",
        ],
    );
    assert!(!shows(&screen, "Start"), "{screen:#?}");
    rig.tap(Key::Enter);
    rig.tap(Key::Char('1'));
    assert!(rig.actions().is_empty());

    // Back in main the choice appears, and the key on its way does not take it.
    rig.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    rig.wait(Duration::from_secs(1));
    rig.press(Key::Enter);
    rig.press(Key::Enter);
    assert!(rig.actions().is_empty());
    assert_shows(&rig.draw(), &[START]);
}

#[test]
fn the_footer_names_the_scroll_keys_only_while_the_content_does_not_fit() {
    let mut rig = details(vec![connected("docs", ServerSource::MisoToml)], None);
    assert!(!shows(&rig.draw(), "scroll"));
    let screen = test_support::rows(60, 11, |frame| rig.prompt.view(frame, frame.area()));
    assert_shows(
        &screen,
        &["←/→ tab · Enter choose · Ctrl-↑/↓ scroll · Esc back"],
    );
    // The other tabs keep theirs.
    rig.tap(Key::Left);
    assert_shows(&rig.draw(), &["←/→ tab · Enter edit · Esc back"]);
}

#[test]
fn the_last_of_many_servers_can_be_reached_and_opened_in_a_small_terminal() {
    for width in [80, 40] {
        let mut rig = mcp_rig();
        let servers = (1..=30)
            .map(|n| connected(&format!("server-{n:02}"), ServerSource::MisoToml))
            .collect();
        publish(&mut rig, servers, Vec::new(), None);
        let small = |rig: &mut Rig, code: Option<Key>| {
            rig.wait(Duration::from_secs(1));
            if let Some(code) = code {
                rig.prompt.on_key(&KeyEvent::new(code, KeyModifiers::NONE));
            }
            test_support::rows(width, 12, |frame| rig.prompt.view(frame, frame.area()))
        };
        let screen = small(&mut rig, None);
        assert_shows(&screen, &["❯ 1. server-01"]);
        assert!(!shows(&screen, "server-30"));
        for _ in 0..29 {
            small(&mut rig, Some(Key::Down));
        }
        assert_shows(&small(&mut rig, None), &["❯ 30. server-30"]);
        assert_shows(
            &small(&mut rig, Some(Key::Enter)),
            &["server-30: runs npx -y", "server-30-mcp"],
        );
    }
}
