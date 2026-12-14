use super::*;
use tempfile::TempDir;

/// A canonical dir outside the system temp dirs, so expected paths match the policy's output.
fn canonical_dir() -> (TempDir, PathBuf) {
    let tmp = crate::agent::tools::sandbox::target_dir();
    let path = tmp.path().canonicalize().unwrap();
    (tmp, path)
}

fn env(vars: &[(&str, &Path)]) -> ClientEnv {
    ClientEnv::from_vars(vars.iter().map(|(k, v)| (*k, v.as_os_str())))
}

fn policy(root: &Path, env: &ClientEnv, common: Option<PathBuf>, auth: &Path) -> SandboxPolicy {
    SandboxPolicy::new(root, env, common, auth, &root.join("daemon-run")).unwrap()
}

#[test]
fn lists_the_write_roots_and_files_from_the_client_env() {
    let (_guard, base) = canonical_dir();
    let (root, home, tmp) = (base.join("repo"), base.join("home"), base.join("tmp"));
    for dir in [&root, &home, &tmp] {
        std::fs::create_dir(dir).unwrap();
    }

    let policy = policy(
        &root,
        &env(&[("HOME", &home), ("TMPDIR", &tmp)]),
        None,
        &base.join("auth.json"),
    );

    let mut expected = vec![
        root.clone(),
        Path::new("/tmp").canonicalize().unwrap(),
        tmp.clone(),
        home.join(".cache"),
        home.join(".cargo/registry"),
        home.join(".cargo/git"),
    ];
    if cfg!(target_os = "macos") {
        expected.push(home.join("Library/Caches"));
    }
    let mut actual = policy.write_roots().to_vec();
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
    assert_eq!(policy.root(), root);
    assert!(
        policy
            .write_files()
            .contains(&home.join(".cargo/.package-cache"))
    );
    assert_eq!(policy.write_files().len(), 4);
    assert!(policy.socket_roots().contains(&tmp));
    assert!(
        policy
            .socket_roots()
            .contains(&Path::new("/tmp").canonicalize().unwrap())
    );
}

#[test]
fn a_worktree_adds_its_git_common_dir() {
    let (_guard, base) = canonical_dir();
    let (root, common) = (base.join("wt"), base.join("main/.git"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&common).unwrap();

    let policy = policy(&root, &ClientEnv::default(), Some(common.clone()), &base);

    assert!(policy.write_roots().contains(&common));
}

#[test]
fn a_plain_repo_common_dir_is_not_listed_beside_the_root() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();

    let policy = policy(&root, &ClientEnv::default(), Some(root.join(".git")), &base);

    assert!(policy.write_roots().contains(&root));
    assert!(!policy.write_roots().contains(&root.join(".git")));
}

#[test]
fn a_tmpdir_equal_to_the_system_temp_dir_is_listed_once() {
    let (_guard, root) = canonical_dir();

    let policy = policy(&root, &env(&[("TMPDIR", Path::new("/tmp"))]), None, &root);

    let system_tmp = Path::new("/tmp").canonicalize().unwrap();
    let count = |paths: &[PathBuf]| paths.iter().filter(|p| **p == system_tmp).count();
    assert_eq!(count(policy.write_roots()), 1);
    assert_eq!(count(policy.socket_roots()), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn the_system_temp_dir_is_private_tmp_on_macos() {
    let (_guard, root) = canonical_dir();

    let policy = policy(&root, &ClientEnv::default(), None, &root);

    assert!(
        policy
            .write_roots()
            .contains(&PathBuf::from("/private/tmp"))
    );
}

#[test]
fn secrets_are_tagged_by_kind_and_missing_ones_dropped() {
    let (_guard, base) = canonical_dir();
    let (root, home) = (base.join("repo"), base.join("home"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".netrc"), "x").unwrap();
    let auth = base.join("auth.json");
    std::fs::write(&auth, "{}").unwrap();

    let policy = policy(&root, &env(&[("HOME", &home)]), None, &auth);

    let mut secrets = policy.secrets().to_vec();
    secrets.sort_by(|a, b| a.path.cmp(&b.path));
    let mut expected = vec![
        Secret {
            path: home.join(".ssh"),
            kind: SecretKind::Dir,
        },
        Secret {
            path: home.join(".netrc"),
            kind: SecretKind::File,
        },
        Secret {
            path: auth,
            kind: SecretKind::File,
        },
    ];
    expected.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(secrets, expected);
}

#[test]
fn a_symlinked_secret_dir_is_listed_as_its_canonical_target() {
    let (_guard, base) = canonical_dir();
    let (root, home, real) = (base.join("repo"), base.join("home"), base.join("elsewhere"));
    for dir in [&root, &home, &real] {
        std::fs::create_dir(dir).unwrap();
    }
    std::os::unix::fs::symlink(&real, home.join(".ssh")).unwrap();

    let policy = policy(
        &root,
        &env(&[("HOME", &home)]),
        None,
        &base.join("auth.json"),
    );

    assert!(policy.secrets().contains(&Secret {
        path: real,
        kind: SecretKind::Dir,
    }));
}

#[test]
fn a_secret_under_a_write_root_is_still_listed() {
    let (_guard, root) = canonical_dir();
    std::fs::create_dir(root.join(".ssh")).unwrap();

    let policy = policy(
        &root,
        &env(&[("HOME", &root)]),
        None,
        &root.join("auth.json"),
    );

    assert!(policy.write_roots().contains(&root));
    assert!(policy.secrets().contains(&Secret {
        path: root.join(".ssh"),
        kind: SecretKind::Dir,
    }));
}

#[test]
fn a_missing_cache_dir_is_listed_canonical_by_its_existing_parent() {
    let (_guard, base) = canonical_dir();
    let (root, real_home) = (base.join("repo"), base.join("real"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&real_home).unwrap();
    let link = base.join("link");
    std::os::unix::fs::symlink(&real_home, &link).unwrap();

    let policy = policy(&root, &env(&[("HOME", &link)]), None, &base);

    assert!(policy.write_roots().contains(&real_home.join(".cache")));
    assert!(
        policy
            .write_roots()
            .contains(&real_home.join(".cargo/registry"))
    );
}

#[test]
fn without_home_there_are_no_home_entries() {
    let (_guard, root) = canonical_dir();

    let policy = policy(
        &root,
        &ClientEnv::default(),
        None,
        &root.join("absent.json"),
    );

    let system_tmp = Path::new("/tmp").canonicalize().unwrap();
    let mut roots = policy.write_roots().to_vec();
    roots.sort();
    let mut expected = vec![root.clone(), system_tmp];
    expected.sort();
    assert_eq!(roots, expected);
    assert!(policy.write_files().is_empty());
    assert!(policy.secrets().is_empty());
}

#[test]
fn the_daemon_runtime_dir_is_a_dir_secret_even_under_a_write_root() {
    let (_guard, base) = canonical_dir();
    let (root, daemon) = (base.join("repo"), base.join("repo/run"));
    std::fs::create_dir_all(&daemon).unwrap();

    let with = SandboxPolicy::new(
        &root,
        &ClientEnv::default(),
        None,
        &base.join("auth.json"),
        &daemon,
    )
    .unwrap();
    let missing = SandboxPolicy::new(
        &root,
        &ClientEnv::default(),
        None,
        &base.join("auth.json"),
        &base.join("gone"),
    )
    .unwrap();

    assert!(with.write_roots().contains(&root));
    assert_eq!(
        with.secrets(),
        [Secret {
            path: daemon,
            kind: SecretKind::Dir
        }]
    );
    assert!(missing.secrets().is_empty());
}

#[test]
fn the_runtime_dir_is_carried_when_it_exists() {
    let (_guard, base) = canonical_dir();
    let run = base.join("run");
    std::fs::create_dir(&run).unwrap();

    let with = policy(&base, &env(&[("XDG_RUNTIME_DIR", &run)]), None, &base);
    let missing = policy(
        &base,
        &env(&[("XDG_RUNTIME_DIR", &base.join("gone"))]),
        None,
        &base,
    );

    assert_eq!(with.runtime_dir(), Some(run.as_path()));
    assert_eq!(missing.runtime_dir(), None);
}

#[test]
fn scrub_env_drops_credentials_and_keeps_the_rest() {
    let dropped = [
        "OPENAI_API_KEY",
        "GH_TOKEN",
        "AWS_REGION",
        "SSH_AUTH_SOCK",
        "db_password",
        "client_secret",
    ];
    let kept = ["PATH", "HOME", "CARGO_HOME", "TOKENIZERS_PARALLELISM"];
    let env = ClientEnv::from_vars(dropped.iter().chain(&kept).map(|name| (*name, "v")));

    let scrubbed = scrub_env(&env);

    for name in dropped {
        assert!(scrubbed.get(name).is_none(), "{name} should be dropped");
    }
    for name in kept {
        assert!(scrubbed.get(name).is_some(), "{name} should be kept");
    }
}
