use super::*;
use crate::agent::tools::sandbox::policy::SecretKind;
use std::ffi::OsString;

fn env() -> ClientEnv {
    ClientEnv::from_vars([("FOO_TOKEN", "s3"), ("HOME", "/home/u"), ("KEEP", "1")])
}

fn policy() -> SandboxPolicy {
    SandboxPolicy::for_test(
        "/work",
        &["/work"],
        &[],
        &[],
        &[("/home/u/.ssh", SecretKind::Dir)],
        None,
    )
}

fn active(availability: Availability) -> ShellSandbox {
    ShellSandbox::Active {
        mode: ActiveMode::On,
        availability,
        policy: Box::new(policy()),
    }
}

fn vars(command: &Command) -> Vec<OsString> {
    command
        .as_std()
        .get_envs()
        .filter(|(_, value)| value.is_some())
        .map(|(name, _)| name.to_owned())
        .collect()
}

#[test]
fn an_unsandboxed_run_is_the_shell_with_the_full_environment() {
    let command = Run::Unsandboxed
        .command(&ShellSandbox::Off, Path::new("/bin/zsh"), &env(), "echo hi")
        .unwrap();
    assert_eq!(command.as_std().get_program(), "/bin/zsh");
    let args: Vec<_> = command.as_std().get_args().collect();
    assert_eq!(args, ["-c", "echo hi"]);
    assert!(vars(&command).contains(&OsString::from("FOO_TOKEN")));
}

#[test]
fn a_sandboxed_run_goes_through_the_backend_without_credentials() {
    let command = Run::Sandboxed
        .command(
            &active(Availability::Bubblewrap("/usr/bin/bwrap".into())),
            Path::new("/bin/sh"),
            &env(),
            "echo hi",
        )
        .unwrap();
    assert_eq!(command.as_std().get_program(), "/usr/bin/bwrap");
    let names = vars(&command);
    assert!(!names.contains(&OsString::from("FOO_TOKEN")));
    assert!(names.contains(&OsString::from("KEEP")));
}

#[test]
fn a_seatbelt_run_starts_sandbox_exec() {
    let command = Run::Sandboxed
        .command(
            &active(Availability::Seatbelt),
            Path::new("/bin/sh"),
            &env(),
            "true",
        )
        .unwrap();
    assert_eq!(command.as_std().get_program(), "/usr/bin/sandbox-exec");
}

#[test]
fn a_sandboxed_run_without_an_active_sandbox_fails_closed() {
    for sandbox in [
        ShellSandbox::Off,
        ShellSandbox::Unavailable("no".into()),
        active(Availability::Unavailable("no".into())),
    ] {
        assert!(
            Run::Sandboxed
                .command(&sandbox, Path::new("/bin/sh"), &env(), "true")
                .is_err()
        );
    }
}

#[cfg(unix)]
#[test]
fn a_non_utf8_path_fails_the_seatbelt_call_instead_of_running_it_unsandboxed() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"/work/\xff"));
    let sandbox = ShellSandbox::Active {
        mode: ActiveMode::On,
        availability: Availability::Seatbelt,
        policy: Box::new(
            SandboxPolicy::for_test("/work", &["/work"], &[], &[], &[], None)
                .with_write_root_for_test(bad),
        ),
    };
    let error = Run::Sandboxed
        .command(&sandbox, Path::new("/bin/sh"), &env(), "true")
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn only_an_active_backend_builds_a_policy() {
    let never = || -> io::Result<SandboxPolicy> { panic!("no policy needed") };
    assert_eq!(
        ShellSandbox::new(SandboxMode::Off, Availability::Seatbelt, never).unwrap(),
        ShellSandbox::Off
    );
    assert_eq!(
        ShellSandbox::new(
            SandboxMode::On,
            Availability::Unavailable("x".into()),
            never
        )
        .unwrap(),
        ShellSandbox::Unavailable("x".into())
    );
    let sandbox =
        ShellSandbox::new(SandboxMode::Prompt, Availability::Seatbelt, || Ok(policy())).unwrap();
    assert_eq!(sandbox.active_mode(), Some(ActiveMode::Prompt));
}

#[test]
fn an_active_sandbox_reports_its_trust_and_an_inactive_one_has_none() {
    assert_eq!(
        active(Availability::Seatbelt).active_trust(),
        Some(crate::config::DirectoryTrust::Trusted)
    );
    assert_eq!(ShellSandbox::Off.active_trust(), None);
    assert_eq!(ShellSandbox::Unavailable("x".into()).active_trust(), None);
}
