//! Real sandboxed calls over a repo with several checkouts, and its git hooks folder.

use super::*;

#[tokio::test]
async fn the_configured_hooks_folder_is_read_only() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[".beads/hooks"]);
    let hooks = rig.root.join(".beads/hooks");
    test_git::git(
        &rig.root,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    // The policy is built once per root, so after the config.
    let rig = Rig::new(Some(rig.root.clone()), &[]);
    let (code, _, _) = rig.run("echo x > .beads/hooks/pre-commit").await;
    assert_ne!(code, 0, "a sandboxed command wrote a git hook");
    assert!(!hooks.join("pre-commit").exists());
    let (code, _, _) = rig.run("echo x > .git/hooks/h").await;
    assert_ne!(code, 0);
    let (code, _, _) = rig.run("mv .beads .moved").await;
    assert_ne!(code, 0);
    let (code, _, err) = rig.run("echo x > .beads/issues").await;
    assert_eq!(code, 0, "{err}");
}

/// A repo with a worktree nested in it and one elsewhere, and a Rig over `pick`ed checkout.
fn worktrees_rig(pick: usize, trust: DirectoryTrust) -> (tempfile::TempDir, Rig, [PathBuf; 3]) {
    let base = target_dir();
    let path = base.path().canonicalize().unwrap();
    let checkouts = [
        path.join("repo"),
        path.join("repo/.worktrees/nested"),
        path.join("elsewhere/far"),
    ];
    std::fs::create_dir(&checkouts[0]).unwrap();
    test_git::git(&checkouts[0], &["init", "-q"]);
    test_git::git(&checkouts[0], &["commit", "-q", "--allow-empty", "-m", "c"]);
    for (branch, at) in [("nested", &checkouts[1]), ("far", &checkouts[2])] {
        let at = at.to_str().unwrap();
        test_git::git(&checkouts[0], &["worktree", "add", "-q", "-b", branch, at]);
    }
    let rig = Rig::with_trust(Some(checkouts[pick].clone()), &[], trust);
    (base, rig, checkouts)
}

#[tokio::test]
async fn every_checkout_of_the_repo_is_writable_from_any_of_them() {
    if !enabled() {
        return;
    }
    for pick in 0..3 {
        let (base, rig, checkouts) = worktrees_rig(pick, DirectoryTrust::Trusted);
        for (i, checkout) in checkouts.iter().enumerate() {
            let file = checkout.join(format!("from{pick}-{i}"));
            let (code, _, err) = rig.run(&format!("echo x > '{}'", file.display())).await;
            assert_eq!(code, 0, "{err}");
            assert!(file.exists());
        }
        let outside = base.path().join("elsewhere/outside");
        let (code, _, _) = rig.run(&format!("echo x > '{}'", outside.display())).await;
        assert_ne!(code, 0);
    }
}

#[tokio::test]
async fn every_checkout_keeps_its_protected_paths() {
    if !enabled() {
        return;
    }
    let (_base, rig, [main, nested, far]) = worktrees_rig(1, DirectoryTrust::Trusted);
    for command in [
        format!("echo x > '{}/.git/config'", main.display()),
        format!("echo x > '{}/.git/hooks/h'", main.display()),
        format!("echo x > '{}/.git/worktrees/far/gitdir'", main.display()),
        format!("echo x > '{}/.git'", nested.display()),
        format!("echo x > '{}/.git'", far.display()),
        format!("rm -f '{}/.git'", far.display()),
        format!("mkdir '{}/.miso'", main.display()),
        format!("echo x > '{}/.miso/x'", far.display()),
        format!("mv '{}' '{}-moved'", far.display(), far.display()),
        format!(
            "mv '{}/.worktrees' '{}/moved'",
            main.display(),
            main.display()
        ),
    ] {
        let (code, _, _) = rig.run(&command).await;
        assert_ne!(code, 0, "{command}");
    }
    assert!(!main.join(".git/hooks/h").exists());
    assert!(!far.join(".miso/x").exists());
    assert!(far.join(".git").is_file());
}

#[tokio::test]
async fn an_untrusted_worktree_writes_no_checkout() {
    if !enabled() {
        return;
    }
    let (_base, rig, checkouts) = worktrees_rig(1, DirectoryTrust::Untrusted);
    for checkout in &checkouts {
        let (code, _, _) = rig
            .run(&format!("echo x > '{}/u'", checkout.display()))
            .await;
        assert_ne!(code, 0);
    }
}

#[tokio::test]
async fn a_planted_git_file_reaches_no_other_checkout() {
    if !enabled() {
        return;
    }
    let (base, _, [main, _, _]) = worktrees_rig(0, DirectoryTrust::Trusted);
    let evil = base.path().canonicalize().unwrap().join("evil");
    std::fs::create_dir(&evil).unwrap();
    let target = main.join(".git/worktrees/far");
    std::fs::write(evil.join(".git"), format!("gitdir: {}\n", target.display())).unwrap();
    let rig = Rig::new(Some(evil), &[]);
    let (code, _, _) = rig.run(&format!("echo x > '{}/p'", main.display())).await;
    assert_ne!(code, 0);
    assert!(!main.join("p").exists());
}

/// A sibling's path and a configured folder reach the Seatbelt profile as they are spelled.
#[tokio::test]
async fn odd_characters_in_protected_paths_keep_the_sandbox_working() {
    if !enabled() {
        return;
    }
    let base = target_dir();
    let path = base.path().canonicalize().unwrap();
    let repo = path.join("repo");
    let odd = path.join(r#"w "q" \b (x)+[y]{z}|^$"#);
    let hooks = repo.join(r#"h"ooks"#);
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(path.join("odd-home")).unwrap();
    test_git::git(&repo, &["init", "-q"]);
    test_git::git(&repo, &["commit", "-q", "--allow-empty", "-m", "c"]);
    let at = odd.to_str().unwrap();
    test_git::git(&repo, &["worktree", "add", "-q", "-b", "odd", at]);
    std::fs::create_dir(&hooks).unwrap();
    test_git::git(
        &repo,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    let rig = Rig::new(Some(repo.clone()), &[]);

    for file in [repo.join("normal"), odd.join("normal")] {
        let (code, _, err) = rig.run(&format!("echo x > '{}'", file.display())).await;
        assert_eq!(code, 0, "{err}");
    }
    for protected in [
        odd.join(".git"),
        odd.join(".miso"),
        hooks.join("pre-commit"),
    ] {
        let command = format!("echo x > '{}'", protected.display());
        let (code, _, _) = rig.run(&command).await;
        assert_ne!(code, 0, "{command}");
    }
    assert!(!hooks.join("pre-commit").exists());
}

#[tokio::test]
async fn no_link_on_the_way_to_the_hooks_folder_can_be_replaced() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&["real/hooks"]);
    let link = |from: &str, to: &str| std::os::unix::fs::symlink(to, rig.root.join(from)).unwrap();
    link("one", "two");
    link("two", "real");
    let hooks = rig.root.join("one/hooks");
    test_git::git(
        &rig.root,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    let rig = Rig::new(Some(rig.root.clone()), &[]);
    for command in ["rm one", "rm two", "echo x > real/hooks/pre-commit"] {
        let (code, _, _) = rig.run(command).await;
        // Linux cannot keep a link in place, only what it points at.
        if cfg!(target_os = "macos") || command.starts_with("echo") {
            assert_ne!(code, 0, "{command}");
        }
    }
}

/// Another checkout's linked `.miso` must not reach bwrap as a mount on a link.
#[tokio::test]
async fn a_siblings_linked_miso_dir_is_read_only_and_leaves_commands_working() {
    if !enabled() {
        return;
    }
    let (base, rig, [main, _, far]) = worktrees_rig(0, DirectoryTrust::Trusted);
    let shared = base.path().canonicalize().unwrap().join("shared-miso");
    std::fs::create_dir(&shared).unwrap();
    std::os::unix::fs::symlink(&shared, far.join(".miso")).unwrap();
    let rig = Rig::new(Some(rig.root.clone()), &[]);
    let (code, _, err) = rig.run("echo x > normal.txt").await;
    assert_eq!(code, 0, "{err}");
    for dir in [far.join(".miso"), shared] {
        let command = format!("echo x > '{}/planted'", dir.display());
        let (code, _, _) = rig.run(&command).await;
        assert_ne!(code, 0, "{command}");
    }
    assert!(main.join("normal.txt").exists());
}

/// Bubblewrap makes mount points for missing protected folders; a removed one has none to make.
#[tokio::test]
async fn removing_a_worktree_does_not_break_later_calls() {
    if !enabled() {
        return;
    }
    let (_base, rig, [_, nested, far]) = worktrees_rig(0, DirectoryTrust::Trusted);
    std::fs::remove_dir_all(&nested).unwrap();
    std::fs::remove_dir_all(&far).unwrap();
    let (code, _, err) = rig.run("echo x > still-works").await;
    assert_eq!(code, 0, "{err}");
}

/// Git resolves the hooks path again at each commit, so a folder on the way must not become a link.
#[tokio::test]
async fn a_folder_a_hooks_path_leaves_through_dot_dot_cannot_be_replaced() {
    if !enabled() {
        return;
    }
    for value in ["a/scripts/../../.githooks", "a/missing/../../.githooks"] {
        let (_base, rig) = repo_rig(&["a/scripts", ".githooks", "evil/x/y", "evil/.githooks"]);
        test_git::git(&rig.root, &["config", "core.hooksPath", value]);
        let rig = Rig::new(Some(rig.root.clone()), &[]);
        let folder = value.split("/..").next().unwrap();
        for command in [
            format!("mv {folder} gone && ln -s ../evil/x/y {folder}"),
            format!("rmdir {folder} && ln -s ../evil/x/y {folder}"),
            format!("ln -sfn ../evil/x/y {folder} && test -L {folder}"),
            "mv a gone && ln -s evil/x a".to_owned(),
            "echo x > .githooks/pre-commit".to_owned(),
        ] {
            let (code, _, _) = rig.run(&command).await;
            assert_ne!(code, 0, "{value}: {command}");
        }
        let (code, _, err) = rig
            .run("cd a/scripts && echo x > f && mv f g && echo y >> g && mkdir d && rm -r g d")
            .await;
        assert_eq!(code, 0, "{value}: {err}");
    }
}

/// The mounts are all that keeps these folders in place on Linux.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_command_cannot_undo_a_mount() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&["scripts", ".githooks"]);
    test_git::git(
        &rig.root,
        &["config", "core.hooksPath", "scripts/../.githooks"],
    );
    let rig = Rig::new(Some(rig.root.clone()), &[]);
    let (code, out, err) = rig.run("grep CapEff /proc/self/status").await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "CapEff:\t0000000000000000");
    for path in [".git", ".githooks", "scripts"] {
        let (code, _, err) = rig.run(&format!("umount -l {path}")).await;
        assert!(code != 0 && code != 127, "{path}: {code} {err}");
    }
    let (code, _, _) = rig.run("umount -l scripts; mv scripts gone").await;
    assert_ne!(code, 0);
}

#[tokio::test]
async fn a_repo_whose_config_git_cannot_read_is_read_only_until_it_can() {
    if !enabled() {
        return;
    }
    let (_base, rig) = repo_rig(&[".githooks"]);
    test_git::git(&rig.root, &["config", "core.hooksPath", ".githooks"]);
    let config = rig.root.join(".git/config");
    let good = std::fs::read(&config).unwrap();
    std::fs::write(&config, "[broken\n").unwrap();
    let rig = Rig::new(Some(rig.root.clone()), &[]);

    let (code, out, err) = rig.run("cat marker.txt && echo x > \"$TMPDIR/t\"").await;
    assert_eq!((code, out.as_str()), (0, "marker"), "{err}");
    assert!(err.contains("git config --get-all core.hooksPath"), "{err}");
    let shared = rig.home.join(".cache");
    std::fs::create_dir_all(&shared).unwrap();
    for file in [
        rig.root.join("f"),
        rig.root.join(".githooks/h"),
        shared.join("f"),
    ] {
        let (code, _, _) = rig.run(&format!("echo x > '{}'", file.display())).await;
        assert_ne!(code, 0, "{file:?}");
    }
    let (code, _, err) = rig.run_as("echo x > f", Run::Unsandboxed).await;
    assert_eq!((code, err.as_str()), (0, ""));

    std::fs::write(&config, good).unwrap();
    let (code, _, err) = rig.run("echo x > g").await;
    assert_eq!((code, err.as_str()), (0, ""));
    let (code, _, _) = rig.run("echo x > .githooks/pre-commit").await;
    assert_ne!(code, 0);
}
