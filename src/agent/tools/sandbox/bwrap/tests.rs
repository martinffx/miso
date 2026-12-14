use super::*;
use crate::agent::tools::sandbox::policy::{ProtectedPaths, SecretKind};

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
        &["/tmp"],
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
            "--",
            "/bin/zsh",
            "-c",
            "echo hi",
        ]
    );
}

#[test]
fn a_file_secret_is_bound_over_with_dev_null_and_a_dir_secret_gets_a_tmpfs() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r"],
        &[],
        &[],
        &[("/h/dir", SecretKind::Dir), ("/h/file", SecretKind::File)],
        None,
    );

    let args = strings(&argv(
        &policy,
        "/usr/bin/bwrap".as_ref(),
        "sh".as_ref(),
        "true".as_ref(),
    ));

    position(&args, &["--tmpfs", "/h/dir"]);
    position(&args, &["--ro-bind", "/dev/null", "/h/file"]);
    assert!(!args.contains(&"/run/user/1000".to_string()));
}

#[test]
fn masks_come_after_every_bind() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r", "/tmp"],
        &["/h/.cargo/.lock"],
        &[],
        &[("/h/.ssh", SecretKind::Dir)],
        Some("/run/user/1"),
    );

    let args = strings(&argv(
        &policy,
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
        &[],
        &[("/h/.ssh", SecretKind::Dir)],
        Some("/run/user/1"),
    )
    .with_protected_for_test(ProtectedPaths::for_test(&["/r/.git"], &["/r/.miso"]));

    let args = strings(&argv(
        &policy,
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
fn the_command_is_one_argument_after_the_separator() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None);

    let argv = argv(
        &policy,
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
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None);

    let argv = argv(&policy, "/usr/bin/bwrap".as_ref(), raw, "true".as_ref());

    assert!(argv.args.contains(&raw.to_owned()));
}
