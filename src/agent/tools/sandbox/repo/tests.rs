//! What a trusted git checkout adds to the policy, driven through `SandboxPolicy::new`.

use super::super::policy::SandboxPolicy;
use crate::config::DirectoryTrust;
use crate::project::ClientEnv;
use crate::project::test_git::git;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// A repo with a worktree nested in it and one elsewhere, all under `target/`, and a fake HOME.
struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    main: PathBuf,
    nested: PathBuf,
    far: PathBuf,
}

fn init(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "c"]);
}

fn add_worktree(repo: &Path, at: &Path) {
    let name = at.file_name().unwrap().to_str().unwrap();
    git(
        repo,
        &["worktree", "add", "-q", "-b", name, at.to_str().unwrap()],
    );
}

fn fixture() -> Fixture {
    let dir = crate::agent::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let (home, main) = (base.join("home"), base.join("main"));
    let (nested, far) = (main.join(".worktrees/nested"), base.join("elsewhere/far"));
    fs::create_dir_all(&home).unwrap();
    init(&main);
    add_worktree(&main, &nested);
    add_worktree(&main, &far);
    Fixture {
        _dir: dir,
        base,
        home,
        main,
        nested,
        far,
    }
}

fn policy_with(root: &Path, home: &Path, trust: DirectoryTrust) -> SandboxPolicy {
    let env = ClientEnv::from_vars([
        ("HOME", home.as_os_str()),
        ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
    ]);
    SandboxPolicy::new(root, &env, &home.join("auth"), &home.join("run"), trust).unwrap()
}

fn policy(root: &Path, home: &Path) -> SandboxPolicy {
    policy_with(root, home, DirectoryTrust::Trusted)
}

fn writable(policy: &SandboxPolicy, path: &Path) -> bool {
    policy.write_roots().iter().any(|r| path.starts_with(r)) && !policy.protected().contains(path)
}

#[test]
fn every_checkout_is_writable_from_any_of_them() {
    let f = fixture();
    for root in [&f.main, &f.nested, &f.far] {
        let policy = policy(root, &f.home);
        for checkout in [&f.main, &f.nested, &f.far] {
            assert!(
                writable(&policy, &checkout.join("file")),
                "{} from {}",
                checkout.display(),
                root.display()
            );
        }
        assert!(!writable(&policy, &f.base.join("file")));
        assert!(!writable(&policy, &f.base.join("elsewhere/file")));
    }
}

#[test]
fn every_checkout_keeps_its_git_data_and_miso_dir_read_only() {
    let f = fixture();
    fs::create_dir(f.far.join(".miso")).unwrap();
    for root in [&f.main, &f.nested, &f.far] {
        let policy = policy(root, &f.home);
        let protected = policy.protected();
        for path in [
            f.main.join(".git/config"),
            f.main.join(".git/hooks/pre-commit"),
            f.main.join(".git/worktrees/far/config.worktree"),
            f.main.join(".miso/agents/x.md"),
            f.nested.join(".git"),
            f.nested.join(".miso"),
            f.far.join(".git"),
            f.far.join(".miso/x"),
        ] {
            assert!(
                protected.contains(&path),
                "{} from {}",
                path.display(),
                root.display()
            );
        }
        assert!(protected.absent_dirs().contains(&f.main.join(".miso")));
        assert!(protected.present().contains(&f.far.join(".miso")));
    }
}

#[test]
fn relative_links_are_followed() {
    let dir = crate::agent::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let (main, other) = (base.join("main"), base.join("other"));
    init(&main);
    git(&main, &["config", "worktree.useRelativePaths", "true"]);
    add_worktree(&main, &other);
    let link = fs::read_to_string(other.join(".git")).unwrap();
    assert!(link.contains(".."), "git wrote a relative link: {link}");

    fs::create_dir(base.join("home")).unwrap();
    assert!(writable(
        &policy(&other, &base.join("home")),
        &main.join("f")
    ));
    assert!(writable(
        &policy(&main, &base.join("home")),
        &other.join("f")
    ));
}

#[test]
fn an_untrusted_checkout_writes_nothing() {
    let f = fixture();
    let policy = policy_with(&f.main, &f.home, DirectoryTrust::Untrusted);
    assert!(policy.write_roots().is_empty());
    assert!(policy.protected().present().is_empty());
}

/// A victim checkout that nothing links to the Workspace Root `evil`.
fn victim(f: &Fixture) -> PathBuf {
    let victim = f.base.join("victim");
    init(&victim);
    victim
}

#[test]
fn a_git_file_pointing_at_another_repo_gains_nothing() {
    let f = fixture();
    let evil = f.base.join("evil");
    fs::create_dir(&evil).unwrap();
    for target in [f.main.join(".git/worktrees/far"), f.main.join(".git")] {
        fs::write(evil.join(".git"), format!("gitdir: {}\n", target.display())).unwrap();
        let policy = policy(&evil, &f.home);
        for checkout in [&f.main, &f.nested, &f.far] {
            assert!(!writable(&policy, &checkout.join("file")), "{target:?}");
        }
    }
}

#[test]
fn a_symlinked_git_entry_gains_nothing() {
    let f = fixture();
    let evil = f.base.join("evil");
    fs::create_dir(&evil).unwrap();
    for target in [f.main.join(".git"), f.far.join(".git")] {
        let _ = fs::remove_file(evil.join(".git"));
        symlink(&target, evil.join(".git")).unwrap();
        let policy = policy(&evil, &f.home);
        assert!(!writable(&policy, &f.main.join("file")), "{target:?}");
        assert!(!writable(&policy, &f.far.join("file")), "{target:?}");
    }
}

#[test]
fn a_planted_worktree_entry_gains_nothing() {
    let f = fixture();
    let victim = victim(&f);
    let entry = f.main.join(".git/worktrees/planted");
    fs::create_dir(&entry).unwrap();
    fs::write(entry.join("commondir"), "../..\n").unwrap();
    let plain = f.base.join("plain");
    fs::create_dir(&plain).unwrap();
    // A victim's `.git` dir, its own worktree's `.git` file, a folder with none, a link to the
    // victim from inside the repo, and the root of the filesystem.
    let victim_worktree = f.base.join("victim-wt");
    add_worktree(&victim, &victim_worktree);
    symlink(&victim_worktree, f.main.join("link")).unwrap();
    for target in [
        victim.join(".git"),
        victim_worktree.join(".git"),
        plain.join(".git"),
        f.main.join("link/.git"),
        PathBuf::from("/.git"),
    ] {
        fs::write(entry.join("gitdir"), format!("{}\n", target.display())).unwrap();
        let policy = policy(&f.main, &f.home);
        for outside in [&victim, &victim_worktree, &plain] {
            assert!(!writable(&policy, &outside.join("file")), "{target:?}");
        }
        assert!(!policy.write_roots().contains(&PathBuf::from("/")));
    }
}

#[test]
fn a_worktree_entry_that_is_a_symlink_gains_nothing() {
    let f = fixture();
    // The entry and the checkout agree with each other, but the entry lives outside the repo.
    let (entry, checkout) = (f.base.join("entry"), f.base.join("checkout"));
    fs::create_dir(&entry).unwrap();
    fs::create_dir(&checkout).unwrap();
    fs::write(
        entry.join("commondir"),
        format!("{}\n", f.main.join(".git").display()),
    )
    .unwrap();
    fs::write(
        entry.join("gitdir"),
        format!("{}\n", checkout.join(".git").display()),
    )
    .unwrap();
    let listed = f.main.join(".git/worktrees/planted");
    symlink(&entry, &listed).unwrap();
    fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", listed.display()),
    )
    .unwrap();

    assert!(!writable(&policy(&f.main, &f.home), &checkout.join("file")));
}

#[test]
fn a_git_dir_naming_another_common_dir_gains_nothing() {
    let f = fixture();
    let evil = f.base.join("evil");
    init(&evil);
    fs::write(
        evil.join(".git/commondir"),
        format!("{}\n", f.main.join(".git").display()),
    )
    .unwrap();
    let policy = policy(&evil, &f.home);
    assert!(!writable(&policy, &f.main.join("file")));
    assert!(!writable(&policy, &f.far.join("file")));
}

#[test]
fn a_missing_or_relinked_worktree_is_skipped() {
    let f = fixture();
    fs::remove_dir_all(&f.far).unwrap();
    // `nested`'s `.git` no longer points back at its own entry.
    let other = f.main.join(".git/worktrees/far");
    fs::write(
        f.nested.join(".git"),
        format!("gitdir: {}\n", other.display()),
    )
    .unwrap();

    let policy = policy(&f.main, &f.home);

    assert!(!writable(&policy, &f.far.join("file")));
    assert!(!policy.protected().contains(&f.nested.join(".miso")));
}

#[test]
fn bare_repos_separate_git_dirs_and_submodules_do_not_widen() {
    let dir = crate::agent::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("home");
    fs::create_dir(&home).unwrap();
    let seed = base.join("seed");
    init(&seed);
    let seed_path = seed.to_str().unwrap();

    // Worktrees of a bare repo, also of one that is itself named `.git`.
    let mut roots = Vec::new();
    for (bare, name) in [("bare.git", "a"), ("project/.git", "b")] {
        let bare = base.join(bare);
        fs::create_dir_all(bare.parent().unwrap()).unwrap();
        git(
            &base,
            &["clone", "-q", "--bare", seed_path, bare.to_str().unwrap()],
        );
        let (one, two) = (base.join(name), base.join(format!("{name}2")));
        add_worktree(&bare, &one);
        add_worktree(&bare, &two);
        roots.push((one, two));
    }
    // A separate git dir with a linked worktree.
    let (separate, data) = (base.join("separate"), base.join("data/store.git"));
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    git(
        &base,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            data.to_str().unwrap(),
            separate.to_str().unwrap(),
        ],
    );
    git(&separate, &["commit", "-q", "--allow-empty", "-m", "c"]);
    let separate_worktree = base.join("sw");
    add_worktree(&separate, &separate_worktree);
    roots.push((separate_worktree.clone(), separate.clone()));
    roots.push((separate_worktree, base.join("data")));
    // A submodule does not reach its superproject.
    let outer = base.join("outer");
    init(&outer);
    git(
        &outer,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            seed_path,
            "sub",
        ],
    );
    roots.push((outer.join("sub"), outer.clone()));

    for (root, other) in roots {
        let policy = policy(&root, &home);
        assert!(writable(&policy, &root.join("file")), "{root:?}");
        assert!(
            !writable(&policy, &other.join("file")),
            "{root:?} {other:?}"
        );
    }
}

#[test]
fn home_and_its_ancestors_are_never_widened_to() {
    let f = fixture();
    // HOME is the main checkout, or lies under it: the worktrees still share, HOME does not.
    for home in [f.main.clone(), f.main.join("users/me")] {
        fs::create_dir_all(&home).unwrap();
        let policy = policy(&f.far, &home);
        assert!(!policy.write_roots().contains(&f.main), "{home:?}");
        assert!(!writable(&policy, &f.main.join("file")), "{home:?}");
    }
    // HOME under a listed worktree.
    let home = f.far.join("home");
    fs::create_dir(&home).unwrap();
    let policy = policy(&f.main, &home);
    assert!(!writable(&policy, &f.far.join("file")));
    assert!(writable(&policy, &f.nested.join("file")));
}

#[test]
fn without_a_known_home_nothing_is_widened() {
    let f = fixture();
    for env in [
        ClientEnv::default(),
        ClientEnv::from_vars([("HOME", f.base.join("gone"))]),
    ] {
        let policy = SandboxPolicy::new(
            &f.far,
            &env,
            &f.base.join("auth"),
            &f.base.join("run"),
            DirectoryTrust::Trusted,
        )
        .unwrap();
        assert!(!writable(&policy, &f.main.join("file")));
    }
}

fn hooks_path(dir: &Path, value: &str) {
    git(dir, &["config", "core.hooksPath", value]);
}

#[test]
fn an_absolute_hooks_folder_in_any_checkout_is_read_only_from_all_of_them() {
    let f = fixture();
    let hooks = f.main.join(".beads/hooks");
    fs::create_dir_all(&hooks).unwrap();
    hooks_path(&f.main, hooks.to_str().unwrap());
    for root in [&f.main, &f.nested, &f.far] {
        let policy = policy(root, &f.home);
        assert!(!writable(&policy, &hooks.join("pre-commit")), "{root:?}");
        assert!(writable(&policy, &f.main.join(".beads/issues")));
    }
}

#[test]
fn a_relative_hooks_folder_is_read_only_in_every_checkout() {
    let f = fixture();
    hooks_path(&f.main, "tools/hooks");
    fs::create_dir_all(f.main.join("tools/hooks")).unwrap();
    fs::create_dir_all(f.far.join("tools")).unwrap();

    let policy = policy(&f.nested, &f.home);

    let protected = policy.protected();
    for checkout in [&f.main, &f.nested, &f.far] {
        assert!(protected.contains(&checkout.join("tools/hooks/pre-commit")));
    }
    // A missing folder cannot be created, from the first missing part down.
    assert!(protected.present().contains(&f.main.join("tools/hooks")));
    assert!(protected.absent_dirs().contains(&f.far.join("tools/hooks")));
    assert!(protected.absent_dirs().contains(&f.nested.join("tools")));
}

#[test]
fn per_worktree_and_global_hooks_folders_count() {
    let f = fixture();
    git(&f.main, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &f.far,
        &["config", "--worktree", "core.hooksPath", "own-hooks"],
    );
    fs::write(
        f.home.join(".gitconfig"),
        "[core]\n\thooksPath = global-hooks\n",
    )
    .unwrap();

    let policy = policy(&f.main, &f.home);

    let protected = policy.protected();
    assert!(protected.contains(&f.far.join("own-hooks/pre-commit")));
    assert!(protected.contains(&f.main.join("global-hooks/pre-commit")));
    assert!(!protected.contains(&f.main.join("own-hooks/pre-commit")));
}

#[test]
fn a_symlinked_hooks_folder_protects_the_link_and_its_target() {
    let f = fixture();
    let real = f.main.join("scripts/hooks");
    fs::create_dir_all(&real).unwrap();
    let hooks = f.main.join(".git/hooks");
    fs::remove_dir_all(&hooks).unwrap();
    symlink(&real, &hooks).unwrap();

    assert!(!writable(
        &policy(&f.far, &f.home),
        &real.join("pre-commit")
    ));

    // A configured folder reached through a link, and a link to nothing yet.
    symlink("scripts", f.main.join("via")).unwrap();
    symlink("later", f.main.join("dangling")).unwrap();
    hooks_path(&f.main, f.main.join("via/hooks").to_str().unwrap());
    let through = policy(&f.main, &f.home);
    assert!(through.protected().present().contains(&f.main.join("via")));
    assert!(through.protected().contains(&real));
    assert!(writable(&through, &f.main.join("scripts/build")));
    hooks_path(&f.main, "dangling");
    let dangling = policy(&f.main, &f.home);
    assert!(dangling.protected().contains(&f.main.join("dangling")));
    assert!(
        dangling
            .protected()
            .contains(&f.main.join("later/pre-commit"))
    );
}

#[test]
fn a_hooks_folder_outside_the_write_roots_adds_nothing() {
    let f = fixture();
    let before = policy(&f.main, &f.home);
    for value in ["/dev/null", "/", "/usr/share/hooks"] {
        hooks_path(&f.main, value);
        let policy = policy(&f.main, &f.home);
        assert_eq!(policy.protected(), before.protected(), "{value}");
    }
}

#[test]
fn a_removed_worktree_leaves_no_folder_for_bubblewrap_to_create() {
    let f = fixture();
    let policy = policy(&f.main, &f.home);
    assert!(
        policy
            .protected()
            .absent_dirs()
            .contains(&f.far.join(".miso"))
    );

    fs::remove_dir_all(&f.far).unwrap();
    let pruned = policy.without_vanished_absent_dirs();

    assert!(
        !pruned
            .protected()
            .absent_dirs()
            .contains(&f.far.join(".miso"))
    );
    for kept in [&f.main, &f.nested] {
        assert!(
            pruned
                .protected()
                .absent_dirs()
                .contains(&kept.join(".miso"))
        );
    }
}

#[test]
fn bubblewrap_binds_every_checkout_then_its_protected_paths_read_only() {
    let f = fixture();
    let policy = policy(&f.nested, &f.home);
    let argv = super::super::bwrap::argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "/bin/sh".as_ref(),
        "true".as_ref(),
    );
    let args: Vec<&Path> = argv.args.iter().map(Path::new).collect();
    let position = |flag: &str, path: &Path| {
        args.windows(2)
            .rposition(|pair| pair == [Path::new(flag), path])
            .unwrap_or_else(|| panic!("{flag} {} not in {args:?}", path.display()))
    };
    for checkout in [&f.main, &f.far] {
        assert!(
            position("--bind-try", checkout) < position("--ro-bind-try", &checkout.join(".git"))
        );
    }
    // The nested worktree cannot be moved out from under its read-only binds.
    for anchor in [f.main.join(".worktrees"), f.nested.clone()] {
        assert!(
            position("--bind-try", &anchor) < position("--ro-bind-try", &f.nested.join(".git"))
        );
    }
    for checkout in [&f.main, &f.nested, &f.far] {
        position("--tmpfs", &checkout.join(".miso"));
    }
}

#[test]
fn an_unreadable_git_config_widens_nothing() {
    let f = fixture();
    git(&f.main, &["config", "extensions.worktreeConfig", "true"]);
    fs::write(
        f.main.join(".git/worktrees/far/config.worktree"),
        "[broken\n",
    )
    .unwrap();

    let policy = policy(&f.main, &f.home);

    assert!(!writable(&policy, &f.far.join("file")));
    assert!(writable(&policy, &f.main.join("file")));
}
