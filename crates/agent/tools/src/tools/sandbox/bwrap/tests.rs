use super::*;
use crate::tools::sandbox::policy::{ProtectedPaths, SecretKind};

fn strings(argv: &Argv) -> Vec<String> {
    argv.args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn position(args: &[String], needle: &[&str]) -> usize {
    args.windows(needle.len())
        .position(|window| window == needle)
        .unwrap_or_else(|| panic!("{needle:?} not in {args:?}"))
}

#[test]
fn builds_the_golden_argv() {
    let policy = SandboxPolicy::for_test(
        "/work/repo",
        &["/work/repo", "/tmp"],
        &["/home/u/.cargo/.package-cache"],
        &[
            ("/home/u/.ssh", SecretKind::Dir),
            ("/home/u/.netrc", SecretKind::File),
        ],
        Some("/run/user/1000"),
    )
    .with_protected_for_test(ProtectedPaths::for_test(
        &["/work/repo/.git", "/main/.git"],
        &["/work/repo/.miso"],
    ));

    let argv = argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "/bin/zsh".as_ref(),
        "echo hi".as_ref(),
    );

    assert_eq!(argv.program, "/usr/bin/bwrap");
    assert_eq!(
        strings(&argv),
        [
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--bind-try",
            "/work/repo",
            "/work/repo",
            "--bind-try",
            "/tmp",
            "/tmp",
            "--bind-try",
            "/home/u/.cargo/.package-cache",
            "/home/u/.cargo/.package-cache",
            "--ro-bind-try",
            "/work/repo/.git",
            "/work/repo/.git",
            "--ro-bind-try",
            "/main/.git",
            "/main/.git",
            "--perms",
            "555",
            "--tmpfs",
            "/work/repo/.miso",
            "--remount-ro",
            "/work/repo/.miso",
            "--tmpfs",
            "/home/u/.ssh",
            "--ro-bind",
            "/dev/null",
            "/home/u/.netrc",
            "--tmpfs",
            "/run/user/1000",
            "--new-session",
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
            "--chdir",
            "/work/repo",
            "--seccomp",
            "3",
            "--",
            "/bin/zsh",
            "-c",
            "echo hi",
        ]
    );
    assert_eq!(
        argv.seccomp,
        Some(crate::tools::sandbox::seccomp::program())
    );
}

#[test]
fn a_file_secret_is_bound_over_with_dev_null_and_a_dir_secret_gets_a_tmpfs() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r"],
        &[],
        &[("/h/dir", SecretKind::Dir), ("/h/file", SecretKind::File)],
        None,
    );

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    position(&args, &["--tmpfs", "/h/dir"]);
    position(&args, &["--ro-bind", "/dev/null", "/h/file"]);
    assert!(!args.iter().any(|i| i == "/run/user/1000"));
}

#[test]
fn masks_come_after_every_bind() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r", "/tmp"],
        &["/h/.cargo/.lock"],
        &[("/h/.ssh", SecretKind::Dir)],
        Some("/run/user/1"),
    );

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let last_bind = args.iter().rposition(|arg| arg == "--bind-try").unwrap();
    let first_mask = position(&args, &["--tmpfs", "/h/.ssh"]);
    assert!(last_bind < first_mask);
    assert!(first_mask < position(&args, &["--tmpfs", "/run/user/1"]));
}

#[test]
fn protected_paths_are_bound_read_only_after_every_bind_and_before_every_mask() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r", "/tmp"],
        &["/h/.cargo/.lock"],
        &[("/h/.ssh", SecretKind::Dir)],
        Some("/run/user/1"),
    )
    .with_protected_for_test(ProtectedPaths::for_test(&["/r/.git"], &["/r/.miso"]));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let last_bind = args.iter().rposition(|arg| arg == "--bind-try").unwrap();
    let ro_git = position(&args, &["--ro-bind-try", "/r/.git", "/r/.git"]);
    let empty_miso = position(&args, &["--tmpfs", "/r/.miso"]);
    let first_mask = position(&args, &["--tmpfs", "/h/.ssh"]);
    assert!(last_bind < ro_git && ro_git < empty_miso && empty_miso < first_mask);
}

#[test]
fn the_root_and_its_ancestors_under_a_write_root_are_self_bound_before_the_read_only_binds() {
    // The root sits under /tmp, so it is not a write root of its own; /main is outside every
    // write root, and /tmp itself is already a mount.
    let policy = SandboxPolicy::for_test("/tmp/h/ws/repo", &["/tmp"], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(
            &["/tmp/h/ws/repo/.git", "/main/.git"],
            &["/tmp/h/ws/repo/.miso"],
        ));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let tmp = position(&args, &["--bind-try", "/tmp", "/tmp"]);
    let holder = position(&args, &["--bind-try", "/tmp/h", "/tmp/h"]);
    let parent = position(&args, &["--bind-try", "/tmp/h/ws", "/tmp/h/ws"]);
    let root = position(&args, &["--bind-try", "/tmp/h/ws/repo", "/tmp/h/ws/repo"]);
    let ro_git = position(
        &args,
        &[
            "--ro-bind-try",
            "/tmp/h/ws/repo/.git",
            "/tmp/h/ws/repo/.git",
        ],
    );
    assert!(tmp < holder && holder < parent && parent < root && root < ro_git);
    assert_eq!(args.iter().filter(|arg| *arg == "/tmp").count(), 2);
    assert!(!args.iter().any(|arg| arg == "/main"));
}

#[test]
fn the_ancestors_of_a_protected_path_outside_the_root_are_self_bound_under_a_write_root() {
    // A worktree: the git common dir belongs to a checkout beside the root, both under /tmp.
    let policy = SandboxPolicy::for_test("/tmp/ws/repo", &["/tmp"], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(&["/tmp/main/.git"], &[]));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let tmp = position(&args, &["--bind-try", "/tmp", "/tmp"]);
    let main = position(&args, &["--bind-try", "/tmp/main", "/tmp/main"]);
    let ro_git = position(
        &args,
        &["--ro-bind-try", "/tmp/main/.git", "/tmp/main/.git"],
    );
    assert!(tmp < main && main < ro_git);
}

#[test]
fn a_missing_git_dir_gets_an_empty_read_only_directory() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(&[], &["/r/.git", "/r/.miso"]));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    position(
        &args,
        &[
            "--perms",
            "555",
            "--tmpfs",
            "/r/.git",
            "--remount-ro",
            "/r/.git",
        ],
    );
}

/// A missing mount point outside every write root, or in a read-only Protected Path, can't be
/// made, and `bwrap` would abort the call.
#[test]
fn an_absent_dir_is_mounted_only_where_it_could_be_created() {
    let policy = SandboxPolicy::for_test("/r", &["/r", "/tmp"], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(
            &["/r/.miso"],
            &["/tmp/gone/git", "/elsewhere/git", "/r/.miso/git"],
        ));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    position(&args, &["--tmpfs", "/tmp/gone/git"]);
    assert!(!args.iter().any(|arg| arg == "/elsewhere/git"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "/r/.miso/git"), "{args:?}");
}

/// A missing write root is not bound, so its path lies on the read-only `/`, where the command
/// cannot create it and `bwrap` cannot make a mount point.
#[test]
fn an_absent_dir_that_is_a_write_root_is_left_out() {
    let policy = SandboxPolicy::for_test("/r", &["/r", "/h/.cache"], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(&[], &["/h/.cache"]));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    assert!(!args.iter().any(|arg| arg == "--tmpfs"), "{args:?}");
}

/// `bwrap` cannot mount on a symlink: the call would abort once the target exists.
#[test]
fn a_linked_git_dir_is_mounted_by_its_target_only() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let (root, real) = (base.join("repo"), base.join("realgit"));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, root.join(".git")).unwrap();
    let dir = root.to_str().unwrap();
    let policy = SandboxPolicy::for_test(dir, &[dir], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::of(&root));

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let real = real.to_str().unwrap();
    position(&args, &["--ro-bind-try", real, real]);
    let link = root.join(".git").display().to_string();
    assert!(!args.contains(&link), "{args:?}");
}

#[test]
fn the_command_is_one_argument_after_the_separator() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], None);

    let argv = argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "echo 'a b'; ls".as_ref(),
    );

    assert_eq!(
        argv.args.last().unwrap().to_string_lossy(),
        "echo 'a b'; ls"
    );
}

#[cfg(unix)]
#[test]
fn a_non_utf8_shell_path_passes_through() {
    use std::os::unix::ffi::OsStrExt;
    let raw = OsStr::from_bytes(b"/r/\xff");
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], None);

    let argv = argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        raw,
        "true".as_ref(),
    );

    assert!(argv.args.contains(&raw.to_owned()));
}

#[test]
fn an_untrusted_policy_has_no_binds_but_a_private_temp_dir_bind_and_keeps_the_masks() {
    let policy = SandboxPolicy::for_test(
        "/work/repo",
        &[],
        &[],
        &[("/home/u/.ssh", SecretKind::Dir)],
        Some("/run/user/1000"),
    )
    .untrusted_for_test();

    let argv = argv(
        &policy,
        Some(Path::new("/tmp/miso-tmpX")),
        "/usr/bin/bwrap".as_ref(),
        "/bin/zsh".as_ref(),
        "true".as_ref(),
    );

    assert_eq!(
        strings(&argv),
        [
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--bind",
            "/tmp/miso-tmpX",
            "/tmp/miso-tmpX",
            "--tmpfs",
            "/home/u/.ssh",
            "--tmpfs",
            "/run/user/1000",
            "--new-session",
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
            "--chdir",
            "/work/repo",
            "--seccomp",
            "3",
            "--",
            "/bin/zsh",
            "-c",
            "true",
        ]
    );
    assert!(argv.seccomp.is_some());
}

#[test]
fn a_call_without_a_scratch_dir_binds_nothing_but_the_policys_roots() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], None);

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    assert_eq!(args.iter().filter(|arg| *arg == "--bind").count(), 0);
}

#[test]
fn an_anchor_and_its_ancestors_are_self_bound_and_stay_writable() {
    let mut protected = ProtectedPaths::for_test(&["/r/.githooks"], &[]);
    protected.add_anchor("/r/a/scripts".into());
    protected.add_anchor("/r/a/other".into());
    protected.add_anchor("/outside".into());
    let policy =
        SandboxPolicy::for_test("/r", &["/r"], &[], &[], None).with_protected_for_test(protected);

    let args = strings(&argv(
        &policy,
        None,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    let parent = position(&args, &["--bind-try", "/r/a", "/r/a"]);
    let anchor = position(&args, &["--bind-try", "/r/a/scripts", "/r/a/scripts"]);
    let hooks = position(&args, &["--ro-bind-try", "/r/.githooks", "/r/.githooks"]);
    assert!(parent < anchor && anchor < hooks);
    for (path, times) in [("/r/a", 2), ("/r/a/scripts", 2), ("/outside", 0)] {
        assert_eq!(args.iter().filter(|arg| *arg == path).count(), times);
    }
}
