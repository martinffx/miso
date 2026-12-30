//! A panic at the byte level: the report comes after the terminal is given back, once. The
//! panic hook is process-wide, so each case runs in its own process.

use super::*;
use crate::realm::crash::{CrashReports, flush_log_with};
use std::io::Read;
use std::process::ExitStatus;
use std::sync::Mutex;
use tracing_appender::non_blocking::WorkerGuard;

const LOG: &str = "MISO_CRASH_LOG";

static GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);

fn flush() {
    drop(GUARD.lock().unwrap().take());
}

/// A log that is slow to write: a line is there only if something waited for it.
struct SlowFile(std::fs::File);

impl Write for SlowFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        std::thread::sleep(std::time::Duration::from_millis(100));
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// What a child does first: logs to the file the parent reads, and installs the hook.
fn install() -> CrashReports {
    let file = std::fs::File::create(std::env::var_os(LOG).unwrap()).unwrap();
    let (writer, guard) = tracing_appender::non_blocking(SlowFile(file));
    *GUARD.lock().unwrap() = Some(guard);
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .init();
    flush_log_with(flush);
    CrashReports::install()
}

fn fullscreen() -> RealmTerminal {
    let screen = Screen {
        size: || Ok((40, 10)),
        cursor: || Ok((0, 0)),
    };
    RealmTerminal::fullscreen(io::stdout, screen, true).unwrap()
}

/// A terminal held as the process's own is, so `restore_terminal_modes` reaches it, on a stdout
/// that is a file and with no raw mode to touch.
fn process_terminal() -> RealmTerminal {
    let screen = Screen {
        size: || Ok((40, 10)),
        cursor: || Ok((0, 0)),
    };
    let tty = Tty {
        held: &PROCESS_MODES,
        enable_raw: || Ok(()),
        disable_raw: || Ok(()),
        discard_input: || (),
    };
    RealmTerminal::take_over(io::stdout, screen, true, tty).unwrap()
}

/// Runs `run` on a thread named as the one that panics, and says whether it did.
fn on_thread(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .unwrap()
        .join()
        .is_err()
}

/// Past libtest's capture, to sit among the terminal's bytes.
fn mark(text: &str) {
    let mut out = io::stdout();
    out.write_all(text.as_bytes()).unwrap();
    out.flush().unwrap();
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn the_ui_thread_child() {
    let reports = install();
    let panicked = on_thread("ui", || {
        let _terminal = fullscreen();
        panic!("boom");
    });
    mark("<joined>");
    drop(reports);
    assert!(panicked);
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn another_thread_child() {
    let reports = install();
    let terminal = fullscreen();
    assert!(on_thread("worker", || panic!("boom")));
    mark("<drawn>");
    drop(terminal);
    drop(reports);
    // As `main` does on its way out.
    flush();
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn a_panic_while_panicking_child() {
    struct PanicsOnDrop;
    impl Drop for PanicsOnDrop {
        fn drop(&mut self) {
            panic!("second");
        }
    }
    let _reports = install();
    on_thread("ui", || {
        let _terminal = fullscreen();
        let _second = PanicsOnDrop;
        panic!("first");
    });
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn a_panic_while_suspended_child() {
    let reports = install();
    assert!(on_thread("ui", || {
        let mut terminal = process_terminal();
        terminal.suspend().unwrap();
        mark("<suspended>");
        panic!("boom");
    }));
    drop(reports);
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn a_quit_while_suspended_child() {
    let _reports = install();
    let mut terminal = process_terminal();
    terminal.suspend().unwrap();
    mark("<suspended>");
    terminal.restore().unwrap();
    drop(terminal);
}

/// What `hard_exit` does on a second signal, from a thread that does not hold the screen.
fn hard_exit_from_another_thread() {
    assert!(!on_thread("signal", || restore_terminal_modes().unwrap()));
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn a_signal_while_suspended_child() {
    let _reports = install();
    let mut terminal = process_terminal();
    terminal.suspend().unwrap();
    mark("<suspended>");
    hard_exit_from_another_thread();
    terminal.resume().unwrap();
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn a_signal_child() {
    let _reports = install();
    let terminal = process_terminal();
    hard_exit_from_another_thread();
    mark("<exited>");
    drop(terminal);
}

struct Ran {
    status: ExitStatus,
    /// Stdout and stderr as one stream, in the order written.
    shell: String,
    log: String,
}

fn run(child: &str, backtrace: bool) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let shell = dir.path().join("shell");
    let log = dir.path().join("log");
    let out = std::fs::File::create(&shell).unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", "--nocapture", "--quiet"])
        .arg(format!("realm::terminal::crash_tests::{child}"))
        .env(LOG, &log)
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LIB_BACKTRACE")
        .stdout(out.try_clone().unwrap())
        .stderr(out);
    if backtrace {
        command.env("RUST_BACKTRACE", "1");
    }
    let status = command.status().unwrap();
    let read = |path| {
        let mut text = String::new();
        std::fs::File::open(path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .unwrap();
        text
    };
    Ran {
        status,
        shell: read(&shell),
        log: read(&log),
    }
}

/// The last thing giving the terminal back writes: the cursor shown in its own shape after the alternate screen is
/// left and paste is off.
const GIVEN_BACK: &str = "\x1b[?1049l\x1b[?2004l\x1b[0 q\x1b[?25h";
const HERE: &str = "crates/ui/app/src/realm/terminal/crash_tests.rs:";

fn at(shell: &str, text: &str) -> usize {
    shell
        .find(text)
        .unwrap_or_else(|| panic!("no {text:?} in {shell:?}"))
}

#[test]
fn a_ui_panic_is_reported_once_after_the_terminal_is_given_back() {
    let ran = run("the_ui_thread_child", false);

    assert!(ran.status.success(), "{}", ran.shell);
    let report = format!("thread 'ui' panicked at {HERE}");
    assert!(at(&ran.shell, GIVEN_BACK) < at(&ran.shell, &report));
    assert_eq!(ran.shell.matches("boom").count(), 1, "{:?}", ran.shell);
    assert!(ran.shell.contains("RUST_BACKTRACE=1"), "{:?}", ran.shell);
    // Dropping the terminal as the panic unwinds writes none of it again, which would move the
    // cursor back over the report.
    assert_eq!(
        ran.shell.matches("\x1b[?1049l").count(),
        1,
        "{:?}",
        ran.shell
    );
    assert_eq!(
        ran.shell.matches("\x1b[?1000l").count(),
        1,
        "{:?}",
        ran.shell
    );
    for text in ["ERROR", report.as_str(), "boom"] {
        assert!(ran.log.contains(text), "{text:?} not in {:?}", ran.log);
    }
}

#[test]
fn the_report_has_a_backtrace_when_the_environment_asks() {
    let ran = run("the_ui_thread_child", true);

    assert!(at(&ran.shell, GIVEN_BACK) < at(&ran.shell, "stack backtrace:"));
    assert!(ran.log.contains("stack backtrace:"), "{:?}", ran.log);
}

#[test]
fn a_panic_that_leaves_the_ui_running_is_reported_after_quit() {
    let ran = run("another_thread_child", false);

    assert!(ran.status.success(), "{}", ran.shell);
    let report = format!("thread 'worker' panicked at {HERE}");
    assert!(at(&ran.shell, "<drawn>") < at(&ran.shell, GIVEN_BACK));
    assert!(at(&ran.shell, GIVEN_BACK) < at(&ran.shell, &report));
    assert_eq!(ran.shell.matches("boom").count(), 1, "{:?}", ran.shell);
    assert!(ran.log.contains(&report), "{:?}", ran.log);
}

#[test]
fn a_panic_while_panicking_aborts_with_the_terminal_given_back_and_the_log_written() {
    let ran = run("a_panic_while_panicking_child", false);

    assert!(!ran.status.success());
    assert!(at(&ran.shell, GIVEN_BACK) < at(&ran.shell, "first"));
    assert!(at(&ran.shell, "first") < at(&ran.shell, "second"));
    assert!(ran.log.contains("first"), "{:?}", ran.log);
}

#[test]
fn no_way_out_writes_to_the_screen_of_a_suspended_terminal() {
    for child in [
        "a_panic_while_suspended_child",
        "a_quit_while_suspended_child",
        "a_signal_while_suspended_child",
    ] {
        let ran = run(child, false);

        assert!(ran.status.success(), "{child}: {}", ran.shell);
        let suspended = at(&ran.shell, "<suspended>");
        assert!(at(&ran.shell, GIVEN_BACK) < suspended, "{child}");
        let after = &ran.shell[suspended..];
        assert!(!after.contains('\x1b'), "{child}: {after:?}");
    }
}

#[test]
fn a_hard_exit_from_another_thread_gives_the_terminal_back_once() {
    let ran = run("a_signal_child", false);

    assert!(ran.status.success(), "{}", ran.shell);
    assert!(at(&ran.shell, GIVEN_BACK) < at(&ran.shell, "<exited>"));
    assert_eq!(
        ran.shell.matches("\x1b[?1049l").count(),
        1,
        "{:?}",
        ran.shell
    );
    assert_eq!(ran.shell.matches("\x1b[<1u").count(), 1, "{:?}", ran.shell);
}

/// Reads what a key at the terminal now gets Miso: all that is there once `last` is.
fn read_to(last: u8) -> Vec<u8> {
    let mut read = Vec::new();
    while read.last() != Some(&last) {
        let mut bytes = [0u8; 16];
        // SAFETY: `bytes` is valid for its length.
        let count = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
        assert!(count > 0, "{}", io::Error::last_os_error());
        read.extend_from_slice(&bytes[..count.unsigned_abs()]);
    }
    read
}

#[test]
#[ignore = "run by the tests below, in its own process"]
fn typed_but_not_read_child() {
    let _reports = install();
    let (mut master, mut slave) = (0, 0);
    // SAFETY: both are valid for a descriptor; the rest asks for the defaults.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0);
    // SAFETY: `slave` is open, and this process has no other use for its stdin.
    assert_eq!(unsafe { libc::dup2(slave, 0) }, 0);
    let type_in = |key: u8| {
        // SAFETY: one byte from a valid pointer to the open master.
        assert_eq!(
            unsafe { libc::write(master, (&raw const key).cast(), 1) },
            1
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let screen = Screen {
        size: || Ok((40, 10)),
        cursor: || Ok((0, 0)),
    };

    // Typed while Miso was starting: it is Miso's.
    type_in(b'a');
    let mut terminal = RealmTerminal::take_over(io::sink, screen, false, Tty::PROCESS).unwrap();
    type_in(b'b');
    assert_eq!(read_to(b'b'), b"ab");

    // A line typed for the editor and not ended: it is not.
    terminal.suspend().unwrap();
    type_in(b'1');
    terminal.resume().unwrap();
    type_in(b'c');
    assert_eq!(read_to(b'c'), b"c");
}

#[test]
fn a_resume_drops_what_was_typed_for_the_other_program() {
    let ran = run("typed_but_not_read_child", false);

    assert!(ran.status.success(), "{}", ran.shell);
}
