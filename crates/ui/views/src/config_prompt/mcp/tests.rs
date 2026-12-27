use super::super::tests::{Rig, go_to, rig, shows, state};
use super::*;
use crate::prompt::test_support;
use miso_core::config::mcp::ServerSource;
use miso_core::config::{FileHash, McpProblem, ProjectServerSummary, ServerAnswer, ServerTarget};
use miso_core::types::LiveChange;
use miso_ui_store::ui::config_open;
use tuirealm::event::KeyModifiers;

const TOP: &str =
    "── Config ──────────────────────────────────────────────────────────────────────";
const STRIP: &str = "  ←  □ General   □ Model   □ Permissions   □ Tools   □ MCP  →";
const BOTTOM: &str =
    "────────────────────────────────────────────────────────────────────────────────";

fn name(name: &str) -> ServerName {
    ServerName::try_from(name.to_owned()).unwrap()
}

fn server(named: &str, status: McpStatus, source: ServerSource, tools: &[&str]) -> McpServerState {
    let mut server = McpServerState::new(named, status);
    server.source = source;
    server.tools = tools.iter().map(|tool| (*tool).to_owned()).collect();
    server.summary = Some(ProjectServerSummary {
        name: name(named),
        target: ServerTarget::Command {
            command: "npx".into(),
            args: vec!["-y".into(), format!("{named}-mcp")],
        },
        variables: vec!["DOCS_TOKEN".into()],
        entries: vec!["API_KEY".into()],
    });
    server
}

fn file(answer: Option<ServerAnswer>, servers: &[&str]) -> ProjectServersSummary {
    ProjectServersSummary {
        hash: FileHash::of(b"{}"),
        answer,
        servers: servers
            .iter()
            .map(|named| ProjectServerSummary {
                name: name(named),
                target: ServerTarget::Url(format!("https://{named}.example/mcp")),
                variables: Vec::new(),
                entries: vec!["Authorization".into()],
            })
            .collect(),
    }
}

/// Plays the Daemon publishing the MCP state and the `.mcp.json`, and the UI taking the frame.
fn publish(
    rig: &mut Rig,
    servers: Vec<McpServerState>,
    problems: Vec<McpProblem>,
    file: Option<ProjectServersSummary>,
) {
    rig.fixture
        .live_change(LiveChange::Mcp(Arc::new(McpState { servers, problems })));
    rig.fixture
        .live_change(LiveChange::ProjectServers(file.map(Arc::new)));
    let mut agent = rig.prompt.agent.borrow_mut();
    agent.drain_inbound();
    agent.pin_root();
}

fn mcp_rig() -> Rig {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 4);
    rig
}

/// The rows of the screen that carry content, without the blank ones.
fn text(screen: &[String]) -> String {
    screen
        .iter()
        .filter(|row| !row.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_shows(screen: &[String], wanted: &[&str]) {
    for want in wanted {
        assert!(shows(screen, want), "{want}:\n{}", screen.join("\n"));
    }
}

#[test]
fn no_servers_and_no_file_says_so_and_points_to_the_docs() {
    let mut rig = mcp_rig();
    let screen = rig.draw();
    assert_shows(&screen, &["No MCP servers", "docs/usage.md#mcp-servers"]);
    assert_eq!(
        text(&screen),
        [
            TOP,
            STRIP,
            "   │ No MCP servers",
            "   │ Define them in miso.toml or a repo's .mcp.json. See",
            "   │ docs/usage.md#mcp-servers.",
            "  ←/→ tab · Esc close",
            BOTTOM,
        ]
        .join("\n"),
    );
}

#[test]
fn the_list_has_a_row_for_each_server_and_one_for_the_file() {
    let mut rig = mcp_rig();
    let mut connecting = server("slow", McpStatus::Connecting, ServerSource::MisoToml, &[]);
    connecting.pending = true;
    publish(
        &mut rig,
        vec![
            server(
                "docs",
                McpStatus::Connected,
                ServerSource::MisoToml,
                &["a", "b", "c"],
            ),
            server(
                "one",
                McpStatus::Connected,
                ServerSource::McpJson,
                &["only"],
            ),
            connecting,
            server(
                "bad",
                McpStatus::Failed("timed out".into()),
                ServerSource::McpJson,
                &[],
            ),
            server("off", McpStatus::Disabled, ServerSource::MisoToml, &[]),
        ],
        Vec::new(),
        Some(file(None, &["one", "bad"])),
    );
    let screen = rig.draw();
    assert!(!shows(&screen, "No MCP servers"));
    assert_eq!(
        text(&screen),
        [
            TOP,
            STRIP,
            "  ❯ 1. docs · miso.toml · connected, 3 tools",
            "    2. one · .mcp.json · connected, 1 tool",
            "    3. slow · miso.toml · connecting · change pending",
            "    4. bad · .mcp.json · failed: timed out",
            "    5. off · miso.toml · disabled",
            "    6. .mcp.json · unanswered · 2 servers",
            "  ←/→ tab · Enter open · Esc close",
            BOTTOM,
        ]
        .join("\n"),
    );
}

#[test]
fn the_file_row_says_its_answer_and_how_many_servers_it_lists() {
    let mut rig = mcp_rig();
    for (answer, want) in [
        (
            Some(ServerAnswer::Approved),
            ".mcp.json · approved · 1 server",
        ),
        (
            Some(ServerAnswer::Declined),
            ".mcp.json · declined · 1 server",
        ),
        (None, ".mcp.json · unanswered · 1 server"),
    ] {
        publish(
            &mut rig,
            Vec::new(),
            Vec::new(),
            Some(file(answer, &["one"])),
        );
        assert_shows(&rig.draw(), &[want]);
    }
}

#[test]
fn a_problem_that_is_no_servers_status_is_listed() {
    let mut rig = mcp_rig();
    let problem = McpProblem {
        label: "mcp.servers.bad".into(),
        reason: "needs a command or a url".into(),
    };
    publish(&mut rig, Vec::new(), vec![problem], None);
    assert_shows(
        &rig.draw(),
        &[
            "No MCP servers",
            "MCP mcp.servers.bad: needs a command or a url",
        ],
    );
}

#[test]
fn enter_shows_a_servers_details_and_esc_goes_back_to_the_list() {
    let mut rig = mcp_rig();
    let mut failed = server(
        "bad",
        McpStatus::Failed("timed out".into()),
        ServerSource::McpJson,
        &[],
    );
    failed.pending = true;
    publish(
        &mut rig,
        vec![
            server(
                "docs",
                McpStatus::Connected,
                ServerSource::MisoToml,
                &["search", "fetch page"],
            ),
            failed,
        ],
        Vec::new(),
        None,
    );
    rig.draw();

    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert_eq!(
        text(&screen),
        [
            TOP,
            STRIP,
            "   │ docs: runs npx -y docs-mcp",
            "   │   reads: DOCS_TOKEN",
            "   │   sets env: API_KEY",
            "   │ source: miso.toml",
            "   │ status: connected, 2 tools",
            "   │ tools:",
            "   │   search",
            r#"   │   "fetch page""#,
            "  ❯ 1. Reconnect",
            "    2. Disable",
            "  ←/→ tab · Enter choose · Esc back",
            BOTTOM,
        ]
        .join("\n"),
    );

    rig.tap(Key::Esc);
    let screen = rig.draw();
    assert_shows(&screen, &["1. docs · miso.toml", "2. bad · .mcp.json"]);
    assert!(
        rig.ui.borrow().select(config_open),
        "Esc went back one step only"
    );

    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert_shows(
        &screen,
        &[
            "bad",
            "source: .mcp.json",
            "status: failed · change pending",
            "error: timed out",
            "tools: none",
        ],
    );
    // Esc puts the cursor on the row that was open.
    rig.tap(Key::Esc);
    assert_shows(&rig.draw(), &["❯ 2. bad"]);
}

#[test]
fn enter_shows_the_file_and_every_server_it_lists() {
    let mut rig = mcp_rig();
    publish(
        &mut rig,
        ["one", "two"]
            .map(|named| server(named, McpStatus::Connected, ServerSource::McpJson, &[]))
            .to_vec(),
        Vec::new(),
        Some(file(Some(ServerAnswer::Approved), &["one", "two"])),
    );
    rig.draw();
    rig.tap(Key::Down);
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert_eq!(
        text(&screen),
        [
            TOP,
            STRIP,
            "   │ .mcp.json",
            "   │ answer: approved",
            "   │ lists: 2 servers",
            "   │ one: connects to https://one.example/mcp",
            "   │   sets headers: Authorization",
            "   │ two: connects to https://two.example/mcp",
            "   │   sets headers: Authorization",
            "  ❯ 1. Don't start",
            "  ←/→ tab · Enter choose · Esc back",
            BOTTOM,
        ]
        .join("\n"),
    );
}

#[test]
fn a_detail_view_follows_its_server_by_name_while_the_state_changes() {
    let mut rig = mcp_rig();
    let docs =
        |status: McpStatus, tools: &[&str]| server("docs", status, ServerSource::MisoToml, tools);
    publish(
        &mut rig,
        vec![
            server("git", McpStatus::Connected, ServerSource::MisoToml, &[]),
            docs(McpStatus::Connecting, &[]),
        ],
        Vec::new(),
        None,
    );
    rig.draw();
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_shows(&rig.draw(), &["docs", "status: connecting"]);

    // The server moves from second to first place and connects.
    publish(
        &mut rig,
        vec![
            docs(McpStatus::Connected, &["search"]),
            server("git", McpStatus::Connected, ServerSource::MisoToml, &[]),
        ],
        Vec::new(),
        None,
    );
    let screen = rig.draw();
    assert_shows(&screen, &["docs", "status: connected, 1 tool", "  search"]);
    assert!(!shows(&screen, "source: miso.toml\n git"));

    // The server is gone: the list is back.
    publish(
        &mut rig,
        vec![server(
            "git",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &[],
        )],
        Vec::new(),
        None,
    );
    let screen = rig.draw();
    assert_shows(&screen, &["1. git · miso.toml · connected, 0 tools"]);
    assert!(!shows(&screen, "status:"));
}

#[test]
fn a_detail_view_of_the_file_returns_to_the_list_when_the_file_is_gone() {
    let mut rig = mcp_rig();
    publish(
        &mut rig,
        vec![server(
            "git",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &[],
        )],
        Vec::new(),
        Some(file(None, &["one"])),
    );
    rig.draw();
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_shows(&rig.draw(), &["answer: unanswered"]);
    publish(
        &mut rig,
        vec![server(
            "git",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &[],
        )],
        Vec::new(),
        None,
    );
    let screen = rig.draw();
    assert_shows(&screen, &["1. git"]);
    assert!(!shows(&screen, "answer:"));
}

#[test]
fn text_from_a_repo_or_a_server_is_drawn_on_one_line_without_control_characters() {
    let mut rig = mcp_rig();
    let mut hostile = server(
        "bad",
        McpStatus::Failed("line one\nline two\u{1b}[31mred\u{7}".into()),
        ServerSource::McpJson,
        &["tool\nname\u{1b}]0;title\u{7}"],
    );
    hostile.summary = Some(ProjectServerSummary {
        name: name("bad"),
        target: ServerTarget::Command {
            command: "run\u{1b}[2Jme".into(),
            args: vec!["two\nlines".into()],
        },
        variables: vec!["V\u{8}AR".into()],
        entries: vec!["K\rEY".into()],
    });
    let problem = McpProblem {
        label: "a\nb".into(),
        reason: "c\u{1b}[0md\ne".into(),
    };
    publish(&mut rig, vec![hostile], vec![problem], None);
    let list = rig.draw();
    rig.tap(Key::Enter);
    let detail = rig.draw();
    for screen in [&list, &detail] {
        for row in screen {
            assert!(!row.chars().any(char::is_control), "{row:?}");
        }
    }
    assert_shows(
        &list,
        &[
            "failed: line one line twored",
            r#"MCP "a\nb": c\u{1b}[0md\ne"#,
        ],
    );
    assert_shows(
        &detail,
        &[
            "error: line one line twored",
            r#"bad: runs "run\u{1b}[2Jme" "two\nlines""#,
            r#"reads: "V\u{8}AR""#,
            r#"sets env: "K\rEY""#,
            r#"  "tool\nname\u{1b}]0;title\u{7}""#,
        ],
    );
}

#[test]
fn long_details_scroll_inside_the_panel() {
    let mut rig = mcp_rig();
    let tools: Vec<String> = (1..=30).map(|n| format!("tool-{n:02}")).collect();
    let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
    publish(
        &mut rig,
        vec![server(
            "docs",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &tools,
        )],
        Vec::new(),
        None,
    );
    rig.draw();
    rig.tap(Key::Enter);
    let small =
        |rig: &mut Rig| test_support::rows(60, 12, |frame| rig.prompt.view(frame, frame.area()));
    let top = small(&mut rig);
    assert_eq!(top.len(), 12);
    assert_shows(&top, &["docs", "status: connected, 30 tools"]);
    assert!(!shows(&top, "tool-30"));
    rig.prompt.on_key(&KeyEvent {
        code: Key::End,
        modifiers: KeyModifiers::NONE,
    });
    let end = small(&mut rig);
    assert_shows(&end, &["tool-30"]);
    assert!(!shows(&end, "status: connected"));
}

#[test]
fn every_row_is_drawn_at_the_height_the_tab_asks_for() {
    for count in [1, 3] {
        let mut rig = mcp_rig();
        let servers = (1..=count)
            .map(|n| {
                server(
                    &format!("s{n}"),
                    McpStatus::Connected,
                    ServerSource::MisoToml,
                    &[],
                )
            })
            .collect();
        publish(&mut rig, servers, Vec::new(), None);
        let height = rig.prompt.desired_height(80);
        let screen = test_support::rows(80, height, |frame| rig.prompt.view(frame, frame.area()));
        for n in 1..=count {
            assert_shows(&screen, &[&format!("{n}. s{n} ")]);
        }
        assert_shows(&screen, &["Enter open"]);
    }
}

#[test]
fn drawing_twice_gives_the_same_frame() {
    let mut rig = mcp_rig();
    publish(
        &mut rig,
        vec![server(
            "docs",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &["a"],
        )],
        Vec::new(),
        Some(file(None, &["one"])),
    );
    assert_eq!(rig.draw(), rig.draw());
    rig.tap(Key::Enter);
    assert_eq!(rig.draw(), rig.draw());
}

#[test]
fn an_unchanged_state_does_not_rebuild_the_rows() {
    let mut rig = mcp_rig();
    publish(
        &mut rig,
        vec![server(
            "docs",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &["a"],
        )],
        Vec::new(),
        None,
    );
    rig.draw();
    let before = rig.prompt.mcp_deps();
    assert!(!rig.prompt.mcp_moved());
    // Publishing an equal state keeps the pointer, so nothing moved.
    publish(
        &mut rig,
        vec![server(
            "docs",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &["a"],
        )],
        Vec::new(),
        None,
    );
    assert!(miso_core::identity::Same::same(
        &before,
        &rig.prompt.mcp_deps()
    ));
    assert!(!rig.prompt.mcp_moved());
}

#[test]
fn the_tab_lists_servers_without_a_loaded_config() {
    let mut rig = rig(None);
    go_to(&mut rig, 4);
    publish(
        &mut rig,
        vec![server(
            "docs",
            McpStatus::Connected,
            ServerSource::MisoToml,
            &[],
        )],
        Vec::new(),
        None,
    );
    assert_shows(&rig.draw(), &["1. docs · miso.toml · connected, 0 tools"]);
}

#[test]
fn a_failed_save_of_the_trust_or_the_answer_shows_on_this_tab() {
    for key in [SettingKey::ProjectTrust, SettingKey::McpServers] {
        let mut rig = rig(Some(state(|state| {
            state.save_error = Some(Arc::new((key, "read-only".into())));
        })));
        go_to(&mut rig, 4);
        assert_shows(&rig.draw(), &["Not saved: read-only"]);
        rig.tap(Key::Left);
        rig.tap(Key::Left);
        assert!(
            !shows(&rig.draw(), "Not saved"),
            "{key:?} is not a Permissions error"
        );
    }
}

mod actions;
