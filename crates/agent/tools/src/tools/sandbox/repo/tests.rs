//! What a trusted git checkout adds to the policy, driven through `SandboxPolicy::new`.

use super::super::launch::ShellSandbox;
use super::super::plan::{Availability, Backend};
use super::super::policy::SandboxPolicy;
use miso_core::config::{DirectoryTrust, SandboxMode};
use miso_core::project::ClientEnv;
use miso_core::project::test_git::git;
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
    let dir = crate::tools::sandbox::target_dir();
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

fn client_env(home: &Path) -> ClientEnv {
    ClientEnv::from_vars([
        ("HOME", home.as_os_str()),
        ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
    ])
}

fn policy_with(root: &Path, home: &Path, trust: DirectoryTrust) -> SandboxPolicy {
    SandboxPolicy::new(
        root,
        &client_env(home),
        &home.join("data/auth"),
        &home.join("run"),
        trust,
    )
    .unwrap()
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
    let dir = crate::tools::sandbox::target_dir();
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
    let dir = crate::tools::sandbox::target_dir();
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
            &f.base.join("data/auth"),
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
    assert!(through.protected().contains(&f.main.join("via")));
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
    let pruned = policy.without_removed_checkouts();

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

/// `SandboxPolicy::new` must come back: a read that blocks would hang the start of a Session.
#[test]
fn a_fifo_for_a_commondir_does_not_hang_the_policy() {
    let dir = crate::tools::sandbox::target_dir();
    let base = dir.path().canonicalize().unwrap();
    let (home, root) = (base.join("home"), base.join("evil"));
    fs::create_dir(&home).unwrap();
    init(&root);
    let fifo = root.join(".git/commondir");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());

    let (sent, built) = std::sync::mpsc::channel();
    std::thread::spawn(move || sent.send(policy(&root, &home).write_roots().len()));
    let built = built.recv_timeout(std::time::Duration::from_secs(3));
    // Let a blocked reader go, so a failure does not leave its thread behind.
    if built.is_err() {
        let _ = fs::write(&fifo, ".\n");
    }
    built.expect("the policy was not built in time");
}

#[test]
fn home_by_another_name_is_never_widened_to() {
    let f = fixture();
    fs::create_dir_all(f.main.join("users/me")).unwrap();
    let mut homes = Vec::new();
    for (name, target) in [
        ("to-main", f.main.clone()),
        ("below", f.main.join("users/me")),
    ] {
        let link = f.base.join(name);
        symlink(target, &link).unwrap();
        homes.push(link);
    }
    // macOS volumes ignore letter case by default.
    if cfg!(target_os = "macos") {
        homes.push(f.base.join("MAIN"));
        homes.push(f.base.join("MAIN/Users/Me"));
    }
    for home in homes {
        let policy = policy(&f.far, &home);
        assert!(!writable(&policy, &f.main.join("file")), "{home:?}");
        assert!(writable(&policy, &f.nested.join("file")), "{home:?}");
    }
}

#[test]
fn a_hooks_folder_behind_several_symlinks_keeps_every_link() {
    let f = fixture();
    let real = f.main.join("real/hooks");
    fs::create_dir_all(&real).unwrap();
    // one -> two -> real, then real/hooks: and the same chain ending in nothing.
    symlink("two", f.main.join("one")).unwrap();
    symlink(f.main.join("real"), f.main.join("two")).unwrap();
    symlink("second", f.main.join("first")).unwrap();
    symlink("later", f.main.join("second")).unwrap();

    hooks_path(&f.main, f.main.join("one/hooks").to_str().unwrap());
    let through = policy(&f.main, &f.home);
    for link in ["one", "two"] {
        assert!(
            through
                .protected()
                .named()
                .any(|path| *path == f.main.join(link)),
            "{link}"
        );
    }
    assert!(through.protected().contains(&real.join("pre-commit")));

    hooks_path(&f.main, f.main.join("first").to_str().unwrap());
    let dangling = policy(&f.main, &f.home);
    for link in ["first", "second"] {
        assert!(
            dangling
                .protected()
                .named()
                .any(|path| *path == f.main.join(link)),
            "{link}"
        );
    }
    assert!(
        dangling
            .protected()
            .contains(&f.main.join("later/pre-commit"))
    );
}

const INHERITED: &str = "MISO_TEST_INHERITED_REPO";

/// The Daemon's own `GIT_*` variables must not decide what the Client's repo is. The process
/// environment is shared by the tests, so the policy is built in a child test process.
#[test]
fn inherited_git_variables_change_nothing() {
    if let Some(base) = std::env::var_os(INHERITED).map(PathBuf::from) {
        let main = base.join("main");
        let policy = policy(&main, &base.join("home"));
        assert!(writable(&policy, &base.join("elsewhere/far/file")));
        assert!(policy.protected().contains(&main.join("real-hooks/x")));
        assert!(!policy.protected().contains(&main.join("decoy-hooks/x")));
        return;
    }
    let f = fixture();
    hooks_path(&f.main, "real-hooks");
    let decoy = f.base.join("decoy");
    init(&decoy);
    git(&decoy, &["config", "core.hooksPath", "decoy-hooks"]);
    let (git_dir, config) = (decoy.join(".git"), decoy.join(".git/config"));
    for (name, value) in [
        ("GIT_DIR", &git_dir),
        ("GIT_COMMON_DIR", &git_dir),
        ("GIT_CONFIG", &config),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tools::sandbox::repo::tests::inherited_git_variables_change_nothing",
            ])
            .env(INHERITED, &f.base)
            .env(name, value)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{name}: {stdout}");
        assert!(stdout.contains("1 passed"), "{name}: {stdout}");
    }
}

/// bwrap cannot mount on a link, so it is given only what links point at.
#[test]
fn bubblewrap_is_never_given_a_link_of_any_checkout() {
    let f = fixture();
    let (real, shared) = (f.main.join("real"), f.base.join("shared-miso"));
    fs::create_dir_all(real.join("hooks")).unwrap();
    fs::create_dir(&shared).unwrap();
    symlink("two", f.main.join("one")).unwrap();
    symlink("real", f.main.join("two")).unwrap();
    symlink(&shared, f.far.join(".miso")).unwrap();
    hooks_path(&f.main, f.main.join("one/hooks").to_str().unwrap());

    let policy = policy(&f.main, &f.home);
    let links = [f.main.join("one"), f.main.join("two"), f.far.join(".miso")];
    let argv = super::super::bwrap::argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "/bin/sh".as_ref(),
        "true".as_ref(),
    );
    for link in &links {
        assert!(policy.protected().contains(link), "{}", link.display());
        assert!(
            !argv.args.iter().any(|arg| arg == link.as_os_str()),
            "{}",
            link.display()
        );
    }
    for target in [real.join("hooks"), shared] {
        assert!(policy.protected().present().contains(&target));
        assert!(argv.args.iter().any(|arg| arg == target.as_os_str()));
    }
}

/// Only a removed checkout takes its missing paths with it; the first missing part of the way
/// to a dangling `.git` link's target stays.
#[test]
fn a_missing_git_link_target_is_kept_for_bubblewrap() {
    let f = fixture();
    let root = f.base.join("linked");
    fs::create_dir(&root).unwrap();
    symlink(f.base.join("gone/git"), root.join(".git")).unwrap();

    let policy = policy(&root, &f.home).without_removed_checkouts();

    assert!(
        policy
            .protected()
            .absent_dirs()
            .contains(&f.base.join("gone"))
    );
}

/// Runs the `write` or `edit` tool of a Session at `root` with `sandbox`, and says whether it was
/// refused as a Protected Path. Nothing else may stop it.
async fn refuses(sandbox: ShellSandbox, root: &Path, home: &Path, tool: &str, path: &str) -> bool {
    let registry = crate::tools::runtime_tools(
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
    .unwrap();
    let arguments = match tool {
        "write" => serde_json::json!({"path": path, "content": "x"}),
        _ => serde_json::json!({"path": path, "old_string": "old", "new_string": "x"}),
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
        Ok(_) => false,
        Err(crate::tool::ToolError::Failure { code, .. }) if code == "protected_path" => true,
        Err(error) => panic!("{path}: {error:?}"),
    }
}

/// The three Sandboxes a Session can have: none, a trusted root's and an untrusted root's.
fn sandboxes(root: &Path, home: &Path) -> [ShellSandbox; 3] {
    let active = |trust| {
        ShellSandbox::new(
            SandboxMode::On,
            Availability::Available(Backend::Seatbelt),
            || Ok(policy_with(root, home, trust)),
        )
        .unwrap()
    };
    [
        ShellSandbox::Off,
        active(DirectoryTrust::Trusted),
        active(DirectoryTrust::Untrusted),
    ]
}

#[tokio::test]
async fn the_file_tools_refuse_a_hooks_folder_whatever_the_sandbox() {
    let f = fixture();
    hooks_path(&f.main, ".beads/hooks");
    for checkout in [&f.main, &f.nested] {
        fs::create_dir_all(checkout.join(".beads/hooks")).unwrap();
        fs::write(checkout.join(".beads/hooks/pre-commit"), "old").unwrap();
        fs::write(checkout.join(".beads/notes"), "old").unwrap();
    }
    for sandbox in sandboxes(&f.main, &f.home) {
        for tool in ["write", "edit"] {
            for dir in ["", ".worktrees/nested/"] {
                let hook = format!("{dir}.beads/hooks/pre-commit");
                assert!(refuses(sandbox.clone(), &f.main, &f.home, tool, &hook).await);
                assert_eq!(fs::read_to_string(f.main.join(&hook)).unwrap(), "old");
                let notes = format!("{dir}.beads/notes");
                assert!(!refuses(sandbox.clone(), &f.main, &f.home, tool, &notes).await);
                fs::write(f.main.join(notes), "old").unwrap();
            }
        }
    }
}

#[tokio::test]
async fn the_write_tool_cannot_create_a_missing_hooks_folder_in_any_case() {
    let f = fixture();
    hooks_path(&f.main, ".githooks");
    for sandbox in sandboxes(&f.main, &f.home) {
        for path in [".githooks/pre-commit", ".GitHooks/pre-commit"] {
            assert!(refuses(sandbox.clone(), &f.main, &f.home, "write", path).await);
        }
        assert!(!f.main.join(".githooks").exists());
    }
}

#[tokio::test]
async fn the_write_tool_refuses_a_nested_worktrees_git_file() {
    let f = fixture();
    for sandbox in sandboxes(&f.main, &f.home) {
        let path = ".worktrees/nested/.git";
        assert!(refuses(sandbox, &f.main, &f.home, "write", path).await);
    }
}

#[test]
fn a_folder_a_hooks_path_leaves_through_dot_dot_stays_in_place_and_writable() {
    for value in ["a/scripts/../../.githooks", "link/../../.githooks"] {
        let f = fixture();
        for dir in ["a/scripts", ".githooks"] {
            fs::create_dir_all(f.main.join(dir)).unwrap();
        }
        symlink("a/scripts", f.main.join("link")).unwrap();
        hooks_path(&f.main, value);

        let policy = policy(&f.main, &f.home);

        let anchors = policy.protected().anchors();
        assert!(anchors.contains(&f.main.join("a/scripts")), "{value}");
        assert!(anchors.contains(&f.main.join("a")), "{value}");
        assert!(writable(&policy, &f.main.join("a/scripts/x")), "{value}");
        assert!(
            !writable(&policy, &f.main.join(".githooks/pre-commit")),
            "{value}"
        );
    }
}

/// Bubblewrap makes the missing folder, empty, and then the path leads somewhere.
#[test]
fn a_hooks_path_through_a_missing_folder_protects_it_and_where_it_would_lead() {
    let f = fixture();
    fs::create_dir(f.main.join(".githooks")).unwrap();
    hooks_path(&f.main, "missing/sub/../../.githooks");

    let policy = policy(&f.main, &f.home);

    assert!(!writable(&policy, &f.main.join("missing")));
    assert!(!writable(&policy, &f.main.join(".githooks/pre-commit")));
}

#[test]
fn a_hooks_path_through_very_many_missing_folders_is_followed_to_its_end() {
    let f = fixture();
    fs::create_dir(f.main.join(".githooks")).unwrap();
    let value = format!("{}.githooks", "missing/../".repeat(20_000));
    fs::write(
        f.home.join(".gitconfig"),
        format!("[core]\n\thooksPath = {value}\n"),
    )
    .unwrap();

    let policy = policy(&f.main, &f.home);

    assert!(!writable(&policy, &f.main.join(".githooks/pre-commit")));
}

/// A file cannot be left through `..`, and as a mount point it could not be replaced on saving.
#[test]
fn a_file_on_the_way_to_a_hooks_folder_is_no_anchor() {
    let f = fixture();
    fs::write(f.main.join("script"), "").unwrap();
    hooks_path(&f.main, "script/../.githooks");

    let policy = policy(&f.main, &f.home);

    assert!(
        !policy
            .protected()
            .anchors()
            .contains(&f.main.join("script"))
    );
}
