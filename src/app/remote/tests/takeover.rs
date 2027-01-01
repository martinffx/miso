//! `miso --relaunched` as far as the UI: what it opens, asks the Daemon for and says.

use super::*;
use miso_core::config::ModelId;
use miso_core::view_state::Verbosity;
use miso_ui_store::turn::TurnSummary;

const MODEL: &str = "openai/gpt-5.5";

/// A handover with `fields` beside what makes it one.
fn take_over(dir: &tempfile::TempDir, fields: &str) -> TakeOver {
    let path = dir.path().join("handover.json");
    let json = format!(r#"{{"miso_handover":1,"version":"0.0.1",{fields}}}"#);
    std::fs::write(&path, json).unwrap();
    TakeOver::read(path)
}

fn run(daemon: &FakeDaemon, take_over: TakeOver) -> (ClientApp, Option<Restored>) {
    let config = Config::default();
    let inputs = ClientInputs {
        theme: ThemeName::Default,
        config: &config,
        model_names: &ModelNames::default(),
        start: StartupSessionMode::New,
        options: LaunchOptions::default(),
        cwd: cwd(),
        env: ClientEnv::from_vars([("MISO_CLIENT_MARK", "kept")]),
    };
    ClientApp::connect(daemon.target(), inputs, Some(take_over), || false).unwrap()
}

fn said(restored: Option<Restored>) -> String {
    match restored {
        Some(Restored::Drafts {
            notice: Some(TurnSummary::Notice(notice)),
            ..
        }) => notice,
        Some(Restored::Drafts { notice: None, .. }) => String::new(),
        _ => panic!("expected drafts"),
    }
}

/// The actions the Client asked the Daemon for, as JSON.
fn actions(daemon: &FakeDaemon, count: usize) -> Vec<serde_json::Value> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let actions: Vec<_> = daemon
            .calls()
            .into_iter()
            .filter(|(method, _)| method == "request")
            .map(|(_, params)| params["action"].clone())
            .collect();
        if actions.len() >= count || Instant::now() > deadline {
            return actions;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn seated() -> FakeDaemon {
    FakeDaemon::start(|_, conn| {
        conn.seat();
        while conn.lines.fill_buf().is_ok_and(|read| !read.is_empty()) {
            conn.read();
        }
    })
}

#[test]
fn a_session_that_is_not_there_is_replaced_by_a_new_one_that_says_so() {
    let daemon = FakeDaemon::start(|index, conn| {
        if index == 0 {
            conn.greet();
            let open = conn.read();
            conn.send(&ServerMessage::Error {
                id: Some(open.id),
                error: miso_client::RpcError::Server(ServerError::NotFound {
                    message: "no such session".into(),
                }),
            });
        } else {
            conn.seat();
        }
        while conn.lines.fill_buf().is_ok_and(|read| !read.is_empty()) {
            conn.read();
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let fields = format!(
        r#""session":"{}","settings":{{"mode":{{"id":"plan","logged":"plan"}}}}"#,
        Uuid::new_v4()
    );

    let (_app, restored) = run(&daemon, take_over(&dir, &fields));

    assert!(said(restored).contains("session could not be found"));
    let opens: Vec<_> = daemon
        .calls()
        .into_iter()
        .filter(|(method, _)| method == "open")
        .map(|(_, params)| params["start"].clone())
        .collect();
    assert_eq!(opens[1], serde_json::json!("New"));
    // The new Session has logged no Mode, so it is asked for all the same.
    assert_eq!(
        actions(&daemon, 1),
        [serde_json::json!({ "SetMode": "plan" })]
    );
}

#[test]
fn a_daemon_of_another_miso_keeps_its_line_but_the_doubt_is_still_said() {
    for (fields, expected) in [
        (r#""prompt_in_doubt":false"#, ""),
        (
            r#""prompt_in_doubt":true"#,
            "your last prompt may already have been sent",
        ),
    ] {
        let daemon = FakeDaemon::start(|_, conn| {
            conn.greet_as(HelloResult::ours("999.0.0".parse().unwrap()));
            conn.open();
            conn.attach();
            conn.hold();
        });
        let dir = tempfile::tempdir().unwrap();
        let handed = take_over(&dir, fields);

        let (_app, restored) = run(&daemon, handed);

        assert_eq!(said(restored), expected);
    }
}

#[test]
fn a_prompt_in_doubt_is_said_with_the_takeover() {
    let daemon = seated();
    let dir = tempfile::tempdir().unwrap();

    let (_app, restored) = run(&daemon, take_over(&dir, r#""prompt_in_doubt":true"#));

    let said = said(restored);
    assert!(said.contains("may already have been sent"), "{said}");
    assert!(said.starts_with("Updated to miso"), "{said}");
}

#[test]
fn a_session_with_no_turns_gets_its_mode_and_model_from_the_handover() {
    let daemon = seated();
    let dir = tempfile::tempdir().unwrap();
    let fields = format!(r#""settings":{{"mode":{{"id":"plan"}},"model":"{MODEL}"}}"#);

    let (_app, _restored) = run(&daemon, take_over(&dir, &fields));

    let asked = actions(&daemon, 2);
    let model: ModelId = MODEL.parse().unwrap();
    assert_eq!(
        asked,
        [
            serde_json::json!({ "SetMode": "plan" }),
            serde_json::to_value(miso_core::protocol::Action::SetModel(model)).unwrap(),
        ]
    );
}

#[test]
fn the_verbosity_theme_and_directory_come_from_the_handover() {
    let daemon = seated();
    let dir = tempfile::tempdir().unwrap();
    let fields = r#""verbosity":"quiet","theme":"dracula","cwd":"/work/elsewhere""#;

    let (app, _restored) = run(&daemon, take_over(&dir, fields));

    assert_eq!(app.ui.selection_metadata.verbosity, Verbosity::Quiet);
    assert_eq!(app.ui.theme, ThemeName::Dracula);
    assert_eq!(daemon.calls()[1].1["cwd"], "/work/elsewhere");
}

/// Ctrl-C at the question ends Miso, so the question says how to get the drafts back.
#[test]
fn a_takeover_asks_to_restart_with_the_command_that_restores_its_drafts() {
    let question = restart_question(Some("miso --relaunched /run/drafts.json"));

    assert!(
        question.contains("miso --relaunched /run/drafts.json\n"),
        "{question}"
    );
    assert!(question.ends_with("Restart it? [y/N] "), "{question}");
}
