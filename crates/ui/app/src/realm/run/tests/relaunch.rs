//! The relaunch through the Runtime, with a fake Daemon connection, a fake terminal and a fake
//! exec. The binary on disk is a script that answers `--version`.

use super::*;
use crate::realm::editor::{Editor, ExternalEditor};
use crate::realm::frame_clock::InputGate;
use crate::realm::relaunch::{Handover, Relaunch, Restored};
use miso_client::{Inbound, Snapshot};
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

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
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

/// A binary that says it is `answer`. A child writes it, so that no test thread ever holds it
/// open for writing (`ETXTBSY`).
fn binary(dir: &Path, answer: &str) -> PathBuf {
    let path = dir.join("miso");
    let written = std::process::Command::new("sh")
        .args([
            "-c",
            r#"printf '#!/bin/sh\necho "%s"\n' "$1" > "$2" && chmod 755 "$2""#,
        ])
        .args(["sh", answer])
        .arg(&path)
        .status()
        .unwrap();
    assert!(written.success());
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
        let session = self.harness.model.root().unwrap();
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

    /// Runs the loop's relaunch step until `done`, or long enough for the binary to have answered.
    fn run_until(&mut self, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) && started.elapsed() < Duration::from_secs(10) {
            self.harness.model.draw();
            self.harness.model.relaunch_step().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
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
    let name = format!("relaunch-{}.json", std::process::id());
    assert_eq!(execed[0].path.file_name().unwrap(), name.as_str());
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
        let path = dir.join("handover.json");
        let json = r#"{"tried":[{"Daemon":"0.4.0+b"}]}"#;
        miso_core::fs_private::replace_private_file(&path, json.as_bytes()).unwrap();
        Some(Restored {
            handover: Handover::read(&path).unwrap(),
            path,
            notice: String::new(),
        })
    });

    rig.reconnect_to("0.4.0+b");
    rig.settle();

    assert_eq!(rig.execs(), 0);
}

#[test]
fn an_open_question_delays_the_relaunch_until_it_closes() {
    let mut rig = Rig::new("miso 0.3.0");
    let before = rig.harness.model.root().unwrap();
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

#[test]
fn a_prompt_the_drop_left_unanswered_is_handed_over_as_a_draft() {
    let mut rig = Rig::new("miso 0.3.0");
    rig.type_draft("hi", 2);
    rig.harness.model.submit_composer("hi".into());

    rig.reconnect_to("0.3.0+new");
    rig.relaunch();

    assert_eq!(
        rig.execed.borrow()[0].json["composer"]["drafts"][0]["text"],
        "hi"
    );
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
        let path = dir.join("handover.json");
        let json = r#"{"tried":[{"Refused":"0.3.0"}]}"#;
        miso_core::fs_private::replace_private_file(&path, json.as_bytes()).unwrap();
        Some(Restored {
            handover: Handover::read(&path).unwrap(),
            path,
            notice: String::new(),
        })
    });

    rig.refused_as_too_old();
    rig.run_until(|rig| rig.harness.model.agent.borrow().is_closed());

    assert_eq!(rig.execs(), 0);
    assert!(rig.harness.model.agent.borrow().is_closed());
}

#[test]
fn a_takeover_restores_the_drafts_then_says_so_and_deletes_the_file() {
    let mut file = PathBuf::new();
    let mut rig = Rig::taking_over("miso 0.3.0", |dir| {
        let path = dir.join("handover.json");
        let json = r#"{"composer":{"drafts":[{"text":"unsent","cursor":2}]},"version":"0.2.0"}"#;
        miso_core::fs_private::replace_private_file(&path, json.as_bytes()).unwrap();
        file = path.clone();
        let handover = Handover::read(&path).unwrap();
        let notice = handover.notice(&version("0.3.0+new"), &version("0.3.0+new"));
        Some(Restored {
            handover,
            path,
            notice,
        })
    });
    assert_eq!(rig.harness.model.composer_text(), "unsent");
    assert!(file.exists(), "not before it is drawn");

    rig.harness.model.draw();
    rig.harness.model.finish_takeover();

    assert!(!file.exists());
    let frame = rig.harness.frame();
    assert!(frame.contains("Updated to miso 0.3.0"), "{frame}");
}

#[test]
fn a_takeover_whose_version_did_not_rise_says_it_restarted() {
    let handover = Handover::default();

    let notice = handover.notice(&version("0.2.0+a"), &version("0.2.0+b"));

    assert_eq!(notice, "Restarted on miso 0.2.0+b");
}

#[test]
fn an_unreadable_handover_is_left_where_it_is() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("handover.json");
    std::fs::write(&path, "{").unwrap();

    assert!(Handover::read(&path).is_none());
    assert!(path.exists());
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
