//! Real sandboxed Shell Calls against the OS backend. They run only with
//! `MISO_REQUIRE_SANDBOX=1` (CI sets it; set it locally to run them), and skip otherwise.

use super::*;
use crate::agent::tools::sandbox::probe;
use crate::config::SandboxMode;
use crate::project::{ClientEnv, test_git};

fn enabled() -> bool {
    let enabled = std::env::var_os(probe::REQUIRE_SANDBOX_VAR).is_some_and(|value| value == "1");
    if !enabled {
        eprintln!("skipped: the OS sandbox tests need MISO_REQUIRE_SANDBOX=1");
    }
    enabled
}

use crate::agent::tools::sandbox::target_dir;

struct Rig {
    _home_dir: tempfile::TempDir,
    /// The fake Daemon runtime dir, short so a socket path fits `sun_path`.
    daemon_dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    env: ClientEnv,
    sandbox: Arc<ShellSandbox>,
}

impl Rig {
    /// A fake HOME with credentials, a Workspace Root, and a real `On` Sandbox over them.
    fn new(root: Option<PathBuf>, extra: &[(&str, &str)]) -> Self {
        let home_dir = target_dir();
        let home = home_dir.path().canonicalize().unwrap();
        std::fs::write(home.join(".netrc"), "machine x password y").unwrap();
        std::fs::create_dir(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id"), "key").unwrap();
        std::fs::write(home.join("plain.txt"), "plain text").unwrap();
        let root = root.unwrap_or_else(|| {
            let root = home.join("work");
            std::fs::create_dir(&root).unwrap();
            root
        });
        let mut vars: Vec<(String, String)> = vec![
            ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
            ("HOME".into(), home.display().to_string()),
            ("FOO_TOKEN".into(), "s3cret".into()),
            ("KEEP_ME".into(), "kept".into()),
        ];
        vars.extend(extra.iter().map(|(k, v)| ((*k).into(), (*v).into())));
        let env = ClientEnv::from_vars(vars);
        let daemon_dir = tempfile::Builder::new()
            .prefix("mr")
            .tempdir_in("/tmp")
            .unwrap();
        let sandbox = probe::shell_sandbox(
            SandboxMode::On,
            &root,
            &env,
            &home.join("miso/auth.json"),
            daemon_dir.path(),
        )
        .expect("the sandbox backend works (MISO_REQUIRE_SANDBOX=1)");
        assert!(sandbox.active_mode().is_some());
        Self {
            _home_dir: home_dir,
            daemon_dir,
            home,
            root,
            env,
            sandbox: Arc::new(sandbox),
        }
    }

    /// Runs `command` through the tool and returns `(exit_code, stdout, stderr)`.
    async fn run(&self, command: &str) -> (i64, String, String) {
        let (context, mut runtime) = crate::tool::ToolContext::channel(uuid::Uuid::new_v4());
        let tool = ShellTool::with_sandbox(
            self.root.clone(),
            "/bin/sh".into(),
            self.env.clone(),
            &ToolLimits::default(),
            ShellPermissions::prompt_always(),
            Arc::clone(&self.sandbox),
        );
        let arguments = json!({"command": command, "timeout_ms": 60000});
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        let gate = runtime.requests.recv().await.unwrap();
        assert!(gate.request.approval.is_none(), "On mode has no gate");
        gate.decision.send(Ok(())).unwrap();
        let output = task.await.unwrap().expect("the call completes");
        let data = *output.data.unwrap();
        (
            data["exit_code"].as_i64().unwrap_or(-1),
            data["stdout"].as_str().unwrap().to_owned(),
            data["stderr"].as_str().unwrap().to_owned(),
        )
    }
}

#[tokio::test]
async fn writes_outside_the_roots_fail_and_inside_succeed() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let (code, _, _) = rig.run("echo x > \"$HOME/outside\"").await;
    assert_ne!(code, 0);
    assert!(!rig.home.join("outside").exists());
    let (code, _, err) = rig.run("echo x > inside").await;
    assert_eq!(code, 0, "{err}");
    assert!(rig.root.join("inside").exists());
}

#[tokio::test]
async fn external_connections_fail_and_loopback_works() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let external =
        "python3 -c \"import socket; socket.create_connection(('1.1.1.1', 53), timeout=3)\"";
    let (code, _, _) = rig.run(external).await;
    assert_ne!(code, 0);
    let loopback = "python3 -c \"import socket; s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen(1); \
        c=socket.create_connection(('127.0.0.1', s.getsockname()[1])); a,_=s.accept(); c.send(b'hi'); print(a.recv(2).decode())\"";
    let (code, out, err) = rig.run(loopback).await;
    assert_eq!((code, out.trim()), (0, "hi"), "{err}");
}

#[tokio::test]
async fn credential_files_and_env_vars_are_hidden() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    // bwrap masks a directory with an empty tmpfs, so assert on content, not exit codes.
    let (_, out, _) = rig.run("cat \"$HOME/.netrc\"").await;
    assert!(!out.contains("machine x password y"), "{out}");
    assert_ne!(rig.run("test -e \"$HOME/.ssh/id\"").await.0, 0);
    let (code, out, err) = rig.run("cat \"$HOME/plain.txt\"").await;
    assert_eq!((code, out.as_str()), (0, "plain text"), "{err}");
    let (_, out, _) = rig.run("printenv FOO_TOKEN; printenv KEEP_ME").await;
    assert_eq!(out.trim(), "kept");
}

#[tokio::test]
async fn the_daemon_runtime_dir_is_hidden_and_other_sockets_work() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let daemon = rig.daemon_dir.path().join("d.sock");
    let _daemon_listener = std::os::unix::net::UnixListener::bind(&daemon).unwrap();
    let control_dir = tempfile::Builder::new()
        .prefix("mc")
        .tempdir_in("/tmp")
        .unwrap();
    let control = control_dir.path().join("c.sock");
    let _control_listener = std::os::unix::net::UnixListener::bind(&control).unwrap();
    let connect = |path: &std::path::Path| {
        format!(
            "python3 -c \"import socket; s=socket.socket(socket.AF_UNIX); s.connect('{}')\"",
            path.display()
        )
    };

    let (code, _, err) = rig.run(&connect(&control)).await;
    assert_eq!(code, 0, "the control socket is reachable: {err}");
    assert_ne!(rig.run(&connect(&daemon)).await.0, 0, "the daemon socket");
    let test = format!("test -S '{}'", daemon.display());
    assert_ne!(rig.run(&test).await.0, 0, "the daemon socket is visible");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_user_runtime_dir_is_hidden() {
    if !enabled() {
        return;
    }
    let runtime = tempfile::tempdir().unwrap();
    let _bus = std::os::unix::net::UnixListener::bind(runtime.path().join("bus")).unwrap();
    let dir = runtime.path().canonicalize().unwrap();
    let rig = Rig::new(None, &[("XDG_RUNTIME_DIR", dir.to_str().unwrap())]);
    assert_ne!(rig.run("test -S \"$XDG_RUNTIME_DIR/bus\"").await.0, 0);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn launchd_is_out_of_reach() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let (open, _, _) = rig.run("open -g -a TextEdit").await;
    if open == 0 {
        let _ = std::process::Command::new("pkill")
            .args(["-x", "TextEdit"])
            .status();
    }
    let (submit, _, _) = rig
        .run("launchctl submit -l miso.sandbox.test -- /usr/bin/true")
        .await;
    if submit == 0 {
        let _ = std::process::Command::new("launchctl")
            .args(["remove", "miso.sandbox.test"])
            .status();
    }
    assert_ne!(open, 0, "open escaped the sandbox");
    assert_ne!(submit, 0, "launchctl submit escaped the sandbox");
}

#[tokio::test]
async fn git_commit_works_in_a_worktree_whose_repo_is_outside_the_roots() {
    if !enabled() {
        return;
    }
    let base = target_dir();
    let base_path = base.path().canonicalize().unwrap();
    let repo = base_path.join("repo");
    let other = base_path.join("other");
    std::fs::create_dir(&repo).unwrap();
    test_git::git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("marker.txt"), "marker").unwrap();
    test_git::git(&repo, &["add", "."]);
    test_git::git(&repo, &["commit", "-q", "-m", "init"]);
    test_git::git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            other.to_str().unwrap(),
        ],
    );
    let rig = Rig::new(Some(other.clone()), &[]);
    let commit = "echo y > f && git add f && git -c user.name=t -c user.email=t@example.com \
        -c commit.gpgsign=false commit -q -m sandboxed";
    let (code, _, err) = rig.run(commit).await;
    assert_eq!(code, 0, "{err}");
    let log = std::process::Command::new("git")
        .args(["log", "other", "--format=%s"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&log.stdout).contains("sandboxed"));
}
