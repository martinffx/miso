use super::*;
use miso_core::config::DirectoryTrust;
use tempfile::TempDir;

/// A canonical dir outside the system temp dirs, so expected paths match the policy's output.
fn canonical_dir() -> (TempDir, PathBuf) {
    let tmp = crate::tools::sandbox::target_dir();
    let path = tmp.path().canonicalize().unwrap();
    (tmp, path)
}

fn env(vars: &[(&str, &Path)]) -> ClientEnv {
    ClientEnv::from_vars(vars.iter().map(|(k, v)| (*k, v.as_os_str())))
}

fn policy(root: &Path, env: &ClientEnv, auth: &Path) -> SandboxPolicy {
    SandboxPolicy::new(
        root,
        env,
        auth,
        &root.join("daemon-run"),
        DirectoryTrust::Trusted,
    )
    .unwrap()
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
        &base.join("data/auth.json"),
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
}

#[test]
fn a_plain_repo_protects_its_git_dir_and_a_missing_miso_dir() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();

    let policy = policy(&root, &ClientEnv::default(), &base);

    let protected = policy.protected();
    assert_eq!(protected.present(), [root.join(".git")]);
    assert_eq!(protected.absent_dirs(), [root.join(".miso")]);
    assert!(policy.write_roots().contains(&root));
    assert!(!policy.write_roots().contains(&root.join(".git")));
}

#[test]
fn an_existing_miso_dir_is_present_not_absent() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".miso/agents")).unwrap();

    let policy = policy(&root, &ClientEnv::default(), &base);

    assert_eq!(policy.protected().present(), [root.join(".miso")]);
    assert_eq!(policy.protected().absent_dirs(), [root.join(".git")]);
}

#[test]
fn a_worktree_protects_its_git_file_gitdir_target_and_common_dir() {
    let (_tmp, repo, other) = miso_core::project::test_git::repo_with_worktree();
    let (repo, other) = (repo.canonicalize().unwrap(), other.canonicalize().unwrap());
    let (_guard, base) = canonical_dir();

    let policy = policy(&other, &ClientEnv::default(), &base);

    let protected = policy.protected();
    let gitdir = repo.join(".git/worktrees/other").canonicalize().unwrap();
    let common = repo.join(".git").canonicalize().unwrap();
    assert_eq!(
        protected.present(),
        [other.join(".git"), gitdir.clone(), common.clone()]
    );
    assert!(!policy.write_roots().contains(&common));
    assert!(!policy.write_roots().contains(&gitdir));
}

#[test]
fn without_a_repo_a_missing_git_and_miso_are_both_protected() {
    let (_guard, root) = canonical_dir();

    let policy = policy(&root, &ClientEnv::default(), &root);

    assert!(policy.protected().present().is_empty());
    assert_eq!(
        policy.protected().absent_dirs(),
        [root.join(".git"), root.join(".miso")]
    );
    assert!(policy.protected().contains(&root.join(".git/config")));
}

#[test]
fn a_git_file_with_a_missing_target_protects_only_the_file() {
    let (_guard, root) = canonical_dir();
    std::fs::write(root.join(".git"), "gitdir: /nonexistent/elsewhere\n").unwrap();

    let policy = policy(&root, &ClientEnv::default(), &root);

    assert_eq!(policy.protected().present(), [root.join(".git")]);
}

#[test]
fn a_symlinked_git_dir_protects_the_link_and_its_target() {
    let (_guard, base) = canonical_dir();
    let (root, real) = (base.join("repo"), base.join("realgit"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, root.join(".git")).unwrap();

    let policy = policy(&root, &ClientEnv::default(), &base);

    assert_eq!(policy.protected().present(), [real]);
    assert!(policy.protected().contains(&root.join(".git")));
}

/// The Protected Paths of `root` with its `.git` linked to `target`, which need not exist.
fn protected_through_link(root: &Path, target: impl AsRef<Path>) -> ProtectedPaths {
    std::os::unix::fs::symlink(target, root.join(".git")).unwrap();
    ProtectedPaths::of(root)
}

#[test]
fn a_dangling_relative_git_link_protects_the_link_and_its_missing_target() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir(&root).unwrap();

    let protected = protected_through_link(&root, "../gitstore");

    assert!(protected.present().is_empty());
    assert!(protected.contains(&root.join(".git")));
    assert_eq!(
        protected.absent_dirs(),
        [base.join("gitstore"), root.join(".miso")]
    );
}

#[test]
fn a_dangling_absolute_git_link_names_its_target_by_the_existing_canonical_ancestor() {
    let (_guard, base) = canonical_dir();
    let (root, real) = (base.join("repo"), base.join("real"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, base.join("alias")).unwrap();

    let protected = protected_through_link(&root, base.join("alias/gone/git"));

    assert_eq!(
        protected.absent_dirs(),
        [real.join("gone"), root.join(".miso")]
    );
}

#[test]
fn a_chain_of_git_links_protects_its_missing_end() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::os::unix::fs::symlink("../b", root.join("sub/a")).unwrap();

    let protected = protected_through_link(&root, "sub/a");

    assert!(protected.present().is_empty());
    assert!(protected.contains(&root.join(".git")));
    assert_eq!(
        protected.absent_dirs(),
        [root.join("b"), root.join(".miso")]
    );
}

#[test]
fn every_link_of_a_chain_that_resolves_is_protected() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("b")).unwrap();
    std::os::unix::fs::symlink("b", root.join("a")).unwrap();

    let protected = protected_through_link(&root, "a");

    assert_eq!(protected.present(), [root.join("b")]);
    assert!(protected.named().any(|path| *path == root.join("a")));
    assert_eq!(protected.absent_dirs(), [root.join(".miso")]);
}

#[test]
fn a_missing_directory_above_a_git_links_target_is_protected() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("store")).unwrap();

    let protected = protected_through_link(&root, "store/x/y/git");

    assert_eq!(
        protected.absent_dirs(),
        [root.join("store/x"), root.join(".miso")]
    );
}

#[test]
fn a_dangling_link_above_a_git_links_target_is_followed() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(base.join("unmounted/disk"), root.join("store")).unwrap();

    let protected = protected_through_link(&root, "store/repo.git");

    assert!(protected.named().any(|path| *path == root.join("store")));
    assert_eq!(
        protected.absent_dirs(),
        [base.join("unmounted"), root.join(".miso")]
    );
}

/// Only the link by name: making where it points read-only too would close the whole directory
/// (`/private/tmp`, for a target spelt `/tmp/...` on macOS).
#[test]
fn a_link_above_a_git_links_target_that_resolves_is_protected_by_name_only() {
    let (_guard, base) = canonical_dir();
    let (root, disk) = (base.join("repo"), base.join("disk"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir_all(disk.join("repo.git")).unwrap();
    std::os::unix::fs::symlink(&disk, root.join("store")).unwrap();

    let protected = protected_through_link(&root, "store/repo.git");

    assert_eq!(protected.present(), [disk.join("repo.git")]);
    assert!(protected.contains(&root.join("store")));
    assert!(!protected.contains(&disk.join("other")));
}

#[test]
fn a_link_above_a_git_files_target_is_protected_by_name_only() {
    let (_guard, base) = canonical_dir();
    let (root, disk) = (base.join("repo"), base.join("disk"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir_all(disk.join("repo.git")).unwrap();
    std::os::unix::fs::symlink(&disk, root.join("store")).unwrap();
    std::fs::write(root.join(".git"), "gitdir: store/repo.git\n").unwrap();

    let protected = ProtectedPaths::of(&root);

    assert_eq!(
        protected.present(),
        [root.join(".git"), disk.join("repo.git")]
    );
    assert!(protected.contains(&root.join("store")));
    assert!(!protected.contains(&disk.join("other")));
}

#[test]
fn the_missing_target_of_a_dangling_miso_link_is_protected() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::os::unix::fs::symlink("../shared/miso", root.join(".miso")).unwrap();

    let protected = ProtectedPaths::of(&root);

    assert!(protected.contains(&root.join(".miso")));
    assert_eq!(protected.absent_dirs(), [base.join("shared")]);
}

#[test]
fn a_git_link_loop_has_no_target() {
    let (_guard, root) = canonical_dir();

    let protected = protected_through_link(&root, ".git");

    assert!(protected.present().is_empty());
    assert!(protected.contains(&root.join(".git")));
    assert_eq!(protected.absent_dirs(), [root.join(".miso")]);
}

/// Bubblewrap makes the missing folder, empty, and then the link leads somewhere.
#[test]
fn a_link_through_a_missing_folder_protects_it_and_where_it_would_lead() {
    for exists in [false, true] {
        let (_guard, base) = canonical_dir();
        let root = base.join("repo");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir(&root).unwrap();
        if exists {
            std::fs::create_dir(&elsewhere).unwrap();
        }

        let protected = protected_through_link(&root, "missing/../elsewhere");

        assert!(protected.absent_dirs().contains(&root.join("missing")));
        assert!(protected.contains(&elsewhere.join("config")), "{exists}");
    }
}

#[test]
fn a_folder_a_git_or_miso_link_leaves_through_dot_dot_stays_in_place() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    for dir in ["one", "two", "git", "miso", "modules/sub"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::os::unix::fs::symlink("two/../miso", root.join(".miso")).unwrap();

    let linked = protected_through_link(&root, "one/../git");
    assert_eq!(linked.anchors(), [root.join("one"), root.join("two")]);
    assert!(!linked.contains(&root.join("one/x")));

    std::fs::remove_file(root.join(".git")).unwrap();
    std::fs::write(root.join(".git"), "gitdir: modules/sub/../../git\n").unwrap();
    let named = ProtectedPaths::of(&root);
    assert!(named.anchors().contains(&root.join("modules/sub")));
    assert!(named.present().contains(&root.join("git")));
}

#[test]
fn protected_paths_contain_themselves_and_whatever_is_below_them() {
    let (_guard, base) = canonical_dir();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let protected = ProtectedPaths::of(&root);

    assert!(protected.contains(&root.join(".git")));
    assert!(protected.contains(&root.join(".git/hooks/pre-commit")));
    assert!(protected.contains(&root.join(".miso")));
    assert!(protected.contains(&root.join(".miso/agents/x.md")));
    assert!(!protected.contains(&root.join(".github/workflows")));
    assert!(!protected.contains(&root.join(".gitignore")));
    assert!(!protected.contains(&root.join("src/main.rs")));
}

#[test]
fn a_tmpdir_equal_to_the_system_temp_dir_is_listed_once() {
    let (_guard, root) = canonical_dir();

    let policy = policy(&root, &env(&[("TMPDIR", Path::new("/tmp"))]), &root);

    let system_tmp = Path::new("/tmp").canonicalize().unwrap();
    let count = policy
        .write_roots()
        .iter()
        .filter(|p| **p == system_tmp)
        .count();
    assert_eq!(count, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn the_system_temp_dir_is_private_tmp_on_macos() {
    let (_guard, root) = canonical_dir();

    let policy = policy(&root, &ClientEnv::default(), &root);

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
    let auth = base.join("data/auth.json");
    std::fs::create_dir(base.join("data")).unwrap();
    std::fs::write(&auth, "{}").unwrap();

    let policy = policy(&root, &env(&[("HOME", &home)]), &auth);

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
            path: base.join("data"),
            kind: SecretKind::Dir,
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
        &base.join("data/auth.json"),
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
        &root.join("data/auth.json"),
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

    let policy = policy(&root, &env(&[("HOME", &link)]), &base);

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

    let policy = policy(&root, &ClientEnv::default(), &root.join("absent/auth.json"));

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
        &base.join("data/auth.json"),
        &daemon,
        DirectoryTrust::Trusted,
    )
    .unwrap();
    let missing = SandboxPolicy::new(
        &root,
        &ClientEnv::default(),
        &base.join("data/auth.json"),
        &base.join("gone"),
        DirectoryTrust::Trusted,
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

    let with = policy(&base, &env(&[("XDG_RUNTIME_DIR", &run)]), &base);
    let missing = policy(
        &base,
        &env(&[("XDG_RUNTIME_DIR", &base.join("gone"))]),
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

#[test]
fn an_untrusted_root_gets_a_read_only_policy_that_keeps_its_masks() {
    let (_guard, base) = canonical_dir();
    let (root, home, tmp, run) = (
        base.join("repo"),
        base.join("home"),
        base.join("tmp"),
        base.join("run"),
    );
    for dir in [&root, &home, &tmp, &run, &home.join(".ssh")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let env = env(&[("HOME", &home), ("TMPDIR", &tmp), ("XDG_RUNTIME_DIR", &run)]);
    let build = |trust| {
        SandboxPolicy::new(
            &root,
            &env,
            &base.join("data/auth.json"),
            &base.join("daemon"),
            trust,
        )
        .unwrap()
    };

    let untrusted = build(DirectoryTrust::Untrusted);
    let trusted = build(DirectoryTrust::Trusted);

    assert_eq!(untrusted.trust(), DirectoryTrust::Untrusted);
    assert!(untrusted.write_roots().is_empty());
    assert!(untrusted.write_files().is_empty());
    assert_eq!(*untrusted.protected(), ProtectedPaths::default());
    assert_eq!(untrusted.root(), root);
    assert_eq!(untrusted.secrets(), trusted.secrets());
    assert_eq!(
        untrusted.secrets(),
        [Secret {
            path: home.join(".ssh"),
            kind: SecretKind::Dir
        }]
    );
    assert_eq!(untrusted.runtime_dir(), Some(run.as_path()));
    assert!(trusted.write_roots().contains(&root));
    assert!(
        !trusted.protected().present().is_empty() || !trusted.protected().absent_dirs().is_empty()
    );
}

/// Miso's credential directory at an OS default location stays hidden when `XDG_DATA_HOME` moved the
/// one in use, so an old login left behind is not readable either.
#[test]
fn miso_credential_directories_at_the_default_locations_are_secrets() {
    let (_guard, base) = canonical_dir();
    let (root, home) = (base.join("repo"), base.join("home"));
    std::fs::create_dir(&root).unwrap();
    let defaults = [
        home.join(".local/share/miso"),
        home.join("Library/Application Support/miso"),
    ];
    for dir in &defaults {
        std::fs::create_dir_all(dir).unwrap();
    }

    let policy = policy(&root, &env(&[("HOME", &home)]), &base.join("xdg/auth.json"));

    for dir in defaults {
        assert!(
            policy.secrets().iter().any(|secret| secret.path == dir),
            "{}",
            dir.display()
        );
    }
}

#[test]
fn a_file_on_the_way_through_a_git_link_is_no_anchor() {
    let (_guard, root) = canonical_dir();
    std::fs::write(root.join("file"), "").unwrap();

    let protected = protected_through_link(&root, "file/../git");

    assert!(protected.anchors().is_empty());
}
