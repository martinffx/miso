//! The TUI relaunch (US-5) on the real binary: an installed `miso` is replaced, its Daemon is
//! shut down as `/restart` does, and the TUI moves onto the new build.
//!
//! "Another build" is a script at the installed path that runs the debug binary as a release.

use super::*;

/// A home with a trusted workspace and an installed copy of `miso`.
struct Install {
    home: Home,
    path: PathBuf,
}

impl Install {
    fn new() -> Self {
        let home = Home::new();
        // No Trust Prompt, here or after a relaunch.
        home.append_config(&format!(
            "[projects.\"{}\"]\ntrust = \"trusted\"",
            home.workspace.display()
        ));
        let path = home.scratch().join("miso");
        super::install(&home, &path);
        Self { home, path }
    }

    fn start(&self) -> Pty {
        let mut command = self.home.command_for(&self.path);
        command.env("TERM", "xterm-256color");
        let mut tui = Pty::spawn(command);
        tui.wait_for("code mode");
        tui
    }

    /// Puts a script where `miso` was, which runs `body` with `$MISO` the debug binary.
    fn replace(&self, body: &str) {
        let new = self.home.scratch().join("miso.new");
        write_script(
            &new,
            &format!("MISO='{}'\n{body}", env!("CARGO_BIN_EXE_miso")),
        );
        std::fs::rename(&new, &self.path).expect("install");
        // A system may check a new executable before its first run, for longer than a Daemon
        // has to start. Run it once here, so the test does not wait on that.
        let mut first = self.home.command_for(&self.path);
        assert!(
            first
                .arg("--version")
                .output()
                .expect("run it")
                .status
                .success()
        );
    }

    /// Shuts the Daemon down, as `/restart` does, with the draft left as it is.
    fn restart(&self) {
        let mut conn = Conn::connect(&self.home.socket()).expect("the daemon is up");
        conn.hello();
        let _ = conn.call("shutdown", json!({}));
    }

    /// What the installed `miso` prints for `command`.
    fn miso(&self, command: &str) -> String {
        let mut miso = self.home.command_for(&self.path);
        let output = miso.arg(command).output().expect("run miso");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

/// The handover files left in the runtime directory.
pub(super) fn handovers(home: &Home) -> Vec<PathBuf> {
    let dir = home.socket();
    std::fs::read_dir(dir.parent().expect("the runtime directory"))
        .expect("read it")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("relaunch-"))
        })
        .collect()
}

/// The colour the cell under the cursor is drawn in, up to the character in it.
const CURSOR: &str = "38;5;6;49m";

/// Types a draft and leaves the cursor in its middle, on the "w".
pub(super) fn draft(tui: &mut Pty) {
    tui.type_in("helloworld");
    tui.wait_for("world");
    tui.type_in(&"\x1b[D".repeat(5));
    tui.wait_for(&format!("{CURSOR}w"));
}

/// Waits until the Daemon has no work left to continue on the home's one Session.
fn wait_until_stopped(home: &Home) {
    let mut conn = Conn::connect(&home.socket()).expect("the daemon is up");
    conn.hello();
    let listed = conn.call("sessions", json!({})).expect("sessions");
    let id = harness::session_id(&listed["Sessions"][0]["id"]);
    conn.open_resume(home, id).expect("open");
    harness::eventually("the turn is stopped", || {
        (conn.attach(id)["session"]["continuation"] == json!("Stopped")).then_some(())
    });
}

/// Types "X" at the cursor and submits, so the transcript shows the whole draft at once.
pub(super) fn submit_with_a_mark_at_the_cursor(tui: &mut Pty) {
    tui.type_in("X\r");
    tui.wait_for("helloXworld");
}

#[test]
fn a_restart_onto_another_build_keeps_the_draft_cursor_session_and_plan_mode() {
    let install = Install::new();
    let _stop = StopDaemon(&install.home);
    let mut tui = install.start();
    tui.type_in("\x1b[Z");
    tui.wait_for("plan");
    // A turn with a tool call, which stays when its model call is stopped, and leaves nothing
    // for the next Daemon to continue.
    tui.type_in("!echo earlier\r");
    install.home.proxy.wait_for_connections(1);
    tui.type_in("\x1b");
    // Asked of the Daemon: what the working line shows as it stops is a matter of timing.
    wait_until_stopped(&install.home);
    draft(&mut tui);
    install.replace("MISO_TEST_BUILD=0.3.0 exec \"$MISO\" \"$@\"");
    install.restart();

    // The old image gives the terminal back, and the new one takes it.
    tui.wait_for("\x1b[?1049l");
    tui.wait_for("\x1b[?1049h");
    // In whatever order they are drawn: the Mode is asked for again once the TUI is up. The
    // cursor, on the "w", splits the draft.
    tui.wait_for_all(&["Updated", "0.3.0", "plan", "echo earlier", "hello", "orld"]);
    submit_with_a_mark_at_the_cursor(&mut tui);
    assert_eq!(handovers(&install.home), Vec::<PathBuf>::new());
}

/// `miso stop` starts nothing and relaunches nothing. The next prompt starts the Daemon from the
/// binary that is there by then.
#[test]
fn a_prompt_that_wakes_a_stopped_daemon_of_another_build_moves_the_tui_onto_it() {
    let install = Install::new();
    let _stop = StopDaemon(&install.home);
    let mut tui = install.start();
    tui.type_in("\x1b[Z");
    tui.wait_for("plan");
    tui.type_in("!echo earlier\r");
    install.home.proxy.wait_for_connections(1);
    tui.type_in("\x1b");
    wait_until_stopped(&install.home);

    assert!(install.miso("stop").contains("Stopped the miso daemon."));
    tui.wait_for_all(&["daemon", "stopped"]);
    install.replace("MISO_TEST_BUILD=0.3.0 exec \"$MISO\" \"$@\"");
    // Long enough for a Daemon or a relaunch to have started.
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(install.miso("status").contains("stopped"));

    tui.type_in("go on\r");

    tui.wait_for("\x1b[?1049l");
    tui.wait_for("\x1b[?1049h");
    // The answer it waits for may be drawn in place of the notice that it updated.
    tui.wait_for_all(&["plan", "echo earlier", "go on"]);
    // Its own line: `this miso` names the build of the command.
    assert!(install.miso("status").contains("version    0.3.0"));
    assert_eq!(handovers(&install.home), Vec::<PathBuf>::new());
}

#[test]
fn a_relaunched_tui_that_cannot_start_keeps_the_drafts_and_says_how_to_get_them_back() {
    let install = Install::new();
    let _stop = StopDaemon(&install.home);
    let config = install.home.config_dir().join("miso.toml");
    let good = std::fs::read_to_string(&config).expect("the config");
    let mut tui = install.start();
    draft(&mut tui);

    install.replace(&format!(
        "export MISO_TEST_BUILD=0.3.0\n\
         [ \"$1\" = --relaunched ] && [ \"$3\" != --version ] && echo 'not toml [' > '{}'\n\
         exec \"$MISO\" \"$@\"",
        config.display()
    ));
    install.restart();

    tui.wait_for("To get your drafts back, run:");
    let command = tui.wait_for(".json");
    assert!(!tui.wait_exit().success());
    let [file] = &handovers(&install.home)[..] else {
        panic!("one handover file is kept");
    };
    // The new image's own path, which here is the binary the script execs.
    let expected = format!(
        "{} --relaunched {}",
        env!("CARGO_BIN_EXE_miso"),
        file.display()
    );
    assert!(command.contains(&expected), "{command:?}");

    std::fs::write(&config, good).expect("mend the config");
    let mut again = install
        .home
        .command_for(Path::new(env!("CARGO_BIN_EXE_miso")));
    again
        .env("TERM", "xterm-256color")
        .env("MISO_TEST_BUILD", "0.3.0")
        .arg("--relaunched")
        .arg(file);
    let mut tui = Pty::spawn(again);

    tui.wait_for("0.3.0");
    submit_with_a_mark_at_the_cursor(&mut tui);
    assert_eq!(handovers(&install.home), Vec::<PathBuf>::new());
}

#[test]
fn two_installs_of_different_builds_do_not_loop() {
    let install = Install::new();
    let _stop = StopDaemon(&install.home);
    let relaunches = install.home.scratch().join("relaunches");
    // A Daemon of one build and a TUI of another. Relaunched, the TUI is a binary at the
    // installed path again, until the script is installed over it once more.
    let other = format!(
        "if [ \"$1\" = daemon ]; then MISO_TEST_BUILD=0.4.0 exec \"$MISO\" \"$@\"; fi\n\
         export MISO_TEST_BUILD=0.3.0\n\
         if [ \"$1\" = --relaunched ] && [ \"$3\" != --version ]; then\n\
           echo once >> '{}'\n\
           cp \"$MISO\" \"$0.bin\" && mv -f \"$0.bin\" \"$0\"\n\
           exec \"$0\" \"$@\"\n\
         fi\n\
         exec \"$MISO\" \"$@\"",
        relaunches.display()
    );
    let mut tui = install.start();
    draft(&mut tui);

    install.replace(&other);
    install.restart();
    // Relaunched onto the other install, it says the two differ instead of that it updated.
    tui.wait_for("\x1b[?1049l");
    tui.wait_for_all(&["another", "0.4.0"]);

    install.replace(&other);
    install.restart();
    // The TUI starts the next Daemon, from the script, and stays as it is.
    let mut conn = Conn::connect_when_up(&install.home.socket(), &install.home.diagnostics());
    assert_eq!(conn.hello()["version"], json!("0.4.0"));
    // Long enough for a second relaunch to have started.
    std::thread::sleep(std::time::Duration::from_secs(1));
    submit_with_a_mark_at_the_cursor(&mut tui);

    let relaunched = std::fs::read_to_string(&relaunches).expect("relaunched");
    assert_eq!(relaunched.lines().count(), 1);
}

#[test]
fn a_relaunched_tui_with_no_terminal_keeps_the_handover_and_says_how_to_run_it_again() {
    let home = Home::new();
    let _stop = StopDaemon(&home);
    let file = home.scratch().join("o'hand over.json");
    std::fs::write(&file, r#"{"miso_handover":1,"version":"0.1.0"}"#).expect("write a handover");

    let mut command = home.miso_command();
    command.arg("--relaunched").arg(&file).stdin(Stdio::null());
    let output = command.output().expect("run miso");

    assert!(!output.status.success());
    assert!(file.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let quoted = file.display().to_string().replace('\'', r"'\''");
    let expected = format!(
        "To get your drafts back, run:\n  {} --relaunched '{quoted}'",
        env!("CARGO_BIN_EXE_miso")
    );
    assert!(stderr.contains(&expected), "{stderr}");
}

/// Ctrl-C at the question ends Miso, so the question says how to get the drafts back.
#[test]
fn a_takeover_asks_to_restart_a_too_old_daemon_with_the_command_that_restores_its_drafts() {
    let home = Home::new();
    let mut old = home.miso_command();
    old.env("MISO_TEST_BUILD", "0.1.0");
    let _daemon = home.spawn(old);
    drop(home.client());
    let file = home.scratch().join("drafts.json");
    std::fs::write(&file, r#"{"miso_handover":1,"version":"0.1.0"}"#).expect("write a handover");
    let mut command = home.miso_command();
    command.env("TERM", "xterm-256color");
    command.arg("--relaunched").arg(&file);
    let mut tui = Pty::spawn(command);

    let asked = tui.wait_for("Restart it? [y/N] ");

    let miso = Path::new(env!("CARGO_BIN_EXE_miso")).canonicalize();
    let expected = format!(
        "{} --relaunched {}\r\n",
        miso.expect("the binary").display(),
        file.display()
    );
    assert!(asked.contains(&expected), "{asked:?}");
}
