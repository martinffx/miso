//! `ClaudeProcess` through its public interface, against a fake `claude` (no real login).

#[path = "support/fake_claude.rs"]
mod fake_claude;

use claude_agent::{ClaudeProcess, Error, Message, SystemPrompt};
use fake_claude::{Fake, alive, gone_within};
use serde_json::Value;
use std::sync::Mutex;
use std::time::Duration;

async fn next_result(process: &mut ClaudeProcess) -> Message {
    loop {
        let message = process.next().await.expect("message");
        if matches!(message, Message::Result(_)) {
            return message;
        }
    }
}

#[tokio::test]
async fn handshake_succeeds_and_user_text_round_trips() {
    let fake = Fake::new("ok");
    let mut process = fake.start().await.expect("start");
    let uuid = process.send_user("hi").expect("send");
    assert!(matches!(
        next_result(&mut process).await,
        Message::Result(_)
    ));
    let user: Value = serde_json::from_str(fake.record("stdin").trim()).expect("json");
    assert_eq!(user["type"], "user");
    assert_eq!(user["client_composed"], true);
    assert_eq!(user["parent_tool_use_id"], Value::Null);
    // The uuid returned is the one the `result` will list.
    assert_eq!(user["uuid"], uuid.as_str());
    assert_eq!(uuid.len(), 36);
}

#[tokio::test(start_paused = true)]
async fn handshake_times_out_on_a_silent_child() {
    let mut fake = Fake::new("hang");
    fake.options.handshake_timeout = Duration::from_secs(5);
    assert!(matches!(fake.start().await, Err(Error::HandshakeTimeout)));
}

#[tokio::test]
async fn too_old_and_logged_out_are_distinct() {
    for mode in ["old", "no_version", "no_account", "unknown_flag"] {
        let result = Fake::new(mode).start().await;
        assert!(matches!(result, Err(Error::TooOld { .. })), "{mode}");
    }
    let found = match Fake::new("old").start().await {
        Err(Error::TooOld { found }) => found,
        _ => None,
    };
    assert_eq!(found.as_deref(), Some("2.1.100"));
    let result = Fake::new("logged_out").start().await;
    assert!(matches!(result, Err(Error::LoggedOut)));
}

#[tokio::test]
async fn claude_code_refusing_to_start_gives_its_reason() {
    for mode in ["rejected", "broken_config"] {
        let Err(error) = Fake::new(mode).start().await else {
            panic!("{mode} started")
        };
        assert!(matches!(&error, Error::Rejected(reason) if reason == "Invalid settings"));
        assert_eq!(
            error.to_string(),
            "claude refused to start: Invalid settings"
        );
    }
}

#[test]
fn an_exit_says_its_code_or_that_a_signal_stopped_it() {
    assert_eq!(
        Error::Exited { code: Some(127) }.to_string(),
        "claude exited with code 127"
    );
    assert_eq!(
        Error::Exited { code: None }.to_string(),
        "claude was stopped by a signal"
    );
}

#[tokio::test]
async fn a_missing_executable_is_its_own_error() {
    let mut fake = Fake::new("ok");
    fake.options.env.retain(|(k, _)| k != "PATH");
    fake.options
        .env
        .push(("PATH".into(), "/nonexistent".into()));
    let result = fake.start().await;
    assert!(matches!(result, Err(Error::ExecutableNotFound)));
}

#[tokio::test]
async fn only_absolute_path_entries_are_searched() {
    use std::os::unix::fs::PermissionsExt;
    // A directory under the test's working directory, reachable by a relative PATH entry.
    let planted = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("dir");
    let script = planted.path().join("claude");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n").expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let relative = planted
        .path()
        .file_name()
        .expect("name")
        .to_str()
        .expect("utf8");
    let mut fake = Fake::new("ok");
    // The child's directory too, so a relative match would also run.
    fake.options.directory = env!("CARGO_MANIFEST_DIR").into();
    fake.options.env.retain(|(k, _)| k != "PATH");
    // An empty entry, a `.` and a relative directory.
    fake.options
        .env
        .push(("PATH".into(), format!(":.:{relative}").into()));
    let result = fake.start().await;
    assert!(matches!(result, Err(Error::ExecutableNotFound)));
}

#[tokio::test]
async fn an_early_exit_is_reported() {
    let result = Fake::new("exit").start().await;
    assert!(matches!(result, Err(Error::Exited { code: Some(3) })));
}

#[tokio::test]
async fn an_exit_after_the_handshake_is_reported_from_next_every_time() {
    let mut process = Fake::new("exit_after").start().await.expect("start");
    for _ in 0..2 {
        assert!(matches!(
            process.next().await,
            Err(Error::Exited { code: Some(4) })
        ));
    }
}

#[tokio::test]
async fn a_very_long_line_is_read_whole() {
    let mut process = Fake::new("long").start().await.expect("start");
    match process.next().await.expect("message") {
        Message::Unknown(unknown) => assert_eq!(unknown.kind, "note"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_large_write_does_not_deadlock_against_a_flooding_child() {
    let mut process = Fake::new("flood").start().await.expect("start");
    process.send_user(&"x".repeat(2_000_000)).expect("send");
    let mut seen = 0;
    loop {
        match process.next().await.expect("message") {
            Message::Unknown(_) => seen += 1,
            Message::Result(_) => break,
            _ => {}
        }
    }
    assert_eq!(seen, 200_000);
}

#[tokio::test]
async fn a_dropped_next_loses_nothing() {
    let mut process = Fake::new("flood").start().await.expect("start");
    let mut seen = 0;
    while seen < 200_000 {
        // Polled and dropped as a select would: the zero timeout cancels pending reads.
        if let Ok(next) = tokio::time::timeout(Duration::ZERO, process.next()).await {
            assert!(matches!(next.expect("message"), Message::Unknown(_)));
            seen += 1;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

#[tokio::test]
async fn user_text_is_written_byte_for_byte() {
    let fake = Fake::new("ok");
    let mut process = fake.start().await.expect("start");
    let texts = [
        "/compact now",
        "@file.rs please",
        "  \n\tleading space",
        "quote \" \\ é",
    ];
    for text in texts {
        process.send_user(text).expect("send");
        next_result(&mut process).await;
    }
    let written: Vec<String> = fake
        .record("stdin")
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).expect("json");
            v["message"]["content"][0]["text"]
                .as_str()
                .expect("text")
                .to_owned()
        })
        .collect();
    assert_eq!(written, texts);
}

#[tokio::test]
async fn prompts_travel_over_stdin_not_argv() {
    let mut fake = Fake::new("ok");
    fake.options.system_prompt = SystemPrompt::Replace("SYSTEM-PROMPT-TEXT".into());
    let mut process = fake.start().await.expect("start");
    process.send_user("USER-PROMPT-TEXT").expect("send");
    next_result(&mut process).await;
    let argv = fake.record("argv");
    assert!(!argv.contains("PROMPT-TEXT"));
    assert!(argv.contains("--allowedTools=mcp__tools__*"));
    assert!(argv.contains("--model=haiku") && argv.contains("--effort=low"));
    let init: Value = serde_json::from_str(fake.record("first").trim()).expect("json");
    assert_eq!(init["request_id"], "init-1");
    assert_eq!(init["request"]["subtype"], "initialize");
    assert_eq!(init["request"]["sdkMcpServers"][0], "tools");
    assert_eq!(init["request"]["systemPrompt"][0], "SYSTEM-PROMPT-TEXT");
    assert!(init["request"].get("appendSystemPrompt").is_none());
    let append = Fake::new("ok");
    append.start().await.expect("start");
    let init: Value = serde_json::from_str(append.record("first").trim()).expect("json");
    assert_eq!(init["request"]["appendSystemPrompt"], "SYSTEM-PROMPT-TEXT");
}

#[tokio::test]
async fn an_unset_effort_leaves_the_flag_out() {
    let mut fake = Fake::new("ok");
    fake.options.effort = None;
    fake.start().await.expect("start");
    assert!(!fake.record("argv").contains("--effort"));
}

#[tokio::test]
async fn the_environment_is_exactly_the_given_one_with_the_recipe_applied() {
    let fake = [
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_SIMPLE", "1"),
        ("MCP_TOOL_TIMEOUT", "5"),
        ("CLAUDE_CODE_EFFORT_LEVEL", "max"),
        ("CLAUDE_AGENT_SDK_MCP_NO_PREFIX", "1"),
        ("ANTHROPIC_API_KEY", "key"),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
    ]
    .into_iter()
    .fold(Fake::new("ok"), |fake, (k, v)| fake.with_env(k, v));
    let mut process = fake.start().await.expect("start");
    process.send_user("x").expect("send");
    next_result(&mut process).await;
    let env = fake.record("env");
    let has = |name: &str| env.lines().any(|l| l.contains(&format!("{name}=")));
    for removed in [
        "CLAUDECODE",
        "CLAUDE_CODE_SIMPLE",
        "MCP_TOOL_TIMEOUT",
        "CLAUDE_CODE_EFFORT_LEVEL",
        "CLAUDE_AGENT_SDK_MCP_NO_PREFIX",
    ] {
        assert!(!has(removed), "{removed}");
    }
    for kept in [
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_DISABLE_CLAUDE_MDS",
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        "CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS",
        "DISABLE_AUTO_COMPACT",
        "CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS",
        "CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK",
        "CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK",
    ] {
        assert!(has(kept), "{kept}");
    }
    assert!(!has("HOME"), "the parent's environment must not leak");
}

#[tokio::test]
async fn it_starts_in_the_given_directory() {
    let fake = Fake::new("ok");
    fake.start().await.expect("start");
    let want = std::fs::canonicalize(fake.records.path()).expect("canonical");
    let got = std::fs::canonicalize(fake.record("cwd").trim()).expect("canonical");
    assert_eq!(got, want);
}

#[tokio::test]
async fn control_requests_during_the_handshake_get_a_reply() {
    let fake = Fake::new("mcp_first");
    fake.start().await.expect("start");
    let answer: Value = serde_json::from_str(fake.record("answer").trim()).expect("json");
    assert_eq!(answer["type"], "control_response");
    assert_eq!(answer["response"]["request_id"], "R1");
}

#[tokio::test]
async fn dropping_kills_the_child_and_its_grandchild() {
    let fake = Fake::new("grandchild");
    let process = fake.start().await.expect("start");
    let (child, grandchild) = (fake.record("pid"), fake.record("grandchild"));
    let (child, grandchild) = (child.trim(), grandchild.trim());
    assert!(alive(child) && alive(grandchild));
    drop(process);
    for _ in 0..100 {
        if !alive(child) && !alive(grandchild) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still running after drop");
}

#[tokio::test]
async fn dropping_gives_claude_a_sigterm_to_save_its_login_and_then_clears_its_group() {
    let mut fake = Fake::new("term_saves");
    // Far longer than the test waits: a SIGKILL after the grace cannot be what stops it.
    fake.options.stop_grace = Duration::from_secs(60);
    let process = fake.start().await.expect("start");
    let (child, grandchild) = (fake.record("pid"), fake.record("grandchild"));
    let (child, grandchild) = (child.trim(), grandchild.trim());
    assert!(alive(child) && alive(grandchild));
    drop(process);
    assert!(gone_within(&[child, grandchild], Duration::from_secs(10)).await);
    assert_eq!(fake.record("termed").trim(), "term");
}

#[tokio::test]
async fn a_claude_that_ignores_sigterm_is_killed_with_its_group_after_the_grace() {
    let mut fake = Fake::new("term_ignored");
    fake.options.stop_grace = Duration::from_millis(600);
    let process = fake.start().await.expect("start");
    let (child, grandchild) = (fake.record("pid"), fake.record("grandchild"));
    let (child, grandchild) = (child.trim(), grandchild.trim());
    let dropped = std::time::Instant::now();
    drop(process);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(alive(child), "killed before the grace was over");
    assert!(gone_within(&[child, grandchild], Duration::from_secs(10)).await);
    assert!(dropped.elapsed() >= Duration::from_millis(600));
}

#[tokio::test]
async fn dropping_never_waits_for_the_grace() {
    let mut fake = Fake::new("term_ignored");
    fake.options.stop_grace = Duration::from_secs(2);
    let process = fake.start().await.expect("start");
    let child = fake.record("pid");
    let start = std::time::Instant::now();
    drop(process);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "{:?}",
        start.elapsed()
    );
    assert!(gone_within(&[child.trim()], Duration::from_secs(10)).await);
}

#[tokio::test]
async fn a_missing_directory_is_a_spawn_error_not_a_missing_executable() {
    let mut fake = Fake::new("ok");
    fake.options.directory = fake.records.path().join("nonexistent");
    assert!(matches!(fake.start().await, Err(Error::Spawn(_))));
}

/// Waits (blocking: no event to wait on) for the child to record its pid.
fn pid_of(fake: &Fake) -> String {
    for _ in 0..500 {
        let pid = fake.record("pid");
        if !pid.trim().is_empty() {
            return pid.trim().to_owned();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no pid recorded");
}

fn assert_gone(pid: &str) {
    for _ in 0..500 {
        if !alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{pid} still running");
}

/// Real time, not a paused clock: that would time out before the child ran and recorded a pid.
#[tokio::test]
async fn a_handshake_that_times_out_leaves_no_process() {
    let mut fake = Fake::new("hang");
    fake.options.handshake_timeout = Duration::from_secs(5);
    assert!(fake.start().await.is_err());
    assert_gone(&pid_of(&fake));
}

#[tokio::test]
async fn a_handshake_that_fails_leaves_no_process() {
    for mode in ["old", "logged_out"] {
        let fake = Fake::new(mode);
        assert!(fake.start().await.is_err(), "{mode}");
        assert_gone(&pid_of(&fake));
    }
}

#[tokio::test]
async fn stderr_text_never_reaches_an_error() {
    let Err(early) = Fake::new("noisy_exit").start().await else {
        panic!("started")
    };
    assert!(matches!(early, Error::Exited { code: Some(3) }));
    let mut process = Fake::new("noisy_after").start().await.expect("start");
    let late = process.next().await.expect_err("exit");
    assert!(matches!(late, Error::Exited { code: Some(4) }));
    for error in [early, late] {
        assert!(!format!("{error} {error:?}").contains("STDERR-SECRET"));
    }
}

#[tokio::test]
async fn dropping_after_the_exit_was_reported_is_harmless() {
    let mut process = Fake::new("exit_after").start().await.expect("start");
    assert!(matches!(process.next().await, Err(Error::Exited { .. })));
    drop(process);
}

#[test]
fn find_claude_reads_file_metadata_on_the_given_path_only() {
    use claude_agent::find_claude;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("dir");
    let env = |path: &std::path::Path| vec![(OsString::from("PATH"), path.as_os_str().to_owned())];
    assert_eq!(find_claude(&env(dir.path())), None);

    let script = dir.path().join("claude");
    std::fs::write(&script, "not run").expect("file");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    assert_eq!(find_claude(&env(dir.path())), None);

    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(find_claude(&env(dir.path())), Some(script));
    assert_eq!(find_claude(&[]), None);
}

#[tokio::test]
async fn claude_leads_its_own_session_away_from_the_users_terminal() {
    let fake = Fake::new("grandchild");
    let _process = fake.start().await.expect("start");
    let pid: i32 = fake.record("pid").trim().parse().expect("pid");
    // SAFETY: `getsid` takes an integer and touches no memory.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
}

#[tokio::test]
async fn a_start_waits_for_another_spawn_to_finish() {
    let fake = Fake::new("ok");
    // The first run of a new script can outlast the short wait below on macOS.
    drop(fake.start().await.expect("warm up"));
    let lock = Mutex::new(());
    std::thread::scope(|scope| {
        let other_spawn = lock.lock().unwrap();
        let (started, done) = std::sync::mpsc::channel();
        let (fake, lock) = (&fake, &lock);
        scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let process = runtime.block_on(ClaudeProcess::start(fake.options.clone(), lock));
            started.send(process.is_ok()).unwrap();
        });

        assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
        drop(other_spawn);
        assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(true));
    });
}

#[tokio::test]
async fn the_spawn_lock_is_free_while_the_handshake_waits() {
    let fake = Fake::new("hang");
    let lock = Mutex::new(());
    // The child has read the handshake and will never answer it.
    let waiting = async {
        while fake.record("first").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Here, while the start is still pending: `select!` drops it before a handler runs.
        assert!(lock.try_lock().is_ok());
    };
    tokio::select! {
        _ = ClaudeProcess::start(fake.options.clone(), &lock) => panic!("handshake ended"),
        () = waiting => {}
    }
}
