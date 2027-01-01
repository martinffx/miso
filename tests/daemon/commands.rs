//! `miso start`, `stop`, `restart` and `status`, and the restart `miso auth` makes, run as the
//! real binary.

use super::harness::Home;
use std::process::Output;

/// A home whose Daemon, which the commands start detached, is stopped when the test ends.
struct Detached(Home);

impl Detached {
    fn new() -> Self {
        Self(Home::new())
    }

    fn miso(&self, args: &[&str]) -> Output {
        self.0.miso_command().args(args).output().expect("run miso")
    }

    /// Runs `args`, checks the exit code and returns stdout.
    fn says(&self, args: &[&str], code: i32) -> String {
        let output = self.miso(args);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).expect("UTF-8")
    }
}

impl Drop for Detached {
    fn drop(&mut self) {
        let _ = self.0.miso_command().arg("stop").output();
    }
}

#[test]
fn start_status_and_stop_control_one_daemon() {
    let home = Detached::new();
    assert!(home.says(&["status"], 1).starts_with("stopped"));
    assert!(home.says(&["stop"], 0).contains("No miso daemon"));
    assert!(!home.0.socket().exists(), "neither starts a daemon");

    assert!(home.says(&["start"], 0).contains("Started"));
    let status = home.says(&["status"], 0);
    assert!(status.starts_with("running"), "{status}");
    assert!(status.contains(env!("CARGO_PKG_VERSION")), "{status}");

    let mut client = home.0.client();
    assert!(home.says(&["start"], 0).contains("already running"));
    client.open_new(&home.0);

    assert_eq!(home.says(&["stop"], 0), "Stopped the miso daemon.\n");
    assert!(home.says(&["status"], 1).starts_with("stopped"));
}

#[test]
fn stop_counts_the_work_it_cuts_off() {
    let home = Detached::new();
    let mut daemon = home.0.spawn_daemon();
    let mut client = home.0.client();
    let id = client.open_new(&home.0);
    client.attach(id);
    client.submit(id, "cut off marker");
    home.0.proxy.wait_for_connections(1);

    let said = home.says(&["stop"], 0);

    assert!(said.contains("1 Session had unfinished work"), "{said}");
    daemon.wait_exit();
}

#[test]
fn stop_says_when_the_daemon_came_back() {
    let home = Detached::new();
    let mut old = home.0.spawn_daemon();
    home.0.client();
    // As a Client that ignores the notice does: it starts a daemon as soon as it loses this one.
    let stop = home
        .0
        .miso_command()
        .arg("stop")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run miso stop");
    old.wait_exit();
    let _new = home.0.spawn_daemon();
    let output = stop.wait_with_output().expect("miso stop ends");

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("started the daemon again"), "{said}");
}

#[test]
fn restart_replaces_the_daemon_and_starts_one_when_none_runs() {
    let home = Detached::new();
    assert!(home.says(&["restart"], 0).contains("Started"));
    home.says(&["stop"], 0);

    let mut old = home.0.spawn_daemon();
    home.0.client();
    assert!(home.says(&["restart"], 0).contains("Restarted"));
    old.wait_exit();
    home.says(&["status"], 0);
}

#[test]
fn a_broken_config_blocks_only_what_starts_a_daemon() {
    let home = Detached::new();
    let mut daemon = home.0.spawn_daemon();
    home.0.client();
    home.0.append_config("not toml");

    home.says(&["start"], 1);
    home.says(&["restart"], 1);
    assert!(daemon.exited().is_none(), "restart left the daemon up");
    home.says(&["status"], 0);
    home.says(&["stop"], 0);
    daemon.wait_exit();
}

#[test]
fn auth_restarts_a_running_daemon_and_starts_none() {
    let home = Detached::new();
    const KEY: &str = r#"{"openrouter": {"type": "api_key", "key": "sk-or-1"}}"#;
    home.0.write_auth_file(KEY);
    home.says(&["auth", "logout", "openrouter"], 0);
    home.says(&["status"], 1);

    home.0.write_auth_file(KEY);
    let mut old = home.0.spawn_daemon();
    home.0.client();
    let said = home.says(&["auth", "logout", "openrouter"], 0);
    assert!(said.contains("Restarted"), "{said}");
    old.wait_exit();
    home.says(&["status"], 0);
}
