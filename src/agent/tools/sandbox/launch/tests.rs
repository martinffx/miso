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
    let (command, scratch) = Run::Unsandboxed
        .command(&ShellSandbox::Off, Path::new("/bin/zsh"), &env(), "echo hi")
        .unwrap();
    assert_eq!(command.as_std().get_program(), "/bin/zsh");
    let args: Vec<_> = command.as_std().get_args().collect();
    assert_eq!(args, ["-c", "echo hi"]);
    assert!(vars(&command).contains(&OsString::from("FOO_TOKEN")));
    assert!(scratch.is_none());
}

#[test]
fn a_sandboxed_run_goes_through_the_backend_without_credentials() {
    let (command, _) = Run::Sandboxed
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
    let (command, _) = Run::Sandboxed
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

fn untrusted(availability: Availability) -> ShellSandbox {
    ShellSandbox::Active {
        mode: ActiveMode::On,
        availability,
        policy: Box::new(policy().untrusted_for_test()),
    }
}

fn tmpdir(command: &Command) -> Option<std::ffi::OsString> {
    command
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == "TMPDIR")
        .and_then(|(_, value)| value.map(ToOwned::to_owned))
}

#[test]
fn a_trusted_run_keeps_the_clients_tmpdir_and_makes_no_scratch_dir() {
    let env = ClientEnv::from_vars([("TMPDIR", "/client/tmp")]);
    for availability in [
        Availability::Seatbelt,
        Availability::Bubblewrap("/usr/bin/bwrap".into()),
    ] {
        let (command, scratch) = Run::Sandboxed
            .command(&active(availability), Path::new("/bin/sh"), &env, "true")
            .unwrap();
        assert_eq!(tmpdir(&command), Some("/client/tmp".into()));
        assert!(scratch.is_none());
    }
}

#[test]
fn an_untrusted_run_gets_a_private_scratch_dir_until_it_is_dropped() {
    for availability in [
        Availability::Seatbelt,
        Availability::Bubblewrap("/usr/bin/bwrap".into()),
    ] {
        untrusted_run_gets_a_scratch_dir(availability);
    }
}

fn untrusted_run_gets_a_scratch_dir(availability: Availability) {
    let env = ClientEnv::from_vars([("TMPDIR", "/client/tmp")]);
    let (command, scratch) = Run::Sandboxed
        .command(
            &untrusted(availability.clone()),
            Path::new("/bin/sh"),
            &env,
            "true",
        )
        .unwrap();
    let scratch = scratch.expect("a scratch dir");
    let dir = scratch.path().canonicalize().unwrap();
    assert_eq!(tmpdir(&command), Some(dir.clone().into_os_string()));
    let args: Vec<String> = command
        .as_std()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let shown = dir.display().to_string();
    match availability {
        // The profile allows writes in it; bwrap binds it writable.
        Availability::Seatbelt => assert!(args[1].contains(&format!("(subpath \"{shown}\")"))),
        _ => assert!(args.windows(3).any(|w| w == ["--bind", &shown, &shown])),
    }
    let prefix = command
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == "TMPPREFIX")
        .and_then(|(_, value)| value.map(ToOwned::to_owned));
    assert_eq!(prefix, Some(dir.join("zsh").into_os_string()));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    drop(scratch);
    assert!(!dir.exists());
}
