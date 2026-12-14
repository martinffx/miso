use super::*;
use crate::project::test_git;

fn sh(script: &str) -> Argv {
    Argv {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
    }
}

#[test]
fn a_failing_probe_reports_its_stderr() {
    let reason = run_probe(&sh("echo userns denied >&2; exit 3"), PROBE_TIMEOUT).unwrap_err();
    assert!(reason.contains("userns denied"), "{reason}");
}

#[test]
fn a_missing_program_is_a_reason_not_a_panic() {
    let argv = Argv {
        program: "/nonexistent/bwrap".into(),
        args: vec![],
    };
    assert!(
        run_probe(&argv, PROBE_TIMEOUT)
            .unwrap_err()
            .contains("/nonexistent/bwrap")
    );
}

#[test]
fn a_hanging_probe_is_killed_at_the_deadline() {
    let started = std::time::Instant::now();
    let reason = run_probe(&sh("sleep 30"), Duration::from_millis(200)).unwrap_err();
    assert_eq!(reason, "probe timed out");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_passing_probe_is_ok() {
    assert_eq!(run_probe(&sh("true"), PROBE_TIMEOUT), Ok(()));
}

#[test]
fn the_real_backend_probe_is_cached() {
    assert_eq!(availability(), availability());
}

#[test]
fn a_program_resolves_to_an_absolute_path_from_the_given_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("bwrap");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([Path::new("/nonexistent"), dir.path()]).unwrap();
    assert_eq!(resolve_program("bwrap", Some(&path)), Some(exe));
    assert_eq!(resolve_program("bwrap", Some(OsStr::new("relative"))), None);
    assert_eq!(resolve_program("bwrap", None), None);
}

#[test]
fn the_git_common_dir_of_a_worktree_is_the_main_repos_git_dir() {
    let (_tmp, repo, other) = test_git::repo_with_worktree();
    let expected = repo.join(".git").canonicalize().unwrap();
    assert_eq!(git_common_dir(&other), Some(expected.clone()));
    assert_eq!(git_common_dir(&repo), Some(expected));
}

#[test]
fn requiring_a_sandbox_turns_unavailable_into_a_startup_error() {
    let none = Availability::Unavailable("no bwrap".into());
    assert!(require_available(SandboxMode::On, &none, true).is_err());
    assert!(require_available(SandboxMode::Prompt, &none, true).is_err());
    assert!(require_available(SandboxMode::Off, &none, true).is_ok());
    assert!(require_available(SandboxMode::On, &none, false).is_ok());
    assert!(require_available(SandboxMode::On, &Availability::Seatbelt, true).is_ok());
}

#[test]
fn an_off_sandbox_needs_no_probe_or_policy() {
    let sandbox = shell_sandbox(
        SandboxMode::Off,
        Path::new("/nonexistent"),
        &ClientEnv::default(),
        Path::new("/nonexistent/auth.json"),
        Path::new("/nonexistent/run"),
    )
    .unwrap();
    assert_eq!(sandbox, ShellSandbox::Off);
}
