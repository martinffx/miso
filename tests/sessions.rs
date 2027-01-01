//! `miso sessions` as the real binary: which stored Sessions it lists, in what order, and that it
//! reads the Session Store without starting a Daemon.

#[allow(dead_code, reason = "shared with tests/daemon.rs, which uses the rest")]
#[path = "daemon/harness.rs"]
mod harness;

use harness::{Home, eventually};
use miso_core::project::{Project, SessionOrigin};
use miso_core::types::event::SessionDraft;
use miso_session::{LiveSession, SessionStore, StartupSessionMode, add_turn};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Stdio;
use uuid::Uuid;

/// What one `miso` run printed.
struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn miso_in(home: &Home, dir: &Path, args: &[&str]) -> Output {
    let output = home
        .miso_command()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run miso");
    Output {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    }
}

/// Stores a root Session launched from `dir` with one turn, as a `miso` run there leaves it, and
/// returns its id.
fn store_session(home: &Home, dir: &Path, text: &str) -> Uuid {
    let origin = SessionOrigin::from_launch(dir).expect("origin");
    let project = Project::from_origin(&origin).expect("project");
    let store = SessionStore::new(home.config_dir(), project, origin);
    let mut live = LiveSession::start_mode(store, StartupSessionMode::New).expect("a Session");
    live.change(|draft: &mut SessionDraft| {
        add_turn(draft, text);
        draft.apply_certain_decider(|s| s.record_mode("code"));
        draft.start_assistant_turn().expect("an answer starts");
    });
    live.flush_blocking_for_test()
        .expect("the Session is stored");
    live.session().id()
}

/// A directory of this home's own, to launch Sessions from.
fn directory(home: &Home, name: &str) -> std::path::PathBuf {
    let dir = home.scratch().join(name);
    std::fs::create_dir_all(&dir).expect("create the directory");
    dir
}

/// A second Session stored later than the first, so recency orders them.
fn stored_after(home: &Home, dir: &Path, text: &str) -> Uuid {
    // The log's `at` has millisecond resolution in the order it is read; a pause keeps two stores
    // from landing in the same instant.
    std::thread::sleep(std::time::Duration::from_millis(20));
    store_session(home, dir, text)
}

#[test]
fn lists_this_directorys_sessions_newest_first_with_full_ids() {
    let home = Home::new();
    let older = store_session(&home, &home.workspace, "the older prompt");
    let newer = stored_after(&home, &home.workspace, "the newer prompt");

    let output = miso_in(&home, &home.workspace, &["sessions"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    let lines: Vec<&str> = output.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", output.stdout);
    assert!(lines[0].starts_with(&newer.to_string()), "{}", lines[0]);
    assert!(lines[0].contains("just now"), "{}", lines[0]);
    assert!(lines[0].contains("the newer prompt"), "{}", lines[0]);
    assert!(lines[1].starts_with(&older.to_string()), "{}", lines[1]);
    assert!(lines[1].contains("the older prompt"), "{}", lines[1]);
    // Without `--all` the launch directory is not a column.
    let workspace = home.workspace.canonicalize().expect("canonical");
    assert!(
        !output
            .stdout
            .contains(&workspace.to_string_lossy().to_string()),
        "{}",
        output.stdout
    );
}

#[test]
fn without_all_another_directorys_sessions_are_left_out() {
    let home = Home::new();
    let here = store_session(&home, &home.workspace, "here");
    let elsewhere = directory(&home, "elsewhere");
    let there = store_session(&home, &elsewhere, "there");

    let output = miso_in(&home, &home.workspace, &["sessions"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert!(
        output.stdout.contains(&here.to_string()),
        "{}",
        output.stdout
    );
    assert!(
        !output.stdout.contains(&there.to_string()),
        "{}",
        output.stdout
    );
}

#[test]
fn all_lists_every_directory_with_its_launch_directory() {
    let home = Home::new();
    let here = store_session(&home, &home.workspace, "here");
    let elsewhere = directory(&home, "elsewhere");
    let there = stored_after(&home, &elsewhere, "there");

    let output = miso_in(&home, &home.workspace, &["sessions", "--all"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    let lines: Vec<&str> = output.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", output.stdout);
    assert!(lines[0].starts_with(&there.to_string()), "{}", lines[0]);
    let there_dir = elsewhere.canonicalize().expect("canonical");
    assert!(
        lines[0].contains(&there_dir.to_string_lossy().to_string()),
        "{}",
        lines[0]
    );
    assert!(lines[1].starts_with(&here.to_string()), "{}", lines[1]);
    let here_dir = home.workspace.canonicalize().expect("canonical");
    assert!(
        lines[1].contains(&here_dir.to_string_lossy().to_string()),
        "{}",
        lines[1]
    );
}

#[test]
fn an_invalid_miso_toml_does_not_block_the_listing() {
    let home = Home::new();
    let id = store_session(&home, &home.workspace, "a stored prompt");
    let config = home.config_dir().join("miso.toml");
    std::fs::write(&config, "mode = \"nonsense\"\nthis is not toml\n").expect("write miso.toml");

    let output = miso_in(&home, &home.workspace, &["sessions"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert!(output.stdout.contains(&id.to_string()), "{}", output.stdout);
}

#[test]
fn listing_starts_no_daemon() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");

    let output = miso_in(&home, &home.workspace, &["sessions"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert!(!home.socket().exists(), "no daemon was started");
    assert!(
        !home.socket().with_file_name("daemon.lock").exists(),
        "no daemon took the instance lock"
    );
    assert_eq!(home.proxy.connections(), 0, "no provider call was made");
}

#[test]
fn an_empty_listing_is_exit_zero_with_a_line_on_stderr() {
    let home = Home::new();

    let output = miso_in(&home, &home.workspace, &["sessions"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert!(!output.stderr.trim().is_empty(), "{}", output.stderr);
    assert!(!home.socket().exists(), "no daemon was started");
}

#[test]
fn an_empty_listing_of_every_project_is_exit_zero_too() {
    let home = Home::new();

    let output = miso_in(&home, &home.workspace, &["sessions", "--all"]);

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert!(!output.stderr.trim().is_empty(), "{}", output.stderr);
}

#[test]
fn a_closed_reader_leaves_the_listing_unharmed() {
    let home = Home::new();
    store_session(&home, &home.workspace, "the first prompt");
    stored_after(&home, &home.workspace, "the second prompt");
    let stderr = home.scratch().join("sessions.stderr");

    // Nobody is reading stdout, as when `miso sessions | head -1` has taken its line and gone.
    let mut child = home
        .miso_command()
        .arg("sessions")
        .stdin(Stdio::null())
        .stdout(closed_pipe())
        .stderr(std::fs::File::create(&stderr).expect("create the stderr file"))
        .spawn()
        .expect("spawn miso sessions");
    let status = eventually("miso sessions exits", || child.try_wait().unwrap());

    let stderr = std::fs::read_to_string(&stderr).unwrap_or_default();
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// `miso -r` with no Session id and no terminal: it says where to get an id, fails, and starts no
/// Daemon.
#[test]
fn resuming_with_no_id_and_no_terminal_says_where_to_get_one() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");

    // `output()` gives the child pipes for stdin and stdout, so neither is a terminal.
    let output = miso_in(&home, &home.workspace, &["-r"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(output.stderr.contains("miso sessions"), "{}", output.stderr);
    assert!(!output.stderr.contains("panicked"), "{}", output.stderr);
    assert!(!home.socket().exists(), "no daemon was started");
    assert!(
        !home.socket().with_file_name("daemon.lock").exists(),
        "no daemon took the instance lock"
    );
    assert_eq!(home.proxy.connections(), 0, "no provider call was made");
}

/// `miso -r` with no Session id and no stored Session: it says so and fails rather than showing an
/// empty picker, and starts no Daemon.
#[test]
fn resuming_with_no_id_and_no_sessions_says_there_are_none() {
    let home = Home::new();

    let output = miso_in(&home, &home.workspace, &["-r"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(
        output.stderr.contains("No Sessions stored"),
        "{}",
        output.stderr
    );
    assert!(!home.socket().exists(), "no daemon was started");
    assert_eq!(home.proxy.connections(), 0, "no provider call was made");
}

/// A broken `miso.toml` fails `-r` as it fails `--resume <uuid>`, before any picker opens.
#[test]
fn resuming_with_no_id_reports_a_broken_config_before_picking() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");
    let config = home.config_dir().join("miso.toml");
    std::fs::write(&config, "mode = \"nonsense\"\n").expect("write miso.toml");

    let output = miso_in(&home, &home.workspace, &["-r"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(
        output.stderr.contains("unsupported mode 'nonsense'"),
        "{}",
        output.stderr
    );
    assert!(!home.socket().exists(), "no daemon was started");
}

/// `miso -r -p hi` is a usage error: `-p` needs a Session id, and none can be picked for it.
#[test]
fn resuming_with_no_id_and_print_is_a_usage_error() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");

    let output = miso_in(&home, &home.workspace, &["-r", "-p", "hi"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(
        output.stderr.contains("-p needs a session id"),
        "{}",
        output.stderr
    );
    assert!(!home.socket().exists(), "no daemon was started");
}

/// `miso -r <not-a-uuid>` is still a usage error.
#[test]
fn resuming_with_a_bad_id_is_still_a_usage_error() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");

    let output = miso_in(&home, &home.workspace, &["-r", "not-a-uuid"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(
        output.stderr.contains("invalid value 'not-a-uuid'"),
        "{}",
        output.stderr
    );
    assert!(!home.socket().exists(), "no daemon was started");
}

/// The Session Picker on a real terminal: it lists this directory's Sessions newest first, the
/// first one highlighted, and Esc leaves with exit code 0 without starting a Daemon.
#[test]
fn the_picker_lists_this_directorys_sessions_and_esc_opens_nothing() {
    let home = Home::new();
    store_session(&home, &home.workspace, "the older prompt");
    stored_after(&home, &home.workspace, "the newer prompt");
    let mut terminal = Terminal::open(&home, &home.workspace, &["-r"], 60, 8);

    terminal.wait_for("Resume a Session");
    terminal.wait_for("> the newer prompt");
    terminal.wait_for("  the older prompt");
    let drawn = terminal.screen();
    // The newer Session is the first row under the title, the older one is under it.
    assert!(drawn[1].starts_with("> the newer prompt"), "{drawn:#?}");
    assert!(drawn[2].starts_with("  the older prompt"), "{drawn:#?}");
    assert!(drawn[1].ends_with("just now"), "{drawn:#?}");
    // Nothing has opened yet: the picker runs before Miso connects.
    assert!(!home.socket().exists(), "no daemon was started");

    terminal.type_keys("\u{1b}");
    assert_eq!(terminal.wait_exit(), Some(0));
    assert!(!home.socket().exists(), "no daemon was started");
    assert_eq!(home.proxy.connections(), 0, "no provider call was made");
}

/// The Session Picker on a real terminal: Down moves the highlight, and Enter resumes the
/// Session it marks, as `--resume <id>` does. The Daemon is the harness's, killed when it drops.
#[test]
fn the_picker_resumes_the_row_enter_chooses() {
    let home = Home::new();
    // The folder is trusted, so the resumed Session shows its Transcript rather than the Trust
    // Prompt over it.
    let root = home.workspace.canonicalize().expect("canonical workspace");
    home.append_config(&format!(
        "[projects.\"{}\"]\ntrust = \"trusted\"",
        root.display()
    ));
    let _daemon = home.spawn_daemon();
    let older = store_session(&home, &home.workspace, "the older prompt");
    let _newer = stored_after(&home, &home.workspace, "the newer prompt");
    // A Client to ask the Daemon about the Session afterwards; it also waits for the Daemon.
    let mut client = home.client();
    let mut terminal = Terminal::open(&home, &home.workspace, &["-r"], 60, 12);
    terminal.wait_for("> the newer prompt");

    // The down arrow moves the highlight, then Enter chooses it.
    terminal.type_keys("\u{1b}[B");
    terminal.wait_for("> the older prompt");
    terminal.type_keys("\r");

    // The TUI has replaced the picker: only it has a Mode Line, and on a row of its own.
    terminal.wait_for("shift+tab to cycle");
    // It shows the Session Enter chose and not the other one, whose prompt the picker listed
    // beside it a moment ago.
    let drawn = terminal.screen();
    assert!(
        drawn.iter().any(|row| row.contains("the older prompt")),
        "{drawn:#?}"
    );
    assert!(
        !drawn.iter().any(|row| row.contains("the newer prompt")),
        "{drawn:#?}"
    );
    // The Daemon holds that Session live, so another Client's `open` finds it there.
    let opened = client.open_resume(&home, older);
    assert!(
        opened
            .as_ref()
            .is_ok_and(|opened| opened["Opened"]["session_id"] == serde_json::json!(older)),
        "{opened:?}"
    );
}

/// After a pick the picker's signal handlers are gone, so the UI's own still work: a signal ends
/// the running UI and gives the terminal back, as it does without a picker in front of it.
#[test]
fn after_a_pick_a_signal_still_ends_the_ui() {
    let home = Home::new();
    let root = home.workspace.canonicalize().expect("canonical workspace");
    home.append_config(&format!(
        "[projects.\"{}\"]\ntrust = \"trusted\"",
        root.display()
    ));
    let _daemon = home.spawn_daemon();
    store_session(&home, &home.workspace, "a stored prompt");
    let mut terminal = Terminal::open(&home, &home.workspace, &["-r"], 60, 12);
    terminal.wait_for("> a stored prompt");

    terminal.type_keys("\r");
    terminal.wait_for("shift+tab to cycle");
    // The UI is running and holding the terminal.
    assert!(!terminal.modes_are_as_found(), "the UI holds the terminal");

    terminal.signal(libc::SIGTERM);
    let code = terminal.wait_exit();
    terminal.drain();

    assert_eq!(code, Some(0), "the UI left on the signal");
    assert!(
        terminal.modes_are_as_found(),
        "the terminal's modes are as they were found"
    );
    assert!(
        !terminal.on_alternate_screen(),
        "the alternate screen is left"
    );
}

/// A signal while the picker owns the terminal gives the terminal back before leaving: the modes
/// are as they were found, the alternate screen is left, and no Session opens.
#[test]
fn a_signal_gives_the_terminal_back_and_leaves_without_choosing() {
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        let home = Home::new();
        store_session(&home, &home.workspace, "a stored prompt");
        let mut terminal = Terminal::open(&home, &home.workspace, &["-r"], 60, 8);
        terminal.wait_for("Resume a Session");
        // The picker has taken the terminal: raw mode, and the alternate screen.
        assert!(
            !terminal.modes_are_as_found(),
            "signal {signal}: the picker took the terminal"
        );
        assert!(terminal.on_alternate_screen(), "signal {signal}");

        terminal.signal(signal);
        let code = terminal.wait_exit();
        terminal.drain();

        assert_eq!(
            code,
            Some(0),
            "signal {signal}: the picker left as the UI does"
        );
        assert!(
            terminal.modes_are_as_found(),
            "signal {signal}: the terminal's modes are as they were found"
        );
        assert!(
            !terminal.on_alternate_screen(),
            "signal {signal}: the alternate screen is left"
        );
        assert!(
            !home.socket().exists(),
            "signal {signal}: no daemon was started"
        );
        assert_eq!(
            home.proxy.connections(),
            0,
            "signal {signal}: no provider call was made"
        );
    }
}

/// A terminal that hangs up under the picker ends it, and it does not spin: its wait sees the
/// closed terminal instead of reading no bytes forever.
#[test]
fn a_hung_up_terminal_ends_the_picker() {
    let home = Home::new();
    store_session(&home, &home.workspace, "a stored prompt");
    let mut terminal = Terminal::open(&home, &home.workspace, &["-r"], 60, 8);
    terminal.wait_for("Resume a Session");

    terminal.close_master();

    assert!(terminal.wait_exit().is_some(), "the picker left on hang-up");
    assert!(!home.socket().exists(), "no daemon was started");
}

/// A pipe whose read end is closed, so every write to it fails as a reader that has gone does.
fn closed_pipe() -> Stdio {
    use std::os::unix::io::FromRawFd;

    let mut ends = [0; 2];
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0, "create a pipe");
    assert_eq!(unsafe { libc::close(ends[0]) }, 0, "close the read end");
    // SAFETY: the write end is open, is owned by nothing else, and `File` closes it on drop.
    Stdio::from(unsafe { std::fs::File::from_raw_fd(ends[1]) })
}

/// A pty of `columns` by `rows` with `miso` on it, as a user at a terminal runs it: the child's
/// stdin, stdout and stderr are the pty's slave, so the picker finds a terminal and reads keys.
///
/// What the child writes to the pty is drawn into a [`vt100::Screen`], so a test asserts on the
/// rows a user sees rather than on the escape bytes that drew them.
struct Terminal {
    child: std::process::Child,
    master: std::fs::File,
    /// The slave, held open by the test: its termios is what the child's terminal modes set, and
    /// it is read from here after the child has gone.
    slave: std::fs::File,
    /// The slave's modes before the child took the terminal, for a test to compare against.
    before: libc::termios,
    screen: vt100::Parser,
}

impl Terminal {
    /// Spawns `miso` with `args` in `dir` at a terminal `columns` by `rows`, and gives the child
    /// the pty's slave end for the standard descriptors.
    fn open(home: &Home, dir: &Path, args: &[&str], columns: u16, rows: u16) -> Self {
        let (master, slave) = openpty(columns, rows);
        let before = termios_of(slave.as_raw_fd());
        let mut command = home.miso_command();
        command
            .args(args)
            .current_dir(dir)
            .stdin(slave.try_clone().expect("clone the slave"))
            .stdout(slave.try_clone().expect("clone the slave"))
            .stderr(slave.try_clone().expect("clone the slave"));
        let child = command.spawn().expect("spawn miso on a pty");
        Self {
            child,
            master,
            slave,
            before,
            screen: vt100::Parser::new(
                std::num::NonZeroU16::new(rows).expect("a terminal has rows"),
                std::num::NonZeroU16::new(columns).expect("a terminal has columns"),
                0,
            ),
        }
    }

    /// Waits, up to `WAIT`, for a drawn row to show `text`, and fails naming what it saw instead.
    fn wait_for(&mut self, text: &str) {
        let started = std::time::Instant::now();
        loop {
            if self.screen().iter().any(|row| row.contains(text)) {
                return;
            }
            assert!(
                started.elapsed() < harness::WAIT,
                "timed out waiting for {text:?}; the terminal showed:\n{:#?}",
                self.screen()
            );
            self.read_within(std::time::Duration::from_millis(20));
        }
    }

    /// The rows the terminal shows, trimmed on the right.
    fn screen(&self) -> Vec<String> {
        let (_, columns) = self.screen.screen().size();
        self.screen
            .screen()
            .rows(0, columns.get())
            .map(|row| row.trim_end().to_string())
            .collect()
    }

    /// Whether the terminal is on the alternate screen, as the picker leaves it until it exits.
    fn on_alternate_screen(&self) -> bool {
        self.screen.screen().alternate_screen()
    }

    /// The slave's modes as the child has set them: how the terminal stands now.
    fn termios(&self) -> libc::termios {
        termios_of(self.slave.as_raw_fd())
    }

    /// Whether the terminal's modes are the ones it had before the child took it.
    fn modes_are_as_found(&self) -> bool {
        same_modes(&self.before, &self.termios())
    }

    /// Sends `signal` to the child, as a supervisor or a closing terminal would.
    fn signal(&self, signal: i32) {
        // SAFETY: `kill` takes a pid and a signal number and touches no memory. The child has not
        // been waited for, so the pid is still its own.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    /// Closes the terminal's master end, as a closed terminal window does.
    fn close_master(&mut self) {
        self.master = std::fs::File::open("/dev/null").expect("open /dev/null");
    }

    /// Reads what is there, waiting at most `wait` for it, so a quiet terminal does not hang.
    /// Returns how many bytes were drawn.
    fn read_within(&mut self, wait: std::time::Duration) -> usize {
        let mut read_set = unsafe { std::mem::zeroed::<libc::fd_set>() };
        // SAFETY: `read_set` is a zeroed fd_set and `master` is open.
        unsafe { libc::FD_ZERO(&mut read_set) };
        unsafe { libc::FD_SET(self.master.as_raw_fd(), &mut read_set) };
        let mut timeout = libc::timeval {
            tv_sec: wait.as_secs() as libc::time_t,
            tv_usec: wait.subsec_micros() as libc::suseconds_t,
        };
        // SAFETY: all four point to valid values.
        let ready = unsafe {
            libc::select(
                self.master.as_raw_fd() + 1,
                &mut read_set,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut timeout,
            )
        };
        if ready <= 0 {
            return 0;
        }
        let mut buffer = [0u8; 4096];
        // SAFETY: `buffer` is valid for its length and `master` is open until the drop.
        let count = unsafe {
            libc::read(
                self.master.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        let count = count.max(0);
        if count > 0 {
            // vt100 takes the bytes as they arrive, so a split sequence or a split character
            // is picked up where it left off.
            self.screen.process(&buffer[..count.unsigned_abs()]);
        }
        count.unsigned_abs()
    }

    /// Reads what the child wrote until the terminal has been quiet for a moment, so everything
    /// it drew before it ended has reached the screen.
    fn drain(&mut self) {
        while self.read_within(std::time::Duration::from_millis(100)) > 0 {}
    }

    /// Sends `keys` to the terminal, as a user typing them would.
    fn type_keys(&mut self, keys: &str) {
        use std::io::Write as _;
        self.master
            .write_all(keys.as_bytes())
            .expect("write to the terminal");
        self.master.flush().expect("flush the terminal");
    }

    /// Waits for the child to exit, up to `WAIT`, and returns its code. The terminal is read as
    /// it goes, so a child drawing a frame that does not fit the pty's buffer is never blocked in
    /// the write and unable to leave.
    fn wait_exit(&mut self) -> Option<i32> {
        let started = std::time::Instant::now();
        loop {
            self.read_within(std::time::Duration::from_millis(20));
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.drain();
                return status.code();
            }
            assert!(
                started.elapsed() < harness::WAIT,
                "timed out waiting for miso to exit"
            );
        }
    }
}

/// The modes of the terminal behind `fd`.
fn termios_of(fd: std::os::fd::RawFd) -> libc::termios {
    let mut current = unsafe { std::mem::zeroed::<libc::termios>() };
    // SAFETY: `fd` is open and `current` is a termios.
    assert_eq!(
        unsafe { libc::tcgetattr(fd, &mut current) },
        0,
        "read the terminal's modes"
    );
    current
}

/// Whether two sets of terminal modes are the same: every mode a program can change.
fn same_modes(one: &libc::termios, other: &libc::termios) -> bool {
    one.c_iflag == other.c_iflag
        && one.c_oflag == other.c_oflag
        && one.c_cflag == other.c_cflag
        && one.c_lflag == other.c_lflag
        && one.c_cc == other.c_cc
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A pty `columns` by `rows`: its master, and its slave for the child.
fn openpty(columns: u16, rows: u16) -> (std::fs::File, std::fs::File) {
    use std::os::unix::io::FromRawFd;

    let mut master = 0;
    let mut slave = 0;
    // SAFETY: both are valid for a descriptor, and the rest asks for the defaults.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0, "open a pty");
    // The terminal is as big as the test says, so the picker lays out what it draws.
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `slave` is the pty's slave and `size` is a winsize.
    assert_eq!(unsafe { libc::ioctl(slave, libc::TIOCSWINSZ, &size) }, 0);
    // Neither end is inherited by the child: a copy of the master would keep the pty alive after
    // the test closed its own, so the child would never see its terminal hang up.
    for fd in [master, slave] {
        // SAFETY: both descriptors are open; `FD_CLOEXEC` only sets a flag on them.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    // SAFETY: both descriptors are open and owned by nothing else, and a `File` closes one on drop.
    unsafe {
        (
            std::fs::File::from_raw_fd(master),
            std::fs::File::from_raw_fd(slave),
        )
    }
}
