use super::*;
use crate::agent::tools::sandbox::policy::{ProtectedPaths, SecretKind};

fn policy(secrets: &[(&str, SecretKind)], socket_roots: &[&str]) -> SandboxPolicy {
    SandboxPolicy::for_test(
        "/work/repo",
        &["/work/repo", "/private/tmp"],
        &["/h/.cargo/.package-cache"],
        socket_roots,
        secrets,
        None,
    )
    .with_protected_for_test(ProtectedPaths::for_test(
        &["/work/repo/.git"],
        &["/work/repo/.miso"],
    ))
}

/// The profile as `sandbox-exec` receives it.
fn profile(policy: &SandboxPolicy) -> String {
    let argv = argv(policy, None, "sh".as_ref(), "true".as_ref()).unwrap();
    argv.args[1].to_str().unwrap().to_owned()
}

#[test]
fn builds_the_golden_profile() {
    let policy = policy(
        &[
            ("/h/.ssh", SecretKind::Dir),
            ("/h/.netrc", SecretKind::File),
        ],
        &["/private/tmp", "/private/var/t"],
    );

    let expected = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read*)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-write*
  (subpath "/work/repo") (subpath "/private/tmp")
  (literal "/h/.cargo/.package-cache")
  (literal "/dev/null") (literal "/dev/stdout") (literal "/dev/stderr") (literal "/dev/tty") (literal "/dev/zero")
  (regex #"^/dev/fd/"))
(deny file-write*
  (regex #"^/work/repo/\.git(/.*)?$") (regex #"^/work/repo/\.miso(/.*)?$"))
(deny file-write-unlink (require-all (literal "/work/repo") (vnode-type DIRECTORY)))
(deny file-write-unlink (require-all (literal "/work") (vnode-type DIRECTORY)))
(deny file-write-unlink (require-all (literal "/h") (vnode-type DIRECTORY)))
(allow network-bind network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
(allow network-bind (local unix-socket (subpath "/private/tmp")))
(allow network-bind (local unix-socket (subpath "/private/var/t")))
(allow network-outbound (remote unix-socket (subpath "/private/tmp")))
(allow network-outbound (remote unix-socket (subpath "/private/var/t")))
(deny file-read* file-write*
  (subpath "/h/.ssh") (literal "/h/.netrc"))
(deny network-bind (local unix-socket (subpath "/h/.ssh")))
(deny network-bind (local unix-socket (literal "/h/.netrc")))
(deny network-outbound (remote unix-socket (subpath "/h/.ssh")))
(deny network-outbound (remote unix-socket (literal "/h/.netrc")))
(deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))
"#;
    assert_eq!(profile(&policy), expected);
}

#[test]
fn the_argv_runs_the_shell_under_sandbox_exec() {
    let policy = policy(&[], &[]);

    let argv = argv(&policy, None, "/bin/zsh".as_ref(), "echo hi".as_ref()).unwrap();

    assert_eq!(argv.program, "/usr/bin/sandbox-exec");
    assert_eq!(argv.args[0], "-p");
    assert_eq!(argv.args[1].to_str().unwrap(), profile(&policy));
    assert_eq!(&argv.args[2..], ["/bin/zsh", "-c", "echo hi"]);
}

#[test]
fn secret_denies_follow_every_allow_and_the_launchd_deny_is_last() {
    let policy = policy(&[("/h/.ssh", SecretKind::Dir)], &["/private/tmp"]);

    let profile = profile(&policy);

    let secret_deny = profile.find("(deny file-read* file-write*").unwrap();
    let last_allow = profile.rfind("(allow ").unwrap();
    assert!(last_allow < secret_deny);
    let launchd = profile
        .find("(deny network-outbound (remote unix-socket")
        .unwrap();
    assert!(secret_deny < launchd);
    assert!(profile.trim_end().ends_with(r#"launchd\.")))"#));
}

#[test]
fn the_protected_deny_follows_the_write_allow_and_precedes_the_secret_deny() {
    let profile = profile(&policy(&[("/h/.ssh", SecretKind::Dir)], &[]));

    let write_allow = profile.find("(allow file-write*").unwrap();
    let protected = profile.find("(deny file-write*\n").unwrap();
    let secret = profile.find("(deny file-read* file-write*").unwrap();
    assert!(write_allow < protected && protected < secret);
}

#[test]
fn a_protected_root_is_regex_escaped_and_string_escaped() {
    let policy =
        SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None).with_protected_for_test(
            ProtectedPaths::for_test(&["/Users/a.b/c+d (x)/[r]/.git", r#"/q"uo\te/.git"#], &[]),
        );

    let profile = profile(&policy);

    assert!(profile.contains(r#"(regex #"^/Users/a\.b/c\+d \(x\)/\[r\]/\.git(/.*)?$")"#));
    assert!(profile.contains(r#"(regex #"^/q\"uo\\te/\.git(/.*)?$")"#));
}

#[test]
fn the_root_and_each_protected_and_secret_ancestor_are_denied_an_unlink_once() {
    let policy = SandboxPolicy::for_test(
        "/a/b/r",
        &["/a"],
        &[],
        &[],
        &[
            ("/a/d/.config/gh", SecretKind::Dir),
            ("/a/d/.netrc", SecretKind::File),
        ],
        None,
    )
    .with_protected_for_test(ProtectedPaths::for_test(
        &["/a/b/r/.git", "/a/c/main/.git"],
        &["/a/b/r/.miso"],
    ));

    let profile = profile(&policy);

    let denied: Vec<_> = profile
        .lines()
        .filter_map(|line| line.strip_prefix("(deny file-write-unlink (require-all (literal "))
        .collect();
    let paths: Vec<_> = denied
        .iter()
        .map(|line| line.split(')').next().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            r#""/a/b/r""#,
            r#""/a/b""#,
            r#""/a""#,
            r#""/a/c/main""#,
            r#""/a/c""#,
            r#""/a/d/.config""#,
            r#""/a/d""#
        ]
    );
}

#[test]
fn the_protected_deny_is_omitted_without_protected_paths_but_the_anchors_remain() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &["/r"],
        &[],
        &[],
        &[("/h/.ssh", SecretKind::Dir)],
        None,
    );

    let profile = profile(&policy);

    assert!(!profile.contains("(deny file-write*\n"));
    assert!(profile.contains(
        r#"(deny file-write-unlink (require-all (literal "/r") (vnode-type DIRECTORY)))"#
    ));
    assert!(profile.contains(
        r#"(deny file-write-unlink (require-all (literal "/h") (vnode-type DIRECTORY)))"#
    ));
}

#[test]
fn a_missing_git_dir_is_denied_creation_like_a_missing_miso_dir() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(&[], &["/r/.git", "/r/.miso"]));

    let profile = profile(&policy);

    assert!(profile.contains(
        r#"(deny file-write*
  (regex #"^/r/\.git(/.*)?$") (regex #"^/r/\.miso(/.*)?$"))"#
    ));
}

#[test]
fn the_secret_deny_is_omitted_without_secrets() {
    let profile = profile(&policy(&[], &[]));

    assert!(!profile.contains("(deny file-read*"));
    assert!(profile.contains("launchd"));
}

#[test]
fn dir_secrets_use_subpath_and_file_secrets_use_literal() {
    let profile = profile(&policy(
        &[("/h/d", SecretKind::Dir), ("/h/f", SecretKind::File)],
        &[],
    ));

    assert!(profile.contains(r#"(subpath "/h/d")"#));
    assert!(profile.contains(r#"(literal "/h/f")"#));
}

#[test]
fn quotes_backslashes_and_spaces_are_escaped() {
    let policy = SandboxPolicy::for_test(
        "/r",
        &[r#"/r/a "b" \c"#, "/Users/u/Library/Application Support/x"],
        &[],
        &[],
        &[],
        None,
    );

    let profile = profile(&policy);

    assert!(profile.contains(r#"(subpath "/r/a \"b\" \\c")"#));
    assert!(profile.contains(r#"(subpath "/Users/u/Library/Application Support/x")"#));
}

#[test]
fn newlines_are_escaped() {
    let policy = SandboxPolicy::for_test("/r", &["/r/a\nb"], &[], &[], &[], None);

    assert!(profile(&policy).contains(r#"(subpath "/r/a\nb")"#));
}

#[test]
fn each_socket_root_gets_its_own_unix_socket_filter() {
    let profile = profile(&policy(&[], &["/a", "/b"]));

    for direction in ["local", "remote"] {
        for root in ["/a", "/b"] {
            assert!(profile.contains(&format!(r#"({direction} unix-socket (subpath "{root}"))"#)));
        }
    }
    assert!(!profile.contains(r#"(subpath "/a") (subpath "/b")"#));
    assert_eq!(profile.matches("unix-socket (subpath").count(), 4);
}

#[test]
fn network_rules_name_local_ip_only_for_bind_and_inbound() {
    let profile = profile(&policy(&[("/h/.ssh", SecretKind::Dir)], &["/a"]));

    for line in profile.lines().filter(|line| line.contains("local ip")) {
        assert_eq!(
            line,
            r#"(allow network-bind network-inbound (local ip "localhost:*"))"#
        );
    }
    assert!(!profile.contains("network*"));
}

#[cfg(unix)]
#[test]
fn a_non_utf8_path_is_a_typed_error() {
    use std::os::unix::ffi::OsStrExt;
    let bad = PathBuf::from(OsStr::from_bytes(b"/r/\xff"));
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None);
    let policy = policy.with_write_root_for_test(bad.clone());

    assert_eq!(
        argv(&policy, None, "sh".as_ref(), "true".as_ref()),
        Err(NonUtf8Path(bad))
    );
}

#[test]
fn an_untrusted_profile_has_no_write_rules_no_network_but_the_fixed_devices_and_the_secret_masks() {
    let policy = SandboxPolicy::for_test(
        "/work/repo",
        &[],
        &[],
        &[],
        &[("/h/.ssh", SecretKind::Dir)],
        None,
    )
    .untrusted_for_test();

    let expected = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read*)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-write*
  
  (literal "/dev/null") (literal "/dev/stdout") (literal "/dev/stderr") (literal "/dev/tty") (literal "/dev/zero")
  (regex #"^/dev/fd/"))
(deny file-write-unlink (require-all (literal "/work/repo") (vnode-type DIRECTORY)))
(deny file-write-unlink (require-all (literal "/h") (vnode-type DIRECTORY)))
(deny file-read* file-write*
  (subpath "/h/.ssh"))
(deny network-bind (local unix-socket (subpath "/h/.ssh")))
(deny network-outbound (remote unix-socket (subpath "/h/.ssh")))
(deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))
"#;
    assert_eq!(profile(&policy), expected);
}

#[test]
fn an_untrusted_profile_allows_writes_only_in_the_scratch_dir_and_never_localhost() {
    let policy =
        SandboxPolicy::for_test("/work/repo", &[], &[], &[], &[], None).untrusted_for_test();

    let argv = argv(
        &policy,
        Some(Path::new("/private/var/t/miso-tmpX")),
        "sh".as_ref(),
        "true".as_ref(),
    )
    .unwrap();
    let profile = argv.args[1].to_str().unwrap();

    assert!(profile.contains("(allow file-write*\n  (subpath \"/private/var/t/miso-tmpX\")\n"));
    assert!(!profile.contains("localhost"));
    assert!(!profile.contains("(allow network"));
}

#[test]
fn a_trusted_profile_keeps_the_localhost_rules() {
    let profile = profile(&policy(&[], &[]));

    assert!(profile.contains(r#"(allow network-outbound (remote ip "localhost:*"))"#));
}

#[test]
fn a_missing_mcp_json_is_denied_creation_rename_and_write() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None)
        .with_protected_for_test(
            ProtectedPaths::for_test(&["/r/.git"], &[]).with_absent_file_for_test("/r/.mcp.json"),
        );

    let profile = profile(&policy);

    assert!(profile.contains(
        r#"(deny file-write*
  (regex #"^/r/\.git(/.*)?$") (regex #"^/r/\.mcp\.json(/.*)?$"))"#
    ));
}

#[test]
fn an_existing_mcp_json_is_denied_like_a_present_path() {
    let policy = SandboxPolicy::for_test("/r", &["/r"], &[], &[], &[], None)
        .with_protected_for_test(ProtectedPaths::for_test(&["/r/.mcp.json"], &[]));

    assert!(profile(&policy).contains(r#"(regex #"^/r/\.mcp\.json(/.*)?$")"#));
}
