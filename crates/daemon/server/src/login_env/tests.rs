use super::*;
use miso_core::spawn_lock::spawn_lock;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Instant;

const FAKE_SHELL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/login_env/fake_shell");
/// Far more than a fake shell needs, so a loaded machine fails no test.
const AMPLE: Duration = Duration::from_secs(20);

/// A temporary HOME whose login shell is the fake one.
struct Home(tempfile::TempDir);

impl Home {
    fn new(behaviour: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("behaviour"), behaviour).unwrap();
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap()
    }

    fn own(&self) -> ClientEnv {
        ClientEnv::from_vars([
            ("HOME", self.path().into_os_string()),
            ("SHELL", FAKE_SHELL.into()),
        ])
    }

    async fn read(&self, limit: Duration) -> Result<ClientEnv, LoginEnvError> {
        login_env_within(limit, &self.own(), &self.path()).await
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.path().join(name)).unwrap_or_default()
    }

    fn pids(&self, name: &str) -> Vec<libc::pid_t> {
        self.file(name)
            .split_whitespace()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }
}

fn var<'a>(env: &'a ClientEnv, name: &str) -> Option<&'a str> {
    env.get(name).and_then(|value| value.to_str())
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(AMPLE, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never happened: {what}"));
}

async fn all_gone(pids: &[libc::pid_t]) {
    until("the processes ended", || {
        !pids.iter().any(|&pid| alive(pid))
    })
    .await;
}

/// Hangs with a child of its own, recording both in `$HOME/pids`.
const HANG: &str = r#"sleep 300 & echo $$ $! >> "$HOME/pids"; wait"#;

#[tokio::test]
async fn noisy_startup_files_do_not_reach_the_variables() {
    let home = Home::new(
        r#"echo "$1 $2 $3" | cut -c1-8 >> "$HOME/args"
echo noise; echo more noise >&2
export GREETING='two
lines' EQUALS='a=b' RAW="$(printf '\377')"
run "$@""#,
    );

    let env = home.read(AMPLE).await.unwrap();

    assert_eq!(var(&env, "GREETING"), Some("two\nlines"));
    assert_eq!(var(&env, "EQUALS"), Some("a=b"));
    assert_eq!(env.get("RAW").unwrap().as_bytes(), b"\xff");
    assert!(
        env.iter()
            .all(|(name, _)| !name.as_bytes().contains(&b'\n'))
    );
    assert_eq!(home.file("args"), "-l -i -c\n");
}

#[tokio::test]
async fn a_failing_interactive_shell_falls_back_to_a_login_shell() {
    let home = Home::new(
        r#"echo "$2" >> "$HOME/args"
[ "$2" = -i ] && exit 3
export FROM=login; run "$@""#,
    );

    let env = home.read(AMPLE).await.unwrap();

    assert_eq!(var(&env, "FROM"), Some("login"));
    assert_eq!(home.file("args"), "-i\n-c\n");
}

#[tokio::test]
async fn a_hanging_interactive_shell_leaves_time_for_the_login_shell() {
    let home = Home::new(&format!(
        r#"if [ "$2" = -i ]; then {HANG}; fi
export FROM=login; run "$@""#
    ));

    let env = home.read(LIMIT).await.unwrap();

    assert_eq!(var(&env, "FROM"), Some("login"));
    let pids = home.pids("pids");
    assert_eq!(pids.len(), 2);
    all_gone(&pids).await;
}

#[tokio::test]
async fn two_hanging_attempts_share_one_limit() {
    let home = Home::new(HANG);
    let started = Instant::now();

    let error = home.read(LIMIT).await.unwrap_err();

    assert!(started.elapsed() < LIMIT * 3 / 2, "{:?}", started.elapsed());
    assert!(error.to_string().ends_with("timed out"), "{error}");
    let pids = home.pids("pids");
    assert_eq!(pids.len(), 4, "both attempts ran");
    all_gone(&pids).await;
}

#[tokio::test]
async fn a_dropped_read_ends_the_shell_which_led_a_session_of_its_own() {
    let home = Home::new(HANG);
    let own = home.own();
    let directory = home.path();
    let mut read = Box::pin(login_env_within(AMPLE, &own, &directory));
    let started = until("the shell started", || home.pids("pids").len() == 2);
    tokio::select! {
        result = &mut read => panic!("ended early: {result:?}"),
        () = started => {}
    }
    let pids = home.pids("pids");

    // SAFETY: `getsid` takes an integer and touches no memory.
    assert_eq!(unsafe { libc::getsid(pids[0]) }, pids[0]);
    drop(read);

    all_gone(&pids).await;
}

#[tokio::test]
async fn a_leftover_background_child_does_not_delay_the_result() {
    let home = Home::new(
        r#"sleep 300 & echo $! > "$HOME/pids"
export FROM=shell; run "$@""#,
    );
    let started = Instant::now();

    let env = home.read(AMPLE).await.unwrap();

    assert!(started.elapsed() < AMPLE / 4, "{:?}", started.elapsed());
    assert_eq!(var(&env, "FROM"), Some("shell"));
    all_gone(&home.pids("pids")).await;
}

#[tokio::test]
async fn a_failed_shell_with_a_leftover_child_reports_its_exit_at_once() {
    let home = Home::new(r#"sleep 300 & echo $! >> "$HOME/pids"; exit 7"#);
    let started = Instant::now();

    let error = home.read(AMPLE).await.unwrap_err();

    assert!(started.elapsed() < AMPLE / 4, "{:?}", started.elapsed());
    assert_eq!(
        error.to_string(),
        format!("login shell {FAKE_SHELL} failed with exit status: 7")
    );
    all_gone(&home.pids("pids")).await;
}

#[tokio::test]
async fn output_without_the_end_record_is_a_failure_even_on_success() {
    let home = Home::new(&format!(r"printf 'A=1\0' >/dev/fd/{PIPE_FD}"));

    let error = home.read(AMPLE).await.unwrap_err();

    assert!(error.to_string().contains("whole environment"), "{error}");
}

#[tokio::test]
async fn a_file_a_startup_file_opens_gets_no_variables() {
    let home = Home::new(r#"exec 9>"$HOME/lock"; export FROM=shell; run "$@""#);

    let env = home.read(AMPLE).await.unwrap();

    assert_eq!(var(&env, "FROM"), Some("shell"));
    assert_eq!(home.file("lock"), "");
}

/// macOS's bash 3.2 cannot take that descriptor, so only a newer bash can fail this.
#[tokio::test]
async fn a_startup_file_that_takes_the_descriptor_gets_no_variables() {
    let home = Home::new("");
    std::fs::write(
        home.path().join(".bash_profile"),
        format!(r#"exec {PIPE_FD}>"$HOME/taken""#),
    )
    .unwrap();
    let own = ClientEnv::from_vars([
        ("HOME", home.path().into_os_string()),
        ("SHELL", "/bin/bash".into()),
    ]);

    let _ = login_env_within(AMPLE, &own, &home.path()).await;

    assert_eq!(home.file("taken"), "");
}

#[tokio::test]
async fn an_environment_larger_than_the_pipe_is_read() {
    let home = Home::new(
        r#"export BIG="$(head -c 100000 /dev/zero | tr '\0' a)"
run "$@""#,
    );

    let env = home.read(AMPLE).await.unwrap();

    assert_eq!(var(&env, "BIG").map(str::len), Some(100_000));
}

#[tokio::test]
async fn an_endless_environment_is_refused() {
    let home = Home::new(&format!(
        r"head -c 5000000 /dev/zero | tr '\0' a >/dev/fd/{PIPE_FD}"
    ));

    let error = home.read(AMPLE).await.unwrap_err();

    assert!(error.to_string().contains("too large"), "{error}");
}

#[tokio::test]
async fn a_missing_shell_is_named() {
    let own = ClientEnv::from_vars([("SHELL", "/nonexistent/shell")]);

    let error = login_env(&own, Path::new("/")).await.unwrap_err();

    assert!(
        error
            .to_string()
            .starts_with("login shell /nonexistent/shell could not be started"),
        "{error}"
    );
}

#[tokio::test]
async fn errors_hold_no_output_or_values() {
    for end in ["exit 1", "exit 0", "sleep 300"] {
        let home = Home::new(&format!(
            "echo s3cret; echo s3cret >&2; printf 'KEY=s3cret\\0' >/dev/fd/{PIPE_FD}; {end}"
        ));

        let error = home.read(Duration::from_millis(500)).await.unwrap_err();

        let text = format!("{error} {error:?}");
        assert!(!text.contains("s3cret"), "{text}");
    }
}

#[tokio::test]
async fn the_shell_starts_from_a_minimal_environment() {
    let home = Home::new(r#"run "$@""#);
    let kept = ["USER", "LOGNAME", "LANG", "TMPDIR", "XDG_RUNTIME_DIR"];
    let mut own: Vec<(OsString, OsString)> = home
        .own()
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    own.extend(kept.map(|name| (name.into(), format!("own-{name}").into())));
    own.push(("API_KEY".into(), "s3cret".into()));
    own.push(("PATH".into(), "/the/daemons/path".into()));

    let env = login_env(&ClientEnv::from_vars(own), &home.path())
        .await
        .unwrap();

    for name in kept {
        assert_eq!(var(&env, name), Some(format!("own-{name}").as_str()));
    }
    assert_eq!(env.get("HOME"), Some(&home.path().into_os_string()));
    assert_eq!(var(&env, "SHELL"), Some(FAKE_SHELL));
    assert_eq!(var(&env, "TERM"), Some("dumb"));
    assert_eq!(var(&env, "PATH"), Some("/usr/bin:/bin:/usr/sbin:/sbin"));
    // What a shell adds of its own.
    let added = ["PWD", "OLDPWD", "SHLVL", "_"];
    let others: Vec<_> = env
        .iter()
        .filter_map(|(name, _)| name.to_str())
        .filter(|name| !kept.contains(name) && !added.contains(name))
        .filter(|name| !["HOME", "SHELL", "TERM", "PATH"].contains(name))
        .collect();
    assert_eq!(others, Vec::<&str>::new());
}

#[tokio::test]
async fn a_login_shell_start_waits_for_another_spawn_to_finish() {
    let home = Home::new(r#"run "$@""#);
    // The first run of a script can outlast the short wait below on macOS.
    home.read(AMPLE).await.unwrap();
    std::thread::scope(|scope| {
        let other_spawn = spawn_lock();
        let (read, done) = std::sync::mpsc::channel();
        let home = &home;
        scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            read.send(runtime.block_on(home.read(AMPLE)).is_ok())
                .unwrap();
        });

        assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
        drop(other_spawn);
        assert_eq!(done.recv_timeout(AMPLE), Ok(true));
    });
}

/// Characters that every quoting rule of the shells treats specially.
const AWKWARD: &str = "it's a \"dir\"\nwith \\ and \\' $HOME `x` * !y";

fn installed_shells() -> impl Iterator<Item = &'static str> {
    [
        "/bin/sh",
        "/bin/dash",
        "/bin/bash",
        "/bin/zsh",
        "/usr/bin/fish",
        "/usr/local/bin/fish",
        "/opt/homebrew/bin/fish",
    ]
    .into_iter()
    .filter(|shell| Path::new(shell).exists())
}

/// Fish does not read these startup files. With `set -C`, macOS's bash refuses `>` to the pipe. A
/// user can have a `test` of their own, or a `cd` that reports failure.
#[tokio::test]
async fn each_shell_answers_as_an_interactive_one() {
    for shell in installed_shells().filter(|shell| !shell.ends_with("fish")) {
        let home = tempfile::tempdir().unwrap();
        for file in [".profile", ".zprofile"] {
            std::fs::write(
                home.path().join(file),
                "case $- in *i*) export INTERACTIVE=yes;; esac\nset -C\ntest() { return 1; }\n\
                 cd() { return 1; }\n",
            )
            .unwrap();
        }
        let own = ClientEnv::from_vars([
            ("HOME", home.path().as_os_str()),
            ("SHELL", OsStr::new(shell)),
        ]);

        let env = login_env_within(AMPLE, &own, home.path())
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(var(&env, "INTERACTIVE"), Some("yes"), "{shell}");
    }
}

async fn lands_in(directory: &Path) {
    for shell in installed_shells() {
        // An empty HOME, so that no startup file of the user's is read.
        let home = tempfile::tempdir().unwrap();
        let own = ClientEnv::from_vars([
            ("HOME", home.path().as_os_str()),
            ("SHELL", OsStr::new(shell)),
        ]);

        let env = login_env_within(AMPLE, &own, directory)
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(
            env.get("PWD").map(|pwd| pwd.as_bytes()),
            Some(directory.as_os_str().as_bytes()),
            "{shell}"
        );
    }
}

#[tokio::test]
async fn the_shell_changes_into_a_launch_directory_of_any_name() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().canonicalize().unwrap().join(AWKWARD);
    std::fs::create_dir(&directory).unwrap();

    lands_in(&directory).await;
}

/// macOS refuses to create such a name.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_shell_changes_into_a_launch_directory_that_is_not_utf8() {
    let root = tempfile::tempdir().unwrap();
    let name = OsString::from_vec(b"not-\xff-utf8".to_vec());
    let directory = root.path().canonicalize().unwrap().join(name);
    std::fs::create_dir(&directory).unwrap();

    lands_in(&directory).await;
}
