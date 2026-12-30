//! The real editor, with small shell scripts as the editor. What installs signal handlers or
//! sends signals runs in a child process of its own.

use super::*;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::AtomicI32;

mod hand_over;

fn editor(vars: &[(&str, &str)]) -> ShellEditor {
    let mut editor = ShellEditor::resolve(|name| {
        let var = vars.iter().find(|(var, _)| *var == name);
        var.map(|(_, value)| value.into())
    });
    // No test may reach the real terminal.
    editor.tty = || Err(io::ErrorKind::Unsupported.into());
    editor
}

/// A directory with `body` as a shell script, and the editor that runs it.
fn script(body: &str) -> (tempfile::TempDir, ShellEditor) {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("ed.sh");
    std::fs::write(&script, body).unwrap();
    let command = format!("sh '{}'", script.display());
    (dir, editor(&[("EDITOR", &command)]))
}

fn run(editor: &mut ShellEditor) -> Result<(), String> {
    editor.edit(Path::new("plan.md"), &mut || ControlFlow::Continue(()))
}

#[test]
fn visual_wins_over_editor_over_vi_and_a_blank_one_is_unset() {
    for (vars, name) in [
        (&[("VISUAL", "hx"), ("EDITOR", "nano")][..], "hx"),
        (&[("VISUAL", "  "), ("EDITOR", "nano")][..], "nano"),
        (&[("VISUAL", ""), ("EDITOR", " \t")][..], "vi"),
        (&[][..], "vi"),
    ] {
        assert_eq!(editor(vars).name(), name, "{vars:?}");
    }
}

#[test]
fn the_name_is_the_programs_base_name_safe_and_bounded() {
    for (command, name) in [
        ("code --wait", "code"),
        ("\"/Apps/My Editor/bin/my ed\" -w", "my ed"),
        (r"/opt/my\ ed/run", "run"),
        ("LANG=C /usr/bin/vim -f", "vim"),
        ("/bin/e\u{1b}[31md\u{200b}", "e[31md\\u{200B}"),
        ("abcdefghijklmnopqrstuvwxyz", "abcdefghijklmnopqrstuvwx…"),
        ("''", "editor"),
        ("vim; true", "vim"),
        ("vim&&true", "vim"),
    ] {
        assert_eq!(editor(&[("EDITOR", command)]).name(), name, "{command:?}");
    }
}

#[test]
fn the_editor_gets_its_own_arguments_and_the_path_as_one_argument() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("my editor");
    std::fs::write(&program, "#!/bin/sh\nprintf '<%s>' \"$@\"\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let quoted = format!("\"{}\" --wait", program.display());

    for (path, argument) in [
        ("/plans/a b 'c' \"d\" $HOME `e` ;f.md", None),
        ("-rf.md", Some("./-rf.md")),
    ] {
        for command in [quoted.clone(), format!("GREETING=hi {quoted}")] {
            let output = editor(&[("VISUAL", &command)])
                .command(Path::new(path))
                .output()
                .unwrap();

            assert!(output.status.success(), "{command}");
            let argument = argument.unwrap_or(path);
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("<--wait><{argument}>")
            );
        }
    }
}

/// An executable in `dir` that prints its arguments.
fn printer(dir: &Path) -> String {
    let program = dir.join("ed");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&program, "#!/bin/sh\nprintf '<%s>' \"$@\"\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    program.display().to_string()
}

/// What the editor `value` names prints for `plan.md`, and whether the shell was told to
/// `exec` it.
fn edited_by(value: &str) -> (String, bool) {
    let command = editor(&[("EDITOR", value)]).command(Path::new("plan.md"));
    let script = command.get_args().nth(1).unwrap().to_string_lossy();
    let execs = script.starts_with("exec ");
    let mut command = command;
    let output = command.output().unwrap();
    assert!(output.status.success(), "{value:?}: {output:?}");
    (String::from_utf8(output.stdout).unwrap(), execs)
}

#[test]
fn a_value_with_shell_operators_runs_as_git_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let ed = printer(dir.path());
    for (value, printed) in [
        (format!("{ed}; echo"), "<>plan.md\n"),
        (format!("true && {ed}"), "<plan.md>"),
        (format!("false || {ed}"), "<plan.md>"),
        (format!("echo x | {ed}"), "<plan.md>"),
        (format!("true & {ed}"), "<plan.md>"),
        (format!("true\n{ed}"), "<plan.md>"),
    ] {
        assert_eq!(edited_by(&value), (printed.into(), false), "{value:?}");
    }
}

#[test]
fn a_simple_command_is_execed_with_operators_in_quotes_or_space_around_it() {
    let dir = tempfile::tempdir().unwrap();
    let ed = printer(&dir.path().join("a & b; c | d"));
    for (value, printed) in [
        (format!("'{ed}'"), "<plan.md>"),
        (format!("\"{ed}\" 'x;y' z\\&w"), "<x;y><z&w><plan.md>"),
        (format!("\n '{ed}' \n"), "<plan.md>"),
    ] {
        assert_eq!(edited_by(&value), (printed.into(), true), "{value:?}");
    }
}

/// Runs the ignored test `name` alone in a process of its own.
fn in_child(name: &str) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "--quiet"])
        .arg(format!("realm::editor::tests::{name}"))
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && shown.contains("1 passed"),
        "{}: {shown}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_failed_editor_is_named_with_how_it_ended() {
    in_child("exit_status_child");
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn exit_status_child() {
    assert_eq!(run(&mut script("exit 0").1), Ok(()));
    assert_eq!(
        run(&mut script("exit 3").1),
        Err("sh exited with code 3".into())
    );
    assert_eq!(
        run(&mut script("kill -9 $$").1),
        Err("sh was ended by signal 9".into())
    );
    // The shell's code for a program it cannot run: 126 or 127, by shell.
    let missing = run(&mut editor(&[("EDITOR", "/nonexistent/ed")])).unwrap_err();
    assert!(missing.starts_with("ed exited with code 12"), "{missing}");
}

#[test]
fn interrupts_leave_miso_running_and_reach_the_editor() {
    in_child("interrupt_child");
}

fn handler(signal: libc::c_int) -> libc::sighandler_t {
    // SAFETY: all zeroes is a sigaction, and a null new action only reads the old one.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut action);
        action.sa_sigaction
    }
}

#[track_caller]
fn assert_default_handlers() {
    assert_eq!(handler(libc::SIGINT), libc::SIG_DFL);
    assert_eq!(handler(libc::SIGQUIT), libc::SIG_DFL);
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn interrupt_child() {
    // As under a shell with job control, whatever ran the tests.
    // SAFETY: the default action is valid for both.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGQUIT, libc::SIG_DFL);
    }

    // To its parent, which is this process.
    let (_dir, mut to_miso) = script("kill -INT $PPID; kill -QUIT $PPID; sleep 0.1");
    assert_eq!(run(&mut to_miso), Ok(()));
    assert_default_handlers();

    // Ignored signals would be inherited, and this editor would live through its own.
    assert_eq!(
        run(&mut script("kill -INT $$; exit 0").1),
        Err("sh was ended by signal 2".into())
    );
    assert_default_handlers();

    let (_dir, mut waited) = script("sleep 0.2");
    let panicked =
        std::panic::catch_unwind(move || waited.edit(Path::new("plan.md"), &mut || panic!("boom")));
    assert!(panicked.is_err());
    assert_default_handlers();
}

#[test]
fn a_quit_ends_the_editor_even_one_that_ignores_the_request() {
    in_child("quit_child");
}

/// Runs a script that writes its pid to `$1`, calling `on_pid` with it while the editor runs.
fn run_with_pid(
    body: &str,
    mut on_pid: impl FnMut(libc::pid_t) -> ControlFlow<()>,
) -> (libc::pid_t, Result<(), String>) {
    let (dir, mut editor) = script(body);
    let pid_file: PathBuf = dir.path().join("pid");
    let mut pid = 0;
    let ran = editor.edit(&pid_file, &mut || {
        let written = std::fs::read_to_string(&pid_file).unwrap_or_default();
        match written.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
            Some(written) => {
                pid = written;
                on_pid(pid)
            }
            None => ControlFlow::Continue(()),
        }
    });
    (pid, ran)
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn quit_child() {
    for body in [
        "echo $$ > \"$1\"; exec sleep 30",
        "trap '' TERM; echo $$ > \"$1\"; exec sleep 30",
    ] {
        let started = Instant::now();

        let (pid, ran) = run_with_pid(body, |_| ControlFlow::Break(()));

        assert_eq!(ran, Err("sh was ended".into()), "{body}");
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
        // SAFETY: signal 0 only asks whether the pid, a process this test started, is there.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "{body}");
    }
}

#[test]
fn a_stopped_editor_is_waited_for() {
    in_child("stopped_child");
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn stopped_child() {
    let mut steps = 0;

    let (_, ran) = run_with_pid("echo $$ > \"$1\"; kill -STOP $$; exit 0", |pid| {
        steps += 1;
        if steps > 3 {
            // SAFETY: the editor this test started, not yet reaped.
            unsafe { libc::kill(pid, libc::SIGCONT) };
        }
        ControlFlow::Continue(())
    });

    assert_eq!(ran, Ok(()));
    assert!(steps > 3);
}

#[test]
fn settings_a_killed_editor_left_are_put_back() {
    in_child("settings_child");
}

static PTY: AtomicI32 = AtomicI32::new(-1);

fn pty() -> io::Result<File> {
    // SAFETY: the child below keeps the pty open for as long as it runs.
    let slave = unsafe { BorrowedFd::borrow_raw(PTY.load(Ordering::SeqCst)) };
    slave.try_clone_to_owned().map(File::from)
}

fn local_flags(fd: RawFd) -> libc::tcflag_t {
    // SAFETY: termios is plain data, which `tcgetattr` fills from an open terminal.
    unsafe {
        let mut settings: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(fd, &mut settings), 0);
        settings.c_lflag & (libc::ICANON | libc::ECHO)
    }
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn settings_child() {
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
    PTY.store(slave, Ordering::SeqCst);
    let before = local_flags(slave.as_raw_fd());
    assert_ne!(before, 0, "a new pty is cooked");
    let (_dir, mut editor) = script("stty raw -echo; kill -9 $$");
    editor.tty = pty;

    assert_eq!(run(&mut editor), Err("sh was ended by signal 9".into()));

    assert_eq!(local_flags(slave), before);
}
