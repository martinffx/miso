//! A checkout whose git config cannot be read is read-only until it can.

use super::*;
use crate::tool::{ToolError, ToolRegistry};

const BROKEN: &str = "[broken\n";

fn session(sandbox: ShellSandbox, root: &Path, home: &Path) -> ToolRegistry {
    crate::tools::runtime_tools(
        root.to_path_buf(),
        "/bin/sh".into(),
        client_env(home),
        &Default::default(),
        Default::default(),
        &[],
        crate::tools::ShellGate {
            permissions: miso_core::shell_permissions::ShellPermissions::prompt_always(),
            sandbox: std::sync::Arc::new(sandbox),
        },
    )
    .unwrap()
}

/// The code `tool` fails with, or `None` when it wrote.
async fn failure(registry: &ToolRegistry, tool: &str, path: &str) -> Option<String> {
    let arguments = match tool {
        "write" => serde_json::json!({"path": path, "content": "new"}),
        _ => serde_json::json!({"path": path, "old_string": "old", "new_string": "new"}),
    };
    let tool = registry.lookup(tool, &arguments, "build").unwrap();
    let (context, mut runtime) = crate::tool::ToolContext::channel(uuid::Uuid::new_v4());
    let gates = tokio::spawn(async move {
        while let Some(gate) = runtime.requests.recv().await {
            gate.decision.send(Ok(())).unwrap();
        }
    });
    let result = tool.execute(arguments, context).await;
    gates.abort();
    match result {
        Ok(_) => None,
        Err(ToolError::Failure { code, .. }) => Some(code),
        Err(error) => panic!("{path}: {error:?}"),
    }
}

#[test]
fn a_config_git_cannot_read_leaves_nothing_writable() {
    let worktree_config = |f: &Fixture| {
        git(&f.main, &["config", "extensions.worktreeConfig", "true"]);
        f.main.join(".git/worktrees/far/config.worktree")
    };
    let of_the_repo = |f: &Fixture| f.main.join(".git/config");
    let of_the_user = |f: &Fixture| f.home.join(".gitconfig");
    let configs: [&dyn Fn(&Fixture) -> PathBuf; 3] = [&worktree_config, &of_the_repo, &of_the_user];
    for config in configs {
        let f = fixture();
        let config = config(&f);
        fs::write(&config, BROKEN).unwrap();

        let policy = policy(&f.main, &f.home);

        assert!(policy.write_roots().is_empty(), "{config:?}");
        assert!(policy.write_files().is_empty(), "{config:?}");
        assert_eq!(policy.trust(), DirectoryTrust::Trusted);
    }
}

#[test]
fn a_repo_whose_git_dir_cannot_be_looked_into_is_no_folder_without_git() {
    use std::os::unix::fs::PermissionsExt;
    let set = |dir: &Path, mode| {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
    };
    let f = fixture();
    let git_dir = f.main.join(".git");
    set(&git_dir, 0o000);
    let closed = policy(&f.main, &f.home);
    set(&git_dir, 0o700);
    assert!(closed.write_roots().is_empty());

    fs::create_dir(git_dir.join("commondir")).unwrap();
    assert!(policy(&f.main, &f.home).write_roots().is_empty());
}

#[test]
fn a_git_file_that_cannot_be_read_is_not_taken_for_no_repo() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    fs::set_permissions(f.far.join(".git"), fs::Permissions::from_mode(0o000)).unwrap();

    assert!(policy(&f.far, &f.home).write_roots().is_empty());
}

/// Git takes such a folder for no repo, so no hook runs there.
#[test]
fn a_git_file_that_names_no_git_dir_leaves_the_root_writable() {
    let dir = crate::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let (home, root) = (base.join("home"), base.join("root"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(base.join("file"), "").unwrap();
    for target in ["../gone", "../file", "../file/below"] {
        fs::write(root.join(".git"), format!("gitdir: {target}\n")).unwrap();
        let policy = policy(&root, &home);
        assert!(writable(&policy, &root.join("file")), "{target}");
    }
}

/// The Linux Sandbox leaves an empty `.git` behind in a root without git.
#[test]
fn a_root_that_is_no_repo_stays_writable() {
    let dir = crate::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let (home, root) = (base.join("home"), base.join("root"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(home.join(".gitconfig"), BROKEN).unwrap();
    assert!(writable(&policy(&root, &home), &root.join("file")));

    fs::create_dir(root.join(".git")).unwrap();
    assert!(writable(&policy(&root, &home), &root.join("file")));
}

#[tokio::test]
async fn the_file_tools_write_again_once_git_can_read_the_config() {
    for sandbox in 0..3 {
        let f = fixture();
        hooks_path(&f.main, ".githooks");
        fs::write(f.main.join("file"), "old").unwrap();
        let config = f.main.join(".git/config");
        let good = fs::read(&config).unwrap();
        fs::write(&config, BROKEN).unwrap();
        let [off, trusted, untrusted] = sandboxes(&f.main, &f.home);
        let sandbox = [off, trusted, untrusted].into_iter().nth(sandbox).unwrap();
        let session = session(sandbox, &f.main, &f.home);

        for tool in ["write", "edit"] {
            let code = failure(&session, tool, "file").await;
            assert_eq!(code.as_deref(), Some("hooks_unreadable"));
        }
        assert_eq!(fs::read_to_string(f.main.join("file")).unwrap(), "old");

        fs::write(&config, good).unwrap();
        assert_eq!(failure(&session, "edit", "file").await, None);
        let code = failure(&session, "write", ".githooks/pre-commit").await;
        assert_eq!(code.as_deref(), Some("protected_path"));
    }
}
