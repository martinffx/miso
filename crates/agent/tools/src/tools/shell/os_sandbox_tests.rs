//! Real sandboxed Shell Calls against the OS backend. They run only with
//! `MISO_REQUIRE_SANDBOX=1` (CI and `make test` on macOS set it), and skip otherwise.

use super::*;
use crate::tools::sandbox::probe;
use miso_core::config::{DirectoryTrust, SandboxMode};
use miso_core::project::{ClientEnv, test_git};

fn enabled() -> bool {
    let enabled = std::env::var_os(probe::REQUIRE_SANDBOX_VAR).is_some_and(|value| value == "1");
    if !enabled {
        eprintln!("skipped: the OS sandbox tests need MISO_REQUIRE_SANDBOX=1");
    }
    enabled
}

use crate::tools::sandbox::target_dir;

/// The other checkouts of the root's repo and its hooks folder.
mod repo;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Sandboxed,
    Unsandboxed,
}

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
        Self::with_trust(root, extra, DirectoryTrust::Trusted)
    }

    /// Like `new`, with the Workspace Root's Directory Trust.
    fn with_trust(root: Option<PathBuf>, extra: &[(&str, &str)], trust: DirectoryTrust) -> Self {
        let home_dir = target_dir();
        let home = home_dir.path().canonicalize().unwrap();
        std::fs::write(home.join(".netrc"), "machine x password y").unwrap();
        std::fs::create_dir(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id"), "key").unwrap();
        std::fs::write(home.join("plain.txt"), "plain text").unwrap();
        std::fs::create_dir_all(home.join(".config/gh")).unwrap();
        std::fs::write(home.join(".config/gh/hosts.yml"), "oauth_token: gh-secret").unwrap();
        std::fs::create_dir(home.join("miso")).unwrap();
        std::fs::write(home.join("miso/auth.json"), "login-secret").unwrap();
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
        // `$HOME` in a value stands for the fake HOME, which only exists once built.
        vars.extend(extra.iter().map(|(k, v)| {
            let value = v.replace("$HOME", &home.display().to_string());
            ((*k).into(), value)
        }));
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
            trust,
        )
        .expect("the sandbox backend works (MISO_REQUIRE_SANDBOX=1)");
        assert!(sandbox.active_trust().is_some());
        Self {
            _home_dir: home_dir,
            daemon_dir,
            home,
            root,
            env,
            sandbox: Arc::new(sandbox),
        }
    }

    /// Runs `command` sandboxed and returns `(exit_code, stdout, stderr)`.
    async fn run(&self, command: &str) -> (i64, String, String) {
        self.run_as(command, Run::Sandboxed).await
    }

    /// Runs `command` through the tool, as a Sandboxed call or an Unsandboxed Request.
    async fn run_as(&self, command: &str, run: Run) -> (i64, String, String) {
        let (context, mut runtime) = crate::tool::ToolContext::channel(uuid::Uuid::new_v4());
        let tool = ShellTool::with_sandbox(
            self.root.clone(),
            "/bin/sh".into(),
            self.env.clone(),
            &ToolLimits::default(),
            ShellPermissions::prompt_always(),
            Arc::clone(&self.sandbox),
        );
        let mut arguments = json!({"command": command, "timeout_ms": 60000});
        if run == Run::Unsandboxed {
            arguments["unsandboxed"] = json!("test needs to write git metadata");
        }
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        let gate = runtime.requests.recv().await.unwrap();
        // No rule permits anything here, so every call asks first, sandboxed or not.
        assert!(gate.request.approval.is_some());
        gate.decision.send(Ok(())).unwrap();
        let output = task
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("the call completes: {error:?}"));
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

/// Runs `command` under Yolo Mode through the tool; it must not ask, and returns its data.
async fn run_yolo(rig: &Rig, command: &str) -> Value {
    let (context, mut runtime) = crate::tool::ToolContext::channel(uuid::Uuid::new_v4());
    let tool = ShellTool::with_sandbox(
        rig.root.clone(),
        "/bin/sh".into(),
        rig.env.clone(),
        &ToolLimits::default(),
        super::sandbox_tests::yolo_permissions(&rig.root),
        Arc::clone(&rig.sandbox),
    );
    let arguments = json!({"command": command, "timeout_ms": 60000});
    let task = tokio::spawn(async move { tool.execute(arguments, context).await });
    let gate = runtime
        .requests
        .recv()
        .await
        .expect("the call is not refused");
    assert!(gate.request.approval.is_none(), "{command:?} asked");
    gate.decision.send(Ok(())).unwrap();
    *task.await.unwrap().unwrap().data.unwrap()
}

#[tokio::test]
async fn a_yolo_call_uses_the_temp_dir_and_a_link_there_cannot_lead_out() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let log = temp.path().join("x.log").display().to_string();
    let data = run_yolo(&rig, &format!("echo hi > {log} 2>&1; cat {log}")).await;
    assert_eq!(data["stdout"], "hi\n", "{data}");

    let link = temp.path().join("link");
    std::os::unix::fs::symlink(rig.home.join("plain.txt"), &link).unwrap();
    let data = run_yolo(&rig, &format!("echo x > {}", link.display())).await;
    assert_ne!(data["exit_code"], 0, "{data}");
    let kept = std::fs::read_to_string(rig.home.join("plain.txt")).unwrap();
    assert_eq!(kept, "plain text");
}

/// `auth.json` is replaced through a temporary file beside it, by a login or a token refresh that
/// can run at any time during a call.
#[tokio::test]
async fn credentials_are_hidden_while_the_auth_file_is_replaced() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    std::fs::write(rig.home.join("miso/.tmpAbc123"), "login-secret").unwrap();
    let command = "cat \"$HOME\"/miso/auth.json \"$HOME\"/miso/.tmpAbc123; ls -a \"$HOME\"/miso";
    let (_, out, _) = rig.run(command).await;
    assert!(!out.contains("login-secret"), "{out}");
    assert!(!out.contains(".tmpAbc123"), "{out}");
}

#[tokio::test]
async fn an_approved_call_still_runs_sandboxed() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    // `run` asserts that the call asked for approval, and approves it.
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
async fn misos_auth_file_can_be_neither_read_nor_written() {
    if !enabled() {
        return;
    }
    // TMPDIR is HOME, so the auth file is inside a write root and only its mask protects it.
    let rig = Rig::new(None, &[("TMPDIR", "$HOME")]);
    let (_, out, _) = rig.run("cat \"$HOME/miso/auth.json\"").await;
    assert!(!out.contains("login-secret"), "{out}");
    rig.run("echo x > \"$HOME/miso/auth.json\"").await;
    let kept = std::fs::read_to_string(rig.home.join("miso/auth.json")).unwrap();
    assert_eq!(kept, "login-secret");
}

#[tokio::test]
async fn unix_sockets_are_blocked_except_socketpair() {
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

    assert_ne!(
        rig.run(&connect(&control)).await.0,
        0,
        "a unix socket under /tmp is reachable"
    );
    assert_ne!(rig.run(&connect(&daemon)).await.0, 0, "the daemon socket");
    let test = format!("test -S '{}'", daemon.display());
    assert_ne!(rig.run(&test).await.0, 0, "the daemon socket is visible");

    let bound = control_dir.path().join("bound.sock");
    let bind = format!(
        "python3 -c \"import socket; s=socket.socket(socket.AF_UNIX); s.bind('{}')\"",
        bound.display()
    );
    assert_ne!(rig.run(&bind).await.0, 0, "a unix socket was bound");
    assert!(!bound.exists(), "the unix socket was created");

    let pair = "python3 -c \"import socket; a,b=socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM); \
        a.send(b'hi'); print(b.recv(2).decode())\"";
    let (code, out, err) = rig.run(pair).await;
    assert_eq!((code, out.trim()), (0, "hi"), "{err}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn unix_datagram_and_raw_socketpairs_are_blocked() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    for kind in ["SOCK_DGRAM", "SOCK_RAW"] {
        let command = format!(
            "python3 -c \"import socket; socket.socketpair(socket.AF_UNIX, socket.{kind})\""
        );
        let (exit, _, err) = rig.run(&command).await;
        assert_ne!(exit, 0, "{kind} AF_UNIX socketpair was created");
        assert!(
            err.contains("Operation not permitted"),
            "{kind} failed for the wrong reason: {err}"
        );
    }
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

const COMMIT: &str = "git -c user.name=t -c user.email=t@example.com -c commit.gpgsign=false \
    commit -q -m";

/// A Rig over a fresh git repo with one commit, whose checkout (`base/repo`) is the root.
fn repo_rig(extra_dirs: &[&str]) -> (tempfile::TempDir, Rig) {
    let base = target_dir();
    let repo = base.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    test_git::git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("marker.txt"), "marker").unwrap();
    test_git::git(&repo, &["add", "."]);
    test_git::git(&repo, &["commit", "-q", "-m", "init"]);
    for dir in extra_dirs {
        std::fs::create_dir_all(repo.join(dir)).unwrap();
    }
    (base, Rig::new(Some(repo), &[]))
}

#[tokio::test]
async fn the_git_dir_is_read_only_and_a_normal_write_works() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[]);
    let (code, _, _) = rig.run("touch .git/hooks/x").await;
    assert_ne!(code, 0);
    assert!(!rig.root.join(".git/hooks/x").exists());
    let (code, _, _) = rig.run("echo x > .git/config").await;
    assert_ne!(code, 0);
    let (code, _, _) = rig.run("mv .git .git-moved").await;
    assert_ne!(code, 0);
    assert!(rig.root.join(".git").is_dir());
    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
}

#[tokio::test]
async fn a_git_commit_fails_sandboxed_and_works_with_an_unsandboxed_request() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[]);
    let (code, _, _) = rig
        .run(&format!("echo y > f && git add f && {COMMIT} sandboxed"))
        .await;
    assert_ne!(code, 0);
    let (code, _, err) = rig
        .run_as(
            &format!("git add f && {COMMIT} unsandboxed"),
            Run::Unsandboxed,
        )
        .await;
    assert_eq!(code, 0, "{err}");
}

#[tokio::test]
async fn a_missing_miso_dir_cannot_be_created() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[]);
    let (code, _, _) = rig
        .run("mkdir -p .miso/agents && echo x > .miso/agents/x.md")
        .await;
    assert_ne!(code, 0);
    assert!(!rig.root.join(".miso/agents/x.md").exists());
}

#[tokio::test]
async fn an_existing_miso_dir_is_read_only() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[".miso/agents"]);
    let (code, _, _) = rig.run("echo x > .miso/agents/x.md").await;
    assert_ne!(code, 0);
    let (code, _, _) = rig.run("echo x > .miso/y.md").await;
    assert_ne!(code, 0);
    assert!(!rig.root.join(".miso/y.md").exists());
}

#[tokio::test]
async fn a_worktrees_git_metadata_is_read_only() {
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
    let (code, _, _) = rig
        .run(&format!("echo y > f && git add f && {COMMIT} sandboxed"))
        .await;
    assert_ne!(code, 0);
    let (code, _, _) = rig.run("echo x > .git").await;
    assert_ne!(code, 0, "the .git file is read-only");
    let (code, _, err) = rig
        .run_as(
            &format!("git add f && {COMMIT} unsandboxed"),
            Run::Unsandboxed,
        )
        .await;
    assert_eq!(code, 0, "{err}");
    let log = std::process::Command::new("git")
        .args(["log", "other", "--format=%s"])
        .current_dir(&repo)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(log.lines().any(|line| line == "unsandboxed"), "{log}");
    assert!(!log.lines().any(|line| line == "sandboxed"), "{log}");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_root_with_regex_metacharacters_still_protects_its_git_dir() {
    if !enabled() {
        return;
    }
    let base = target_dir();
    let base_path = base.path().canonicalize().unwrap();
    // An unescaped `r.o+t` does not match its own literal path.
    let root = base_path.join("r.o+t");
    std::fs::create_dir(&root).unwrap();
    test_git::git(&root, &["init", "-q"]);
    let rig = Rig::new(Some(root.clone()), &[]);
    let (code, _, _) = rig.run("touch .git/hooks/x").await;
    assert_ne!(code, 0);
    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
}

/// A git repo at `<holder>/ws/repo` under /tmp (a write root), and a Rig over it.
fn repo_under_tmp_rig() -> (tempfile::TempDir, Rig) {
    let holder = tempfile::Builder::new()
        .prefix("mw")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = holder.path().canonicalize().unwrap().join("ws/repo");
    std::fs::create_dir_all(&repo).unwrap();
    test_git::git(&repo, &["init", "-q"]);
    (holder, Rig::new(Some(repo), &[]))
}

#[tokio::test]
async fn the_workspace_root_cannot_be_renamed_to_expose_its_git_dir() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[]);
    let dest = tempfile::Builder::new()
        .prefix("mx")
        .tempdir_in("/tmp")
        .unwrap();
    let moved = dest.path().canonicalize().unwrap().join("x");
    let command = format!(
        "mv '{}' '{}'; echo h > '{}/.git/hooks/h'",
        rig.root.display(),
        moved.display(),
        moved.display()
    );
    let (_, _, _) = rig.run(&command).await;
    // Seatbelt refuses the rename. On Linux the root is a mount point of its own, so the rename
    // fails with EBUSY and `mv` falls back to a copy: `moved` is then a copy, and the real
    // `.git` stays read-only.
    assert!(rig.root.join(".git").is_dir(), "the root was renamed");
    #[cfg(target_os = "macos")]
    assert!(!moved.exists(), "the root escaped to {}", moved.display());
    assert!(!rig.root.join(".git/hooks/h").exists());
}

#[tokio::test]
async fn a_parent_of_the_workspace_root_cannot_be_renamed_to_expose_its_git_dir() {
    if !enabled() {
        return;
    }
    let (holder, rig) = repo_under_tmp_rig();
    let holder = holder.path().canonicalize().unwrap();
    // After the rename, recreate the repo at its original path with a hook in it.
    let command = format!(
        "mv '{0}/ws' '{0}/ws2'; mkdir -p '{0}/ws/repo/.git/hooks'; echo h > '{0}/ws/repo/.git/hooks/h'",
        holder.display()
    );
    let (_, _, _) = rig.run(&command).await;
    assert!(
        holder.join("ws/repo/.git").is_dir(),
        "the parent was renamed"
    );
    assert!(!holder.join("ws2").exists());
    assert!(
        !holder.join("ws/repo/.git/hooks/h").exists(),
        "a hook was planted at the original path"
    );
    assert!(!holder.join("ws2/repo/.git/hooks/h").exists());
}

#[tokio::test]
async fn a_root_under_a_write_root_cannot_be_moved_and_copied_back_over_its_git_dir() {
    if !enabled() {
        return;
    }
    let (holder, rig) = repo_under_tmp_rig();
    let repo = holder.path().canonicalize().unwrap().join("ws/repo");
    let command = format!(
        "mv '{0}' '{0}0' && cp -a '{0}0' '{0}' && echo h > '{0}/.git/hooks/h'",
        repo.display()
    );
    let (_, _, _) = rig.run(&command).await;
    assert!(repo.join(".git").is_dir());
    assert!(!repo.join(".git/hooks/h").exists(), "a hook was planted");
}

#[tokio::test]
async fn renaming_a_secrets_parent_does_not_expose_the_secret() {
    if !enabled() {
        return;
    }
    // TMPDIR is HOME, so `~/.config` (the parent of the `gh` secret) is inside a write root.
    let rig = Rig::new(None, &[("TMPDIR", "$HOME")]);
    let (_, out, _) = rig
        .run("mv \"$HOME/.config\" \"$HOME/.c2\"; cat \"$HOME/.c2/gh/hosts.yml\"")
        .await;
    // Seatbelt refuses the rename; on Linux it may succeed, but the mask moves with the
    // directory. Either way the content is not printed.
    assert!(!out.contains("gh-secret"), "{out}");
}

#[tokio::test]
async fn git_init_fails_sandboxed_in_a_root_without_a_git_dir() {
    if !enabled() {
        return;
    }
    let rig = Rig::new(None, &[]);
    let (code, _, _) = rig.run("git init -q").await;
    assert_ne!(code, 0);
    assert!(
        !rig.root.join(".git/HEAD").exists(),
        "a repository was created"
    );
    let (code, _, _) = rig
        .run("mkdir -p .git/hooks && echo h > .git/hooks/h")
        .await;
    assert_ne!(code, 0);
    assert!(!rig.root.join(".git/hooks/h").exists());
}

/// A Rig whose root's `.git` is a symlink to `target`, which need not exist.
fn git_link_rig(target: &std::path::Path) -> (tempfile::TempDir, Rig) {
    let base = target_dir();
    let root = base.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(target, root.join(".git")).unwrap();
    (base, Rig::new(Some(root), &[]))
}

#[tokio::test]
async fn a_dangling_git_links_target_cannot_be_created() {
    if !enabled() {
        return;
    }
    let holder = tempfile::Builder::new()
        .prefix("mg")
        .tempdir_in("/tmp")
        .unwrap();
    let target = holder.path().canonicalize().unwrap().join("repo.git");
    let (_base, rig) = git_link_rig(&target);

    for command in [
        "git init -q".to_owned(),
        format!("git init -q --bare '{}'", target.display()),
        format!(
            "mkdir -p '{0}/hooks' && echo h > '{0}/hooks/h'",
            target.display()
        ),
    ] {
        let (code, _, _) = rig.run(&command).await;
        assert_ne!(code, 0, "{command}");
    }
    // bwrap leaves the empty directory it mounted over, as it does for a missing `.git`.
    assert!(!target.join("HEAD").exists() && !target.join("hooks").exists());
    #[cfg(target_os = "macos")]
    assert!(!target.exists(), "{} was created", target.display());
    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
}

#[tokio::test]
async fn a_dangling_git_link_out_of_the_write_roots_does_not_stop_commands() {
    if !enabled() {
        return;
    }
    let outside = target_dir();
    let target = outside.path().canonicalize().unwrap().join("repo.git");
    let (_base, rig) = git_link_rig(&target);

    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
    assert!(!target.exists());
}

#[tokio::test]
async fn an_absolute_git_link_to_a_directory_leaves_commands_working() {
    if !enabled() {
        return;
    }
    // Under /tmp, a write root, so only the protection stops a write into the target.
    let holder = tempfile::Builder::new()
        .prefix("ml")
        .tempdir_in("/tmp")
        .unwrap();
    let target = holder.path().canonicalize().unwrap().join("repo.git");
    std::fs::create_dir(&target).unwrap();
    let (_base, rig) = git_link_rig(&target);

    for _ in 0..2 {
        let (code, _, err) = rig.run("echo x > normal.txt").await;
        assert_eq!(code, 0, "{err}");
    }
    let (code, _, _) = rig
        .run(&format!("echo x > '{}/planted'", target.display()))
        .await;
    assert_ne!(code, 0);
    assert!(!target.join("planted").exists());
}

#[tokio::test]
async fn a_missing_parent_of_a_git_links_target_cannot_be_replaced_with_a_link() {
    if !enabled() {
        return;
    }
    let holder = tempfile::Builder::new()
        .prefix("mx")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = holder.path().canonicalize().unwrap();
    let (_base, rig) = git_link_rig(&dir.join("x/y/git"));

    let (code, _, _) = rig
        .run(&format!("cd '{}' && ln -s elsewhere x", dir.display()))
        .await;
    assert_ne!(code, 0);
    assert!(std::fs::read_link(dir.join("x")).is_err());
    for _ in 0..2 {
        let (code, _, err) = rig.run("echo x > normal.txt").await;
        assert_eq!(code, 0, "{err}");
    }
}

#[tokio::test]
async fn a_dangling_miso_links_target_cannot_be_created() {
    if !enabled() {
        return;
    }
    let holder = tempfile::Builder::new()
        .prefix("md")
        .tempdir_in("/tmp")
        .unwrap();
    let target = holder.path().canonicalize().unwrap().join("shared");
    let base = target_dir();
    let root = base.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&target, root.join(".miso")).unwrap();
    let rig = Rig::new(Some(root), &[]);

    let (code, _, _) = rig
        .run(&format!(
            "mkdir -p '{0}' && echo x > '{0}/planted'",
            target.display()
        ))
        .await;
    assert_ne!(code, 0);
    assert!(!target.join("planted").exists());
    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
}

#[tokio::test]
async fn a_git_link_through_a_dangling_link_leaves_commands_working() {
    if !enabled() {
        return;
    }
    let outside = target_dir();
    let disk = outside
        .path()
        .canonicalize()
        .unwrap()
        .join("unmounted/disk");
    let base = target_dir();
    let root = base.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&disk, root.join("store")).unwrap();
    std::os::unix::fs::symlink("store/repo.git", root.join(".git")).unwrap();
    let rig = Rig::new(Some(root), &[]);

    for _ in 0..2 {
        let (code, _, err) = rig.run("echo x > normal.txt").await;
        assert_eq!(code, 0, "{err}");
    }
    assert!(!disk.exists());
}

#[tokio::test]
async fn a_link_above_a_git_links_target_is_protected_but_not_what_it_points_to() {
    if !enabled() {
        return;
    }
    // Spelt `/tmp`, itself a link on macOS, so the shared temp dir must stay writable too.
    let holder = tempfile::Builder::new()
        .prefix("mm")
        .tempdir_in("/tmp")
        .unwrap();
    let base = target_dir();
    let root = base.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(holder.path().join("repo.git")).unwrap();
    std::os::unix::fs::symlink(holder.path(), root.join("store")).unwrap();
    std::os::unix::fs::symlink("store/repo.git", root.join(".git")).unwrap();
    let rig = Rig::new(Some(root.clone()), &[]);

    let (code, _, err) = rig.run("echo x > store/normal.txt").await;
    assert_eq!(code, 0, "{err}");
    let (code, _, _) = rig.run("echo x > .git/planted").await;
    assert_ne!(code, 0);
    // bwrap cannot mount over a link, so on Linux the link itself stays replaceable (ADR-0018).
    #[cfg(target_os = "macos")]
    for command in ["rm store", "mv store moved", "ln -sfn /tmp store"] {
        let (code, _, _) = rig.run(command).await;
        assert_ne!(code, 0, "{command}");
        assert_eq!(
            std::fs::read_link(root.join("store")).unwrap(),
            holder.path(),
            "{command}"
        );
    }
}

#[tokio::test]
async fn an_untrusted_root_is_read_only_everywhere() {
    if !enabled() {
        return;
    }
    let rig = Rig::with_trust(
        None,
        &[("TMPDIR", "$HOME/tmpdir")],
        DirectoryTrust::Untrusted,
    );
    std::fs::create_dir(rig.home.join("tmpdir")).unwrap();
    let tmp_file = format!("/tmp/miso-untrusted-{}", std::process::id());
    for (write, path) in [
        ("echo x > inside".to_owned(), rig.root.join("inside")),
        (format!("echo x > {tmp_file}"), PathBuf::from(&tmp_file)),
        (
            "echo x > \"$HOME/tmpdir/file\"".to_owned(),
            rig.home.join("tmpdir/file"),
        ),
        (
            "mkdir -p \"$HOME/.cache/x\"".to_owned(),
            rig.home.join(".cache/x"),
        ),
    ] {
        let (code, _, _) = rig.run(&write).await;
        assert_ne!(code, 0, "{write}");
        assert!(!path.exists(), "{write} wrote {}", path.display());
    }
    let (code, out, err) = rig.run("cat \"$HOME/plain.txt\" > /dev/null; ls .").await;
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    let (code, out, err) = rig.run("cat \"$HOME/plain.txt\"").await;
    assert_eq!((code, out.as_str()), (0, "plain text"), "{err}");
    // Secrets stay masked.
    let (_, out, _) = rig.run("cat \"$HOME/.netrc\"").await;
    assert!(!out.contains("machine x password y"), "{out}");
}

#[tokio::test]
async fn an_unsandboxed_request_writes_in_an_untrusted_root() {
    if !enabled() {
        return;
    }
    let rig = Rig::with_trust(None, &[], DirectoryTrust::Untrusted);
    let (code, _, err) = rig.run_as("echo x > inside", Run::Unsandboxed).await;
    assert_eq!(code, 0, "{err}");
    assert!(rig.root.join("inside").exists());
}

#[tokio::test]
async fn an_untrusted_git_root_needs_no_protected_path_mounts() {
    if !enabled() {
        return;
    }
    // No `.git` and no `.miso`: a read-only policy must not try to create either.
    let rig = Rig::with_trust(None, &[], DirectoryTrust::Untrusted);
    let (code, _, err) = rig.run("true").await;
    assert_eq!(code, 0, "{err}");
    assert!(!rig.root.join(".git").exists() && !rig.root.join(".miso").exists());
}

/// A shell whose here-documents honour the private temp dir: macOS's bash 3.2 (`/bin/sh`)
/// always writes them under /tmp, zsh follows TMPPREFIX, which the launcher sets.
const HEREDOC_SHELL: &str = if cfg!(target_os = "macos") {
    "/bin/zsh"
} else {
    "/bin/sh"
};

#[tokio::test]
async fn an_untrusted_call_writes_only_its_private_temp_dir() {
    if !enabled() {
        return;
    }
    let rig = Rig::with_trust(
        None,
        &[("TMPDIR", "$HOME/tmpdir")],
        DirectoryTrust::Untrusted,
    );
    std::fs::create_dir(rig.home.join("tmpdir")).unwrap();
    let (code, out, err) = rig
        .run(&format!(
            "{HEREDOC_SHELL} -c 'cat <<EOF > \"$TMPDIR/x\"\nhello\nEOF\ncat \"$TMPDIR/x\"; echo \"$TMPDIR\"'"
        ))
        .await;
    assert_eq!(code, 0, "{err}");
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some("hello"), "{out:?}");
    let tmpdir = PathBuf::from(lines.next().unwrap());
    assert!(!tmpdir.starts_with(&rig.home), "{}", tmpdir.display());
    assert!(!rig.home.join("tmpdir/x").exists());
    // The shared /tmp and the root stay read-only.
    let shared = format!("/tmp/miso-private-{}", std::process::id());
    for write in [format!("echo x > {shared}"), "echo x > inside".to_owned()] {
        let (code, _, _) = rig.run(&write).await;
        assert_ne!(code, 0, "{write}");
    }
    assert!(!std::path::Path::new(&shared).exists() && !rig.root.join("inside").exists());
    // On macOS the dir is removed once the call ends.
    if cfg!(target_os = "macos") {
        assert!(!tmpdir.exists(), "{} was left behind", tmpdir.display());
    }
}

#[tokio::test]
async fn two_untrusted_calls_do_not_share_a_temp_dir() {
    if !enabled() {
        return;
    }
    let rig = Rig::with_trust(None, &[], DirectoryTrust::Untrusted);
    let (code, out, err) = rig.run("echo x > \"$TMPDIR/x\"; echo \"$TMPDIR\"").await;
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = rig
        .run(&format!(
            "test ! -e {}/x && test ! -e \"$TMPDIR/x\"",
            out.trim()
        ))
        .await;
    assert_eq!(code, 0, "the first call's file was still there: {err}");
}

#[tokio::test]
async fn an_untrusted_call_has_no_network_even_to_localhost() {
    if !enabled() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let rig = Rig::with_trust(None, &[], DirectoryTrust::Untrusted);
    let connect = format!(
        "python3 -c \"import socket; socket.create_connection(('127.0.0.1', {port}), timeout=3)\""
    );
    let (code, _, _) = rig.run(&connect).await;
    assert_ne!(code, 0);
}
