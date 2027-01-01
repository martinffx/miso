//! The relaunch through the Runtime, with a fake Daemon connection, a fake terminal and a fake
//! exec. The binary on disk is a script that answers `--version`.

use super::*;
use crate::realm::editor::{Editor, ExternalEditor};
use crate::realm::frame_clock::InputGate;
use crate::realm::relaunch::{Handover, Relaunch, Restored};
use miso_client::{Inbound, Snapshot};
use miso_core::test_support::write_script;
use semver::Version;
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::rc::Rc;
use tempfile::TempDir;
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers, NoUserEvent};
use tuirealm::listener::{Poll, PortResult};

const OURS: &str = "0.2.0+old";
/// Longer than the binary has to answer.
const PATIENCE: Duration = Duration::from_secs(40);

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// A handover in `dir` with `fields` beside what makes it one, read as the new image reads it.
fn handed(dir: &Path, fields: &str) -> Restored {
    let path = dir.join("handover.json");
    let json = format!(r#"{{"miso_handover":1,"version":"0.2.0",{fields}}}"#);
    miso_core::fs_private::replace_private_file(&path, json.as_bytes()).unwrap();
    let handover = Handover::read(&path).expect("a handover");
    let notice = handover.notice(&version("0.3.0+new"), &version("0.3.0+new"));
    Restored::Drafts {
        path,
        handover: Box::new(handover),
        notice: Some(TurnSummary::Notice(notice)),
    }
}

/// What the fake exec was given: the handover file, as it was when it was called.
struct Execed {
    path: PathBuf,
    json: serde_json::Value,
    mode: u32,
}

struct Rig {
    harness: UiHarness,
    execed: Rc<RefCell<Vec<Execed>>>,
    dir: TempDir,
}

/// A binary that says it is `answer` whatever it is asked.
fn binary(dir: &Path, answer: &str) -> PathBuf {
    script(dir, &format!("echo \"{answer}\""))
}

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("miso");
    write_script(&path, body);
    path
}

impl Rig {
    /// A Runtime that can relaunch, with a Session of one turn and `on_disk` as its binary.
    fn new(on_disk: &str) -> Self {
        Self::taking_over(on_disk, |_| None)
    }

    fn taking_over(on_disk: &str, restored: impl FnOnce(&Path) -> Option<Restored>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = binary(dir.path(), on_disk);
        let mut harness = UiHarness::new();
        let mut session = Session::default();
        session.turns_mut_for_test().push(user_turn("earlier"));
        harness.root(session);
        let restored = restored(dir.path());
        harness.model.set_relaunch(Relaunch {
            ours: version(OURS),
            exe,
            dir: dir.path().join("run"),
            cwd: "/work".into(),
            restored,
        });
        let execed = Rc::<RefCell<Vec<Execed>>>::default();
        let seen = execed.clone();
        harness.model.relauncher_mut().exec = Box::new(move |_, path| {
            let file = std::fs::metadata(path).unwrap();
            seen.borrow_mut().push(Execed {
                path: path.into(),
                json: serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),
                mode: file.permissions().mode() & 0o777,
            });
            std::io::Error::other("exec refused")
        });
        Self {
            harness,
            execed,
            dir,
        }
    }

    fn wire(&self) -> miso_ui_store::agent::remote::fake::FakeConnection {
        self.harness.model.publisher.as_ref().unwrap().wire.clone()
    }

    fn type_draft(&mut self, text: &str, cursor: usize) {
        self.harness
            .model
            .composer_store
            .borrow_mut()
            .edit(text, cursor);
    }

    /// The connection drops and is made again to a Daemon built as `daemon`.
    fn reconnect_to(&mut self, daemon: &str) {
        let session = self.harness.model.published_session();
        let snapshot = Snapshot::of(0, session, Vec::new());
        self.wire()
            .reconnects_with_version(Ok(snapshot), version(daemon));
        self.drop_connection();
    }

    fn refused_as_too_old(&mut self) {
        self.wire().refuses_as_too_old();
        self.drop_connection();
    }

    fn drop_connection(&mut self) {
        self.wire().arrive(Inbound::Disconnected(None));
        self.harness.model.draw();
    }

    fn stop_daemon(&mut self) {
        let stopped = miso_client::ServerMessage::DaemonStopped;
        self.wire().arrive(Inbound::Message(stopped));
        self.harness.model.draw();
    }

    /// Sends "hi" to a stopped Daemon, which a Daemon built as `daemon` answers the wake of.
    fn wake_on(&mut self, daemon: &str) {
        let session = self.harness.model.published_session();
        let snapshot = Snapshot::of(0, session, Vec::new());
        self.wire()
            .wakes_with_version(Ok(snapshot), version(daemon));
        self.type_draft("hi", 2);
        self.harness.model.submit_composer("hi".into());
    }

    /// Runs the loop's relaunch step until `done`, or long enough for the binary to have answered.
    fn run_until(&mut self, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) && started.elapsed() < PATIENCE {
            self.harness.model.draw();
            self.harness.model.relaunch_step().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Runs the binary once, so that a system's first check of it is not waited on by a test
    /// that expects no relaunch.
    fn warm(&self) {
        let exe = self.dir.path().join("miso");
        let ran = std::process::Command::new(exe).output().unwrap();
        assert!(ran.status.success());
    }

    /// Long enough for a relaunch that is not held to have happened.
    fn settle(&mut self) {
        let started = Instant::now();
        self.run_until(|_| started.elapsed() > Duration::from_millis(500));
    }

    fn relaunch(&mut self) {
        self.run_until(|rig| !rig.execed.borrow().is_empty());
        assert_eq!(self.execed.borrow().len(), 1, "relaunched once");
    }

    fn execs(&self) -> usize {
        self.execed.borrow().len()
    }

    fn terminal(&self) -> &FakeTerminal {
        self.harness.model.terminal.as_ref().unwrap()
    }

    fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("run")).map_or(0, |dir| dir.count())
    }
}

#[test]
fn another_build_is_relaunched_with_the_session_and_drafts_in_a_private_file() {
    let mut rig = Rig::new("miso 0.3.0");
    let session = rig.harness.model.root().unwrap().id();
    rig.type_draft("unsent", 2);

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    let execed = rig.execed.borrow();
    let handover = &execed[0].json;
    assert_eq!(execed[0].mode, 0o600);
    let name = execed[0].path.file_name().unwrap().to_str().unwrap();
    let id = name
        .strip_prefix("relaunch-")
        .and_then(|rest| rest.strip_suffix(".json"));
    assert!(
        id.is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
        "{name}"
    );
    assert_eq!(handover["session"], session.to_string());
    assert_eq!(handover["cwd"], "/work");
    assert_eq!(handover["version"], OURS);
    assert_eq!(handover["composer"]["drafts"][0]["text"], "unsent");
    assert_eq!(handover["composer"]["drafts"][0]["cursor"], 2);
}

#[test]
fn a_failed_exec_takes_the_terminal_back_with_the_drafts_and_the_reason() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("unsent", 2);

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    assert_eq!((rig.terminal().suspends, rig.terminal().resumes), (1, 1));
    assert_eq!(rig.files(), 0, "the file is deleted");
    assert_eq!(rig.harness.model.composer_text(), "unsent");
    let frame = rig.harness.frame();
    assert!(frame.contains("exec refused"), "{frame}");
    assert!(!rig.harness.model.quit());
}

#[test]
fn a_daemon_of_the_same_build_is_not_relaunched_onto() {
    let mut rig = Rig::new("miso 0.3.0");

    rig.reconnect_to(OURS);
    rig.settle();

    assert_eq!(rig.execs(), 0);
}

#[test]
fn a_daemon_build_is_relaunched_for_only_once() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    rig.reconnect_to("0.3.0+new");
    rig.settle();
    assert_eq!(rig.execs(), 1);

    rig.reconnect_to("0.4.0+other");
    rig.run_until(|rig| rig.execs() == 2);
    assert_eq!(rig.execs(), 2, "another build is");
    let tried = &rig.execed.borrow()[1].json["tried"];
    assert_eq!(
        tried,
        &serde_json::json!([{ "Daemon": "0.3.0+new" }, { "Daemon": "0.4.0+other" }])
    );
}

#[test]
fn a_build_the_handover_says_was_tried_is_not_relaunched_for() {
    let mut rig = Rig::taking_over("miso 0.3.0", |dir| {
        Some(handed(dir, r#""tried":[{"Daemon":"0.4.0+b"}]"#))
    });

    rig.reconnect_to("0.4.0+b");
    rig.settle();

    assert_eq!(rig.execs(), 0);
}

#[test]
fn an_open_question_delays_the_relaunch_until_it_closes() {
    let mut rig = Rig::new("miso 0.3.0");
    let before = rig.harness.model.published_session();
    present_question(&mut rig.harness.model);

    rig.reconnect_to("0.3.0+new");
    rig.settle();
    assert_eq!(rig.execs(), 0);

    rig.harness.model.publish(before);
    rig.relaunch();
}

#[test]
fn a_submitted_prompt_not_yet_answered_delays_the_relaunch() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.reconnect_to("0.3.0+new");
    rig.type_draft("hi", 2);
    rig.harness.model.submit_composer("hi".into());

    rig.settle();
    assert_eq!(rig.execs(), 0);

    let [Action::SubmitComposer { submission_id, .. }] = rig.harness.commands()[..] else {
        panic!("expected one submission");
    };
    rig.harness.model.accept_submission(
        &rig.harness.commands_rx,
        submission_id,
        miso_core::protocol::Outcome::UserTurn,
    );
    rig.relaunch();
    assert_eq!(
        rig.execed.borrow()[0].json["composer"]["drafts"],
        serde_json::json!([])
    );
}

/// A relaunch connects, which would start the Daemon the user stopped.
#[test]
fn a_stop_holds_the_relaunch_until_a_prompt_wakes_the_daemon() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.warm();
    rig.reconnect_to("0.3.0+new");
    rig.stop_daemon();

    rig.settle();
    assert_eq!(rig.execs(), 0);

    rig.wake_on("0.3.0+new");
    accept(&mut rig);
    rig.relaunch();
}

#[test]
fn a_wake_onto_another_build_relaunches_once_the_prompt_is_answered() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.warm();
    rig.stop_daemon();

    rig.wake_on("0.3.0+new");
    rig.settle();
    assert_eq!(rig.execs(), 0);

    accept(&mut rig);
    rig.relaunch();
    let drafts = &rig.execed.borrow()[0].json["composer"]["drafts"];
    assert_eq!(drafts, &serde_json::json!([]));
}

#[test]
fn a_wake_refused_as_too_old_relaunches_with_the_draft() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.stop_daemon();
    rig.wire().refuses_wake_as_too_old();
    rig.type_draft("hi", 2);

    rig.harness.model.submit_composer("hi".into());
    rig.relaunch();

    let drafts = &rig.execed.borrow()[0].json["composer"]["drafts"];
    assert_eq!(drafts[0]["text"], "hi");
}

/// Answers the submission of "hi", which was sent once.
fn accept(rig: &mut Rig) {
    let sent = rig.harness.commands();
    let [Action::SubmitComposer { submission_id, .. }] = sent[..] else {
        panic!("expected one submission: {sent:?}");
    };
    rig.harness.model.accept_submission(
        &rig.harness.commands_rx,
        submission_id,
        miso_core::protocol::Outcome::UserTurn,
    );
}

#[test]
fn a_prompt_the_drop_left_unanswered_is_handed_over_as_a_draft() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("hi", 2);
    rig.harness.model.submit_composer("hi".into());

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    let handover = &rig.execed.borrow()[0].json;
    assert_eq!(handover["composer"]["drafts"][0]["text"], "hi");
    assert_eq!(handover["prompt_in_doubt"], true);
}

#[test]
fn a_handover_file_that_cannot_be_written_means_no_relaunch() {
    let mut rig = Rig::new("miso 0.3.0");
    std::fs::write(rig.dir.path().join("run"), "in the way").unwrap();
    rig.type_draft("unsent", 2);

    rig.reconnect_to("0.3.0+new");
    rig.run_until(|rig| rig.harness.model.turn_summary() != TurnSummary::Idle);
    rig.settle();

    assert_eq!(rig.execs(), 0);
    assert_eq!(rig.terminal().suspends, 0);
    assert_eq!(rig.harness.model.composer_text(), "unsent");
    let frame = rig.harness.frame();
    assert!(frame.contains("could not keep the drafts"), "{frame}");
}

#[test]
fn a_binary_that_cannot_run_is_not_relaunched_onto_and_says_why() {
    let mut rig = Rig::new("not miso");

    rig.reconnect_to("0.3.0+new");
    rig.run_until(|rig| rig.harness.model.turn_summary() != TurnSummary::Idle);

    assert_eq!(rig.execs(), 0);
    let frame = rig.harness.frame();
    assert!(frame.contains("could not relaunch"), "{frame}");
}

#[test]
fn refused_as_too_old_with_an_unchanged_binary_keeps_the_error_and_the_drafts() {
    let mut rig = Rig::new("miso 0.2.0");
    rig.type_draft("unsent", 2);

    rig.refused_as_too_old();
    rig.run_until(|rig| rig.harness.model.agent.borrow().is_closed());

    assert_eq!(rig.execs(), 0);
    assert_eq!(rig.harness.model.composer_text(), "unsent");
    let frame = rig.harness.frame();
    assert!(frame.contains("too old"), "{frame}");
    assert!(!rig.harness.model.quit());
}

#[test]
fn refused_as_too_old_relaunches_past_an_open_question() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("unsent", 2);
    present_question(&mut rig.harness.model);

    rig.refused_as_too_old();
    rig.relaunch();

    let tried = &rig.execed.borrow()[0].json["tried"];
    assert_eq!(tried, &serde_json::json!([{ "Refused": "0.3.0" }]));
}

#[test]
fn a_refusal_already_relaunched_for_is_not_relaunched_for_again() {
    let mut rig = Rig::taking_over("miso 0.3.0", |dir| {
        Some(handed(dir, r#""tried":[{"Refused":"0.3.0"}]"#))
    });

    rig.refused_as_too_old();
    rig.run_until(|rig| rig.harness.model.agent.borrow().is_closed());

    assert_eq!(rig.execs(), 0);
    assert!(rig.harness.model.agent.borrow().is_closed());
}

const DRAFT: &str = r#""composer":{"drafts":[{"text":"unsent","cursor":2}]}"#;

#[test]
fn a_takeover_deletes_the_file_only_once_its_drafts_are_drawn() {
    for fail_draw in [true, false] {
        let mut rig = Rig::taking_over("miso 0.3.0", |dir| Some(handed(dir, DRAFT)));
        let file = rig.dir.path().join("handover.json");
        assert_eq!(rig.harness.model.composer_text(), "unsent");
        rig.harness.model.terminal.as_mut().unwrap().fail_draw = fail_draw;
        let quit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        rig.harness.model.set_external_quit(quit);

        let ran = rig.harness.model.run_loop();

        assert_eq!(ran.is_err(), fail_draw);
        assert_eq!(file.exists(), fail_draw, "kept while nothing is drawn");
        if !fail_draw {
            let frame = rig.harness.frame();
            assert!(frame.contains("Updated to miso 0.3.0"), "{frame}");
        }
    }
}

#[test]
fn a_takeover_whose_version_did_not_rise_says_it_restarted() {
    let dir = TempDir::new().unwrap();
    let Restored::Drafts { handover, .. } = handed(dir.path(), DRAFT) else {
        panic!("drafts");
    };

    let notice = handover.notice(&version("0.2.0+a"), &version("0.2.0+b"));

    assert_eq!(notice, "Restarted on miso 0.2.0+b");
}

#[test]
fn a_file_that_is_not_a_handover_is_left_as_it_is() {
    for contents in ["{", "{}", r#"{"name":"x","version":"1.0.0"}"#] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("package.json");
        std::fs::write(&path, contents).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert!(Handover::read(&path).is_none(), "{contents}");

        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "{contents}");
    }
}

#[test]
fn an_unreadable_handover_is_named_and_kept() {
    let mut kept = PathBuf::new();
    let mut rig = Rig::taking_over("miso 0.3.0", |dir| {
        kept = dir.join("relaunch.json");
        std::fs::write(&kept, "from a newer miso").unwrap();
        Some(Restored::Unreadable { path: kept.clone() })
    });

    rig.harness.model.draw();
    rig.harness.model.finish_takeover();

    let frame = rig.harness.frame();
    assert!(frame.contains("could not read the drafts"), "{frame}");
    // The path wraps.
    let unwrapped: String = frame.split_whitespace().collect();
    assert!(unwrapped.contains(&kept.display().to_string()), "{frame}");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "from a newer miso");
}

#[test]
fn refused_as_too_old_with_an_older_binary_does_not_relaunch() {
    let mut rig = Rig::new("miso 0.1.9");

    rig.refused_as_too_old();
    rig.run_until(|rig| rig.harness.model.agent.borrow().is_closed());

    assert_eq!(rig.execs(), 0);
    assert!(rig.harness.model.agent.borrow().is_closed());
}

#[test]
fn a_binary_that_does_not_take_a_handover_is_not_relaunched_onto() {
    let mut rig = Rig::new("miso 0.3.0");
    // As an older build answers an option it does not know.
    script(
        rig.dir.path(),
        "[ \"$1\" = --relaunched ] && exit 2\necho 'miso 0.3.0'",
    );

    rig.reconnect_to("0.3.0+new");
    rig.run_until(|rig| rig.harness.model.turn_summary() != TurnSummary::Idle);

    assert_eq!(rig.execs(), 0);
    let frame = rig.harness.frame();
    assert!(frame.contains("could not relaunch"), "{frame}");
}

#[test]
fn a_terminal_that_cannot_be_taken_back_keeps_the_file_and_names_the_command() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.harness.model.terminal.as_mut().unwrap().fail_resume = true;
    rig.type_draft("unsent", 2);
    rig.reconnect_to("0.3.0+new");

    let started = Instant::now();
    let error = loop {
        if let Err(error) = rig.harness.model.relaunch_step() {
            break error;
        }
        assert!(started.elapsed() < PATIENCE, "no error");
        std::thread::sleep(Duration::from_millis(2));
    };

    let file = rig.execed.borrow()[0].path.clone();
    assert!(file.exists());
    let exe = rig.dir.path().join("miso");
    let command = format!("{} --relaunched {}", exe.display(), file.display());
    assert!(error.to_string().contains(&command), "{error}");
}

#[test]
fn the_restored_turns_already_inserted_are_handed_over_and_taken_over() {
    let session = uuid::Uuid::new_v4();
    let turn = miso_core::types::TurnId::new_v4();
    let mut rig = Rig::new("miso 0.3.0");
    let restored = miso_core::types::RestoredUserTurn {
        turn_id: turn,
        items: vec!["restored".into()],
    };
    {
        let mut agent = rig.harness.model.agent.borrow_mut();
        agent.offer_restorations(session, [&restored]);
        agent.take_restorations();
    }

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    let inserted = rig.execed.borrow()[0].json["inserted"].clone();
    assert_eq!(inserted, serde_json::json!([[session, turn]]));
    let next = Rig::taking_over("miso 0.3.0", |dir| {
        Some(handed(dir, &format!(r#""inserted":{inserted}"#)))
    });
    let agent = next.harness.model.agent.borrow();
    assert_eq!(agent.inserted_restorations(), [(session, turn)]);
}

#[test]
fn the_verbosity_and_theme_are_handed_over() {
    let mut rig = Rig::new("miso 0.3.0");
    {
        let mut ui = rig.harness.model.ui.borrow_mut();
        ui.dispatch(UiAction::ToggleVerbosity);
        ui.dispatch(UiAction::Theme(miso_core::config::ThemeName::Dracula));
    }

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    let handover = &rig.execed.borrow()[0].json;
    assert_eq!(handover["verbosity"], "verbose");
    assert_eq!(handover["theme"], "dracula");
}

/// A terminal with one key read and not applied.
struct OneKey(Option<Key>);

impl Poll<NoUserEvent> for OneKey {
    fn poll(&mut self) -> PortResult<Option<Event<NoUserEvent>>> {
        Ok(self.0.take().map(|code| {
            Event::Keyboard(KeyEvent {
                code,
                modifiers: KeyModifiers::NONE,
            })
        }))
    }
}

struct NoEditor;

impl Editor for NoEditor {
    fn edit(
        &mut self,
        _path: &Path,
        _waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn a_key_already_read_is_applied_before_the_drafts_are_kept() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("ab", 2);
    rig.harness.model.editor = Some(ExternalEditor::new(
        NoEditor,
        InputGate::default(),
        EventListenerCfg::default,
    ));
    rig.harness.frame();
    let listener = EventListenerCfg::default().add_port(
        Box::new(OneKey(Some(Key::Char('c')))),
        Duration::ZERO,
        1,
    );
    rig.harness.model.app.restart_listener(listener).unwrap();

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    assert_eq!(
        rig.execed.borrow()[0].json["composer"]["drafts"][0]["text"],
        "abc"
    );
}

#[test]
fn a_signal_to_quit_that_arrives_as_the_relaunch_starts_stops_it() {
    let mut rig = Rig::new("miso 0.3.0");
    let quit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    rig.harness.model.set_external_quit(quit);
    rig.warm();

    rig.reconnect_to("0.3.0+new");
    rig.settle();

    assert_eq!(rig.execs(), 0);
    assert_eq!(rig.terminal().suspends, 0);
}

/// On Linux the last copy is gone with the process unless the clipboard is let go first.
#[test]
fn the_clipboard_is_let_go_before_the_exec() {
    let mut rig = Rig::new("miso 0.3.0");
    let dropped = Rc::new(std::cell::Cell::new(false));
    *rig.harness.model.clipboard.borrow_mut() = Some(Box::new(super::clipboard::Fake {
        finished: Vec::new(),
        dropped: dropped.clone(),
    }));
    let seen = dropped.clone();
    let at_exec = Rc::new(std::cell::Cell::new(false));
    let then = at_exec.clone();
    rig.harness.model.relauncher_mut().exec = Box::new(move |_, _| {
        then.set(seen.get());
        std::io::Error::other("exec refused")
    });

    rig.reconnect_to("0.3.0+new");
    rig.run_until(|_| dropped.get());
    rig.settle();

    assert!(at_exec.get());
}

/// Enter that was read before input stopped submits: its text would come back as a draft and be
/// sent twice.
#[test]
fn a_submit_already_read_holds_the_relaunch_until_it_is_answered() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("hi", 2);
    rig.harness.model.editor = Some(ExternalEditor::new(
        NoEditor,
        InputGate::default(),
        EventListenerCfg::default,
    ));
    rig.harness.frame();
    let listener =
        EventListenerCfg::default().add_port(Box::new(OneKey(Some(Key::Enter))), Duration::ZERO, 1);
    rig.harness.model.app.restart_listener(listener).unwrap();
    rig.warm();

    rig.reconnect_to("0.3.0+new");
    rig.settle();
    assert_eq!(rig.execs(), 0);

    let [.., Action::SubmitComposer { submission_id, .. }] = rig.harness.commands()[..] else {
        panic!("expected a submission");
    };
    rig.harness.model.accept_submission(
        &rig.harness.commands_rx,
        submission_id,
        miso_core::protocol::Outcome::UserTurn,
    );
    rig.relaunch();
    assert_eq!(
        rig.execed.borrow()[0].json["composer"]["drafts"],
        serde_json::json!([])
    );
}

#[test]
fn the_command_that_restores_the_drafts_is_quoted_for_the_shell() {
    let command = crate::realm::relaunch::resume_command(
        Path::new("/opt/my miso/miso"),
        Path::new("/run/o'brien.json"),
    );

    assert_eq!(
        command,
        r"'/opt/my miso/miso' --relaunched '/run/o'\''brien.json'"
    );
}
