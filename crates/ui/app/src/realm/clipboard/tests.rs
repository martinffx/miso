//! The clipboard against a fake system and a captured terminal: neither the machine's clipboard
//! nor its tmux nor its environment is touched.

use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What the fake system was asked to do.
#[derive(Default)]
struct Log {
    copied: Vec<String>,
    /// The HTML that came with each copy.
    html: Vec<Option<String>>,
    tmux: Vec<(Vec<String>, String)>,
    handed_over: bool,
}

struct FakeSystem {
    log: Arc<Mutex<Log>>,
    native: Result<(), String>,
    /// What each tmux command prints, by its name; a command not named fails.
    tmux: HashMap<&'static str, &'static str>,
    /// A copy waits here until the sender is dropped.
    stuck: Option<mpsc::Receiver<()>>,
}

impl FakeSystem {
    fn new() -> (Self, Arc<Mutex<Log>>) {
        let log = Arc::default();
        let system = Self {
            log: Arc::clone(&log),
            native: Ok(()),
            tmux: HashMap::new(),
            stuck: None,
        };
        (system, log)
    }

    /// A tmux whose client takes the clipboard.
    fn with_tmux(mut self) -> Self {
        self.tmux = HashMap::from([
            ("show-options", "external\n"),
            ("display-message", "$3\n"),
            (
                "list-clients",
                "10 /dev/ttys001\n30 /dev/ttys003\n20 /dev/ttys002\n",
            ),
            (
                "show-messages",
                "  193: Ms: (string) \\033]52;%p1%s;%p2%s\\a\n",
            ),
            ("load-buffer", ""),
        ]);
        self
    }
}

impl System for FakeSystem {
    fn set_text(&mut self, text: &str, html: Option<&str>) -> Result<(), String> {
        if let Some(stuck) = &self.stuck {
            let _ = stuck.recv();
        }
        let mut log = self.log.lock().unwrap();
        log.copied.push(text.into());
        log.html.push(html.map(String::from));
        drop(log);
        self.native.clone()
    }

    fn tmux(&mut self, args: &[&str], input: &str) -> Result<String, String> {
        let args_owned = args.iter().map(ToString::to_string).collect();
        self.log
            .lock()
            .unwrap()
            .tmux
            .push((args_owned, input.into()));
        self.tmux
            .get(args[0])
            .map(ToString::to_string)
            .ok_or_else(|| "tmux failed".into())
    }
}

impl Drop for FakeSystem {
    fn drop(&mut self) {
        // A handover takes a moment, which quit must sit out.
        std::thread::sleep(Duration::from_millis(30));
        self.log.lock().unwrap().handed_over = true;
    }
}

fn next(worker: &mut ClipboardWorker) -> Vec<Delivery> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let finished = worker.finished();
        if !finished.is_empty() {
            return finished;
        }
        assert!(Instant::now() < deadline, "the copy never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A copy of what has no formatting.
fn plain(text: &str) -> Copied {
    Copied {
        text: text.into(),
        markdown: None,
    }
}

/// How copying `text` on `route` ended, and what the terminal was sent.
fn copy(route: Route, system: FakeSystem, text: &str) -> (CopyOutcome, Vec<String>) {
    copy_of(route, system, plain(text))
}

fn copy_of(route: Route, system: FakeSystem, copied: Copied) -> (CopyOutcome, Vec<String>) {
    let mut worker = ClipboardWorker::new(route, system);
    let id = worker.copy(copied);
    let delivery = next(&mut worker).remove(0);
    let mut written = Vec::new();
    let result = delivery.settle(|sequence| {
        written.push(sequence.to_string());
        Ok(())
    });
    assert_eq!(result.id, id);
    (result.outcome, written)
}

fn tmux() -> Route {
    Route::Tmux {
        pane: Some("%7".into()),
    }
}

fn without_display() -> (FakeSystem, Arc<Mutex<Log>>) {
    let (mut system, log) = FakeSystem::new();
    system.native = Err("no display".into());
    (system, log)
}

const OSC52_HELLO: &str = "\x1b]52;c;aGVsbG8=\x07";
const PASSTHROUGH_HELLO: &str = "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\";

#[test]
fn the_route_is_read_from_the_environment() {
    let route =
        |names: &[&str]| Route::parse(|name| names.contains(&name).then(|| OsString::from("%7")));

    assert_eq!(route(&[]), Route::Local);
    assert_eq!(route(&["SSH_TTY"]), Route::Ssh);
    assert_eq!(route(&["SSH_CONNECTION"]), Route::Ssh);
    assert_eq!(route(&["TMUX", "TMUX_PANE"]), tmux());
    assert_eq!(route(&["TMUX", "TMUX_PANE", "SSH_TTY"]), tmux());
    assert_eq!(route(&["TMUX"]), Route::Tmux { pane: None });
}

#[test]
fn a_local_copy_goes_to_the_system_clipboard_alone() {
    let (system, log) = FakeSystem::new();

    let ended = copy(Route::Local, system, "hello");

    assert_eq!(ended, (CopyOutcome::Copied, vec![]));
    assert_eq!(log.lock().unwrap().copied, ["hello"]);
    assert!(log.lock().unwrap().tmux.is_empty());
}

#[test]
fn markdown_is_written_as_html_beside_the_text_and_plain_text_alone() {
    let (system, log) = FakeSystem::new();
    let mut worker = ClipboardWorker::new(Route::Local, system);

    worker.copy(Copied {
        text: "bold".into(),
        markdown: Some("**bold**".into()),
    });
    next(&mut worker);
    worker.copy(plain("**typed**"));
    next(&mut worker);

    let log = log.lock().unwrap();
    assert_eq!(log.copied, ["bold", "**typed**"]);
    assert_eq!(
        log.html,
        [Some("<p><strong>bold</strong></p>\n".to_string()), None]
    );
}

#[test]
fn over_ssh_and_in_tmux_only_the_text_is_sent_and_only_it_counts_to_the_limit() {
    let formatted = || Copied {
        text: "hello".into(),
        markdown: Some(format!(
            "**hello**\n\n<!--{}-->",
            "x".repeat(TERMINAL_LIMIT)
        )),
    };

    let (system, _log) = without_display();
    let ended = copy_of(Route::Ssh, system, formatted());
    assert_eq!(
        ended,
        (CopyOutcome::SentToTerminal, vec![OSC52_HELLO.to_string()])
    );

    let (system, log) = without_display();
    let ended = copy_of(tmux(), system.with_tmux(), formatted());
    assert_eq!(ended, (CopyOutcome::SentToTerminal, vec![]));
    assert_eq!(log.lock().unwrap().tmux.last().unwrap().1, "hello");
}

#[test]
fn a_local_copy_the_system_refuses_fails_with_its_reason() {
    let (system, _log) = without_display();

    let ended = copy(Route::Local, system, "hello");

    assert_eq!(ended, (CopyOutcome::Failed("no display".into()), vec![]));
}

#[test]
fn over_ssh_the_terminal_is_sent_the_text_as_well() {
    let (system, log) = FakeSystem::new();
    let ended = copy(Route::Ssh, system, "hello");
    assert_eq!(ended, (CopyOutcome::Copied, vec![OSC52_HELLO.to_string()]));
    assert_eq!(log.lock().unwrap().copied, ["hello"]);

    let (system, _log) = without_display();
    let ended = copy(Route::Ssh, system, "hello");
    assert_eq!(
        ended,
        (CopyOutcome::SentToTerminal, vec![OSC52_HELLO.to_string()])
    );
}

#[test]
fn an_unknown_clipboard_error_is_told_by_its_description_alone() {
    let unknown = arboard::Error::Unknown {
        description: "no server".into(),
    };
    assert_eq!(why(unknown), "no server");

    let other = arboard::Error::ClipboardOccupied;
    assert_eq!(why(other), arboard::Error::ClipboardOccupied.to_string());
}

#[test]
fn a_terminal_write_that_fails_is_reported() {
    let delivery = Delivery {
        id: CopyId(4),
        native: Err("no display".into()),
        terminal: TerminalCopy::Write(OSC52_HELLO.into()),
    };

    let result = delivery.settle(|_| Err(io::Error::other("broken pipe")));

    assert_eq!(
        result.outcome,
        CopyOutcome::Failed("the terminal write failed: broken pipe; no display".into())
    );
}

#[test]
fn no_more_than_the_limit_is_sent_towards_a_terminal() {
    let most = "x".repeat(TERMINAL_LIMIT);
    let (system, _log) = without_display();
    let (outcome, written) = copy(Route::Ssh, system, &most);
    assert_eq!(outcome, CopyOutcome::SentToTerminal);
    assert_eq!(written.len(), 1);

    let more = "x".repeat(TERMINAL_LIMIT + 1);
    let too_large = "too large for the terminal (100001 bytes, limit 100000)";
    for route in [Route::Ssh, tmux()] {
        let (system, log) = without_display();
        let ended = copy(route, system.with_tmux(), &more);
        assert_eq!(
            ended,
            (
                CopyOutcome::Failed(format!("{too_large}; no display")),
                vec![]
            )
        );
        assert!(log.lock().unwrap().tmux.is_empty());
    }

    let (system, _log) = FakeSystem::new();
    let ended = copy(Route::Ssh, system, &more);
    assert_eq!(ended, (CopyOutcome::Copied, vec![]));
}

#[test]
fn tmux_is_given_the_text_for_its_most_recently_active_client() {
    let (system, log) = without_display();

    let ended = copy(tmux(), system.with_tmux(), "hello");

    assert_eq!(ended, (CopyOutcome::SentToTerminal, vec![]));
    let log = log.lock().unwrap();
    let commands: Vec<String> = log.tmux.iter().map(|(args, _)| args.join(" ")).collect();
    assert_eq!(
        commands,
        [
            "show-options -gv set-clipboard",
            "display-message -p -t %7 #{session_id}",
            "list-clients -t $3 -F #{client_activity} #{client_name}",
            "show-messages -T -t /dev/ttys003",
            "load-buffer -w -t /dev/ttys003 -",
        ]
    );
    assert_eq!(log.tmux.last().unwrap().1, "hello");
}

#[test]
fn when_tmux_cannot_forward_the_sequence_is_passed_through_it() {
    for (command, output) in [
        ("show-options", Some("off\n")),
        ("list-clients", Some("\n")),
        ("show-messages", Some("  193: Ms: [missing]\n")),
        ("show-messages", Some("  193: Ms: (string) \n")),
        // `None`: the command fails.
        ("show-options", None),
        ("display-message", None),
        ("load-buffer", None),
    ] {
        let (system, log) = without_display();
        let mut system = system.with_tmux();
        match output {
            Some(output) => system.tmux.insert(command, output),
            None => system.tmux.remove(command),
        };

        let ended = copy(tmux(), system, "hello");

        assert_eq!(
            ended,
            (
                CopyOutcome::SentToTerminal,
                vec![PASSTHROUGH_HELLO.to_string()]
            ),
            "{command}"
        );
        let loaded = log
            .lock()
            .unwrap()
            .tmux
            .iter()
            .any(|(args, _)| args[0] == "load-buffer");
        assert_eq!(loaded, command == "load-buffer", "{command}");
    }

    // A pane that is not named: tmux is not asked.
    let (system, log) = FakeSystem::new();
    let ended = copy(Route::Tmux { pane: None }, system.with_tmux(), "hello");
    assert_eq!(
        ended,
        (CopyOutcome::Copied, vec![PASSTHROUGH_HELLO.to_string()])
    );
    assert!(log.lock().unwrap().tmux.is_empty());
}

#[test]
fn a_stuck_copy_holds_nothing_up_and_quit_waits_only_so_long() {
    let (release, stuck) = mpsc::channel();
    let (mut system, log) = FakeSystem::new();
    system.stuck = Some(stuck);
    let mut worker = ClipboardWorker::new(Route::Local, system);

    let first = worker.copy(plain("first"));
    assert_eq!(worker.finished(), []);
    let second = worker.copy(plain("second"));
    assert_ne!(first, second);
    assert_eq!(
        worker.finished(),
        [Delivery {
            id: second,
            native: Err("the last copy has not finished".into()),
            terminal: TerminalCopy::NotAsked,
        }]
    );

    let quitting = Instant::now();
    drop(worker);
    let waited = quitting.elapsed();
    assert!(waited >= HANDOVER_WAIT, "{waited:?}");
    assert!(waited < HANDOVER_WAIT * 4, "{waited:?}");
    assert!(!log.lock().unwrap().handed_over);
    drop(release);
}

#[test]
fn the_next_copy_goes_through_once_the_last_has_ended() {
    let (system, log) = FakeSystem::new();
    let mut worker = ClipboardWorker::new(Route::Local, system);

    worker.copy(plain("first"));
    next(&mut worker);
    worker.copy(plain("second"));
    assert_eq!(next(&mut worker)[0].native, Ok(()));

    assert_eq!(log.lock().unwrap().copied, ["first", "second"]);
}

#[test]
fn a_finished_copy_is_handed_over_before_quit_goes_on() {
    let (system, log) = FakeSystem::new();
    let mut worker = ClipboardWorker::new(Route::Local, system);
    // Not waited for: quit may come before a frame has drained it.
    worker.copy(plain("hello"));

    drop(worker);

    let log = log.lock().unwrap();
    assert_eq!(log.copied, ["hello"]);
    assert!(log.handed_over);
}

/// A system whose copy takes the clipboard thread down, printing nothing.
struct Panics;

impl System for Panics {
    fn set_text(&mut self, _text: &str, _html: Option<&str>) -> Result<(), String> {
        std::panic::resume_unwind(Box::new("boom"))
    }

    fn tmux(&mut self, _args: &[&str], _input: &str) -> Result<String, String> {
        Err("tmux failed".into())
    }
}

#[test]
fn a_clipboard_thread_that_dies_fails_every_copy() {
    let mut worker = ClipboardWorker::new(Route::Local, Panics);

    for _ in 0..2 {
        let id = worker.copy(plain("hello"));
        assert_eq!(
            next(&mut worker),
            [Delivery {
                id,
                native: Err("the clipboard stopped working".into()),
                terminal: TerminalCopy::NotAsked,
            }]
        );
        assert_eq!(worker.finished(), []);
    }
}
