use super::*;
use std::num::NonZeroUsize;
use std::path::Path;

#[tokio::test]
async fn configured_shell_limits_control_schema_gate_and_output() {
    let root = tempfile::tempdir().unwrap();
    let limits = miso_core::config::ToolLimits {
        shell_command_bytes: NonZeroUsize::new(32).unwrap(),
        shell_default_timeout_ms: NonZeroUsize::new(1000).unwrap(),
        shell_max_timeout_ms: NonZeroUsize::new(2000).unwrap(),
        shell_output_bytes: NonZeroUsize::new(7).unwrap(),
        shell_live_output_bytes: NonZeroUsize::new(3).unwrap(),
        shell_live_output_lines: NonZeroUsize::new(1).unwrap(),
        shell_drain_timeout_ms: NonZeroUsize::new(500).unwrap(),
        ..Default::default()
    };
    let tool = ShellTool::with_permissions(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        miso_core::project::ClientEnv::capture(),
        &limits,
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
    );
    assert_eq!(
        tool.definition().parameters["properties"]["timeout_ms"]["maximum"],
        2000
    );
    for args in [
        json!({"command":"x".repeat(33)}),
        json!({"command":"pwd", "timeout_ms":2001}),
    ] {
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let result = tool.execute(args, context).await;
        assert!(
            matches!(result, Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
        );
        assert!(runtime.requests.recv().await.is_none());
    }
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":"printf abcdefghijklmnop"}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    assert_eq!(gate.request.arguments["timeout_ms"], 1000);
    gate.decision.send(Ok(())).unwrap();
    let output = task.await.unwrap().unwrap();
    let data = output.data.unwrap();
    assert!(data["stdout"].as_str().unwrap().len() + data["stderr"].as_str().unwrap().len() <= 7);
    assert_eq!(data["stdout_truncated"], true);
}

#[tokio::test]
async fn configured_shell_default_timeout_terminates_the_command() {
    let root = tempfile::tempdir().unwrap();
    let limits = ToolLimits {
        shell_default_timeout_ms: NonZeroUsize::new(10).unwrap(),
        shell_drain_timeout_ms: NonZeroUsize::new(500).unwrap(),
        ..Default::default()
    };
    let tool = ShellTool::with_permissions(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        miso_core::project::ClientEnv::capture(),
        &limits,
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
    );
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task =
        tokio::spawn(async move { tool.execute(json!({"command":"sleep 10"}), context).await });
    runtime
        .requests
        .recv()
        .await
        .unwrap()
        .decision
        .send(Ok(()))
        .unwrap();
    let output = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(output.data.unwrap()["timed_out"], true);
}

#[tokio::test]
async fn configured_drain_timeout_bounds_a_stalled_reader() {
    let stdout = tokio::spawn(std::future::pending::<io::Result<()>>());
    let stderr = tokio::spawn(std::future::pending::<io::Result<()>>());
    let capture = Arc::new(Mutex::new(StreamCapture::default()));
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        join_streams(stdout, stderr, &capture, &capture, Duration::from_millis(1)),
    )
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(ShellResult::Error {
            code: ShellErrorCode::IoFailed,
            ..
        })
    ));
}

#[test]
fn configured_retained_output_supports_tiny_odd_and_lossy_budgets() {
    for budget in [1, 3, 7, 64, 101] {
        let mut stdout = StreamCapture::new(budget);
        let mut stderr = StreamCapture::new(budget);
        stdout.append(&[0xff; 200]);
        stderr.append(&[b'b'; 200]);
        let output = bounded_stream_capture(&stdout, &stderr);
        assert!(output.stdout.len() + output.stderr.len() <= budget);
        assert!(output.stdout_truncated && output.stderr_truncated);
    }
}

#[test]
fn configured_live_output_bounds_utf8_and_lines() {
    let limits = miso_core::config::ToolLimits {
        shell_live_output_bytes: NonZeroUsize::new(7).unwrap(),
        shell_live_output_lines: NonZeroUsize::new(1).unwrap(),
        ..Default::default()
    };
    let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), &limits);
    sink.append(ShellOutputChunk::Stdout("first\nééétail\n".into()));
    let chunks = monitor.take_update().unwrap().chunks;
    assert!(chunks.iter().map(chunk_line_count).sum::<usize>() <= 1);
    assert!(chunks.iter().map(chunk_text).map(str::len).sum::<usize>() <= 7);
    assert!(
        chunks
            .iter()
            .map(chunk_text)
            .collect::<String>()
            .ends_with("tail\n")
    );
}

fn lines_after(limits: &miso_core::config::ToolLimits, writes: &[&str]) -> u64 {
    let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), limits);
    for write in writes {
        sink.append(ShellOutputChunk::Stdout((*write).into()));
    }
    monitor.take_update().unwrap().lines
}

/// What the live output shows of `stream`, however its reads split it.
async fn live_text(stream: impl tokio::io::AsyncRead + Unpin) -> String {
    let limits = miso_core::config::ToolLimits::default();
    let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), &limits);
    let capture = Arc::new(Mutex::new(StreamCapture::new(1024)));
    read_stream(stream, Some(sink), ShellOutputChunk::Stdout, capture)
        .await
        .unwrap();
    let chunks = monitor.take_update().unwrap().chunks;
    chunks.iter().map(chunk_text).collect()
}

#[tokio::test]
async fn live_output_keeps_a_character_that_reads_split() {
    let crab = "🦀".as_bytes();

    let split = (&b"a"[..])
        .chain(&crab[..1])
        .chain(&crab[1..3])
        .chain(&crab[3..])
        .chain(&b"b"[..]);
    assert_eq!(live_text(split).await, "a🦀b");

    // Bytes that no later read can complete are shown as one replacement, not held back.
    assert_eq!(
        live_text((&b"\xff"[..]).chain(&b"b"[..])).await,
        "\u{fffd}b"
    );
    assert_eq!(live_text((&b"a"[..]).chain(&crab[..2])).await, "a\u{fffd}");
}

#[test]
fn live_output_drops_a_chunk_the_byte_cap_emptied() {
    let limits = miso_core::config::ToolLimits {
        shell_live_output_bytes: NonZeroUsize::new(1).unwrap(),
        ..Default::default()
    };
    let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), &limits);

    sink.append(ShellOutputChunk::Stdout("é".into()));

    assert_eq!(monitor.take_update().unwrap().chunks, []);
}

#[test]
fn live_output_counts_a_line_that_chunks_split_once() {
    let limits = miso_core::config::ToolLimits::default();

    assert_eq!(lines_after(&limits, &["a", "b\nc", "\n"]), 2);
    assert_eq!(lines_after(&limits, &["a\nb"]), 2);
    assert_eq!(lines_after(&limits, &["a\n", "b\n", "c"]), 3);
}

#[test]
fn live_output_keeps_counting_lines_after_the_cap_drops_them() {
    let limits = miso_core::config::ToolLimits {
        shell_live_output_lines: NonZeroUsize::new(2).unwrap(),
        ..Default::default()
    };
    let writes = (0..50).map(|n| format!("line {n}\n")).collect::<Vec<_>>();
    let writes = writes.iter().map(String::as_str).collect::<Vec<_>>();

    let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), &limits);
    for write in &writes {
        sink.append(ShellOutputChunk::Stdout((*write).into()));
    }
    let update = monitor.take_update().unwrap();

    assert_eq!(update.lines, 50);
    assert_eq!(
        update.chunks,
        vec![ShellOutputChunk::Stdout("line 48\nline 49\n".into())]
    );
}

#[test]
fn shell_input_requires_a_command_and_constrains_timeout() {
    assert_eq!(
        parse_shell_input("{}"),
        Err(ShellParseError {
            code: ShellErrorCode::InvalidArguments,
            message: "missing required field: command".into(),
        })
    );
    assert_eq!(
        parse_shell_input(r#"{"command":"pwd","timeout_ms":0}"#),
        Err(ShellParseError {
            code: ShellErrorCode::InvalidArguments,
            message: "timeout_ms must be between 1 and 600000".into(),
        })
    );
    assert_eq!(
        parse_shell_input(&format!(r#"{{"command":"{}"}}"#, "x".repeat(4097))),
        Err(ShellParseError {
            code: ShellErrorCode::InvalidArguments,
            message: "command must be at most 4096 bytes".into(),
        })
    );
    assert_eq!(
        parse_shell_input(r#"{"command":"pwd"}"#),
        Ok(ShellInput {
            command: "pwd".to_string(),
            timeout_ms: 120_000,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        })
    );
}

#[test]
fn shell_input_strips_disallowed_control_characters() {
    assert_eq!(
        parse_shell_input(r#"{"command":"printf\u0000 one\t\u000b\ntwo\u007f\u0085"}"#),
        Ok(ShellInput {
            command: "printf one\t\ntwo".to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        })
    );
}

#[test]
fn shell_input_rejects_unknown_arguments() {
    assert_eq!(
        parse_shell_input(r#"{"command":"pwd","cwd":"/tmp"}"#),
        Err(ShellParseError {
            code: ShellErrorCode::InvalidArguments,
            message: "arguments must be a JSON object".into(),
        })
    );
}

#[test]
fn shell_result_envelopes_serialize_deterministically() {
    let completed = ShellResult::completed("out", "err", Some(1), None, false, false, true);
    assert_eq!(
        serde_json::to_string(&completed).unwrap(),
        r#"{"status":"completed","stdout":"out","stderr":"err","exit_code":1,"signal":null,"timed_out":false,"stdout_truncated":false,"stderr_truncated":true}"#
    );
    assert_eq!(
        serde_json::to_string(&ShellResult::error(
            ShellErrorCode::InvalidArguments,
            "bad input",
        ))
        .unwrap(),
        r#"{"status":"error","code":"invalid_arguments","message":"bad input"}"#
    );
    assert_eq!(
        serde_json::to_string(&ShellResult::interrupted("partial", "")).unwrap(),
        r#"{"status":"interrupted","stdout":"partial","stderr":""}"#
    );
}

#[test]
fn shell_result_rejects_unknown_error_codes() {
    let result = serde_json::from_str::<ShellResult>(
        r#"{"status":"error","code":"surprise","message":"bad input"}"#,
    );

    assert!(result.is_err());
}

#[test]
fn tool_definition_names_the_resolved_shell_and_workspace_behavior() {
    let definition = shell_tool_definition("/bin/zsh");

    assert_eq!(definition["name"], "shell");
    assert!(
        definition["description"]
            .as_str()
            .unwrap()
            .contains("/bin/zsh")
    );
    assert!(
        definition["description"]
            .as_str()
            .unwrap()
            .contains("Workspace Root")
    );
    assert!(
        definition["parameters"]["properties"]["command"]
            .get("maxLength")
            .is_none()
    );
    // Some commands run without a prompt, so the description must not claim all of them need one.
    let description = definition["description"].as_str().unwrap();
    assert!(
        !description.contains("Every command requires"),
        "{description}"
    );
    assert!(description.contains("approval"), "{description}");
}

#[tokio::test]
async fn shell_execution_uses_workspace_root_and_keeps_streams_separate() {
    let workspace = tempfile::tempdir().unwrap();
    let workspace_root = workspace.path().canonicalize().unwrap();
    let result = execute_shell(
        &ShellInput {
            command: "pwd; printf out; printf err >&2".to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert_eq!(
        result,
        ShellResult::completed(
            format!("{}\nout", workspace_root.display()),
            "err",
            Some(0),
            None,
            false,
            false,
            false,
        )
    );
}

#[tokio::test]
async fn shell_execution_preserves_non_zero_exit_as_completed_result() {
    let workspace = tempfile::tempdir().unwrap();
    let result = execute_shell(
        &ShellInput {
            command: "printf failure >&2; exit 7".to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert_eq!(
        result,
        ShellResult::completed("", "failure", Some(7), None, false, false, false)
    );
}

#[tokio::test]
async fn cleanup_failure_preserves_completed_output_and_logs_diagnostic() {
    #[derive(Debug)]
    struct FailingCleanup(Box<dyn ChildWrapper>);

    impl ChildWrapper for FailingCleanup {
        fn inner(&self) -> &dyn ChildWrapper {
            self.0.as_ref()
        }
        fn inner_mut(&mut self) -> &mut dyn ChildWrapper {
            self.0.as_mut()
        }
        fn into_inner(self: Box<Self>) -> Box<dyn ChildWrapper> {
            self.0
        }
        fn start_kill(&mut self) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        }
    }

    #[derive(Clone)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);
    impl io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _subscriber = tracing::subscriber::set_default(subscriber);
    let workspace = tempfile::tempdir().unwrap();
    let child = CommandWrap::with_new("/bin/sh", |command| {
        command
            .arg("-c")
            .arg("printf output; printf failure >&2; exit 7")
            .current_dir(workspace.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
    })
    .wrap(ProcessSession)
    .wrap(KillOnDrop)
    .spawn()
    .unwrap();

    let result = execute_spawned_shell(
        ShellProcess::new(Box::new(FailingCleanup(child))).unwrap(),
        DEFAULT_TIMEOUT_MS,
        tokio_util::sync::CancellationToken::new(),
        None,
        &ToolLimits::default(),
    )
    .await;

    assert_eq!(
        result,
        ShellResult::completed("output", "failure", Some(7), None, false, false, false)
    );
    let log = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("shell process-group cleanup failed"), "{log}");
    assert!(log.contains("Operation not permitted"), "{log}");
}

#[tokio::test]
async fn shell_execution_reports_timeout() {
    let workspace = tempfile::tempdir().unwrap();
    let result = execute_shell(
        &ShellInput {
            command: "sleep 5".to_string(),
            timeout_ms: 1,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert!(
        matches!(
            &result,
            ShellResult::Completed {
                exit_code: None,
                signal: None,
                timed_out: true,
                ..
            }
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn shell_execution_timeout_hides_exit_status() {
    let workspace = tempfile::tempdir().unwrap();
    let result = execute_shell(
        &ShellInput {
            command: "trap 'exit 42' TERM; sleep 5".to_string(),
            timeout_ms: 1,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert!(
        matches!(
            &result,
            ShellResult::Completed {
                exit_code: None,
                signal: None,
                timed_out: true,
                ..
            }
        ),
        "{result:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn shell_execution_kills_term_ignoring_descendant_after_normal_exit() {
    let workspace = tempfile::tempdir().unwrap();
    let pid_file = workspace.path().join("descendant.pid");
    let result = execute_shell(
        &ShellInput {
            containment: crate::tools::shell_input::Containment::Sandboxed,
            command: format!(
                "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; exit 0",
                pid_file.display()
            ),
            timeout_ms: DEFAULT_TIMEOUT_MS,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert!(matches!(
        result,
        ShellResult::Completed {
            timed_out: false,
            ..
        }
    ));
    let pid = wait_for_pid(&pid_file).await;
    wait_for_process_exit(pid, 300).await;
}

#[cfg(unix)]
#[tokio::test]
async fn shell_execution_kills_term_ignoring_descendant_after_timeout() {
    let workspace = tempfile::tempdir().unwrap();
    let pid_file = workspace.path().join("descendant.pid");
    let input = ShellInput {
        containment: crate::tools::shell_input::Containment::Sandboxed,
        command: format!(
            "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
            pid_file.display()
        ),
        timeout_ms: 2_000,
    };
    let workspace_root = workspace.path().to_owned();
    let execution =
        tokio::spawn(
            async move { execute_shell(&input, &workspace_root, Path::new("/bin/sh")).await },
        );

    let pid = wait_for_pid(&pid_file).await;
    let result = execution.await.unwrap();

    assert!(
        matches!(
            result,
            ShellResult::Completed {
                timed_out: true,
                ..
            }
        ),
        "{result:?}"
    );
    wait_for_process_exit(pid, 300).await;
}

#[cfg(unix)]
#[tokio::test]
async fn shell_execution_abort_kills_term_ignoring_descendant() {
    let workspace = tempfile::tempdir().unwrap();
    let pid_file = workspace.path().join("descendant.pid");
    let input = ShellInput {
        containment: crate::tools::shell_input::Containment::Sandboxed,
        command: format!(
            "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
            pid_file.display()
        ),
        timeout_ms: DEFAULT_TIMEOUT_MS,
    };
    let workspace_root = workspace.path().to_owned();
    let execution =
        tokio::spawn(
            async move { execute_shell(&input, &workspace_root, Path::new("/bin/sh")).await },
        );

    let pid = wait_for_pid(&pid_file).await;
    execution.abort();
    let _ = execution.await;
    wait_for_process_exit(pid, 100).await;
}

#[tokio::test]
async fn shell_execution_closes_stdin() {
    let workspace = tempfile::tempdir().unwrap();
    let result = execute_shell(
        &ShellInput {
            containment: crate::tools::shell_input::Containment::Sandboxed,
            command: "cat".to_string(),
            // Shell and cat startup run inside this budget, so keep it well above load jitter;
            // a stdin left open makes cat block until the timeout.
            timeout_ms: 5_000,
        },
        workspace.path(),
        Path::new("/bin/sh"),
    )
    .await;

    assert_eq!(
        result,
        ShellResult::completed("", "", Some(0), None, false, false, false)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn shell_execution_reports_a_structured_error_when_selected_shell_is_not_executable() {
    use std::os::unix::fs::PermissionsExt;

    let workspace = tempfile::tempdir().unwrap();
    let unavailable_shell = workspace.path().join("unavailable-shell");
    std::fs::write(&unavailable_shell, "not executable").unwrap();
    std::fs::set_permissions(&unavailable_shell, std::fs::Permissions::from_mode(0o600)).unwrap();

    let result = execute_shell(
        &ShellInput {
            command: "printf fallback".to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            containment: crate::tools::shell_input::Containment::Sandboxed,
        },
        workspace.path(),
        &unavailable_shell,
    )
    .await;

    assert_eq!(
        result,
        ShellResult::error(
            ShellErrorCode::SpawnFailed,
            "Permission denied (os error 13)",
        )
    );
}

#[tokio::test]
#[cfg(unix)]
async fn shell_execution_cancellation_kills_term_ignoring_descendant() {
    let workspace = tempfile::tempdir().unwrap();
    let pid_file = workspace.path().join("descendant.pid");
    let cancellation = tokio_util::sync::CancellationToken::new();
    let input = ShellInput {
        containment: crate::tools::shell_input::Containment::Sandboxed,
        command: format!(
            "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
            pid_file.display()
        ),
        timeout_ms: DEFAULT_TIMEOUT_MS,
    };
    let workspace_root = workspace.path().to_owned();
    let execution = tokio::spawn({
        let cancellation = cancellation.clone();
        async move {
            execute_shell_with_cancellation(
                &input,
                &workspace_root,
                Path::new("/bin/sh"),
                cancellation,
            )
            .await
        }
    });

    let pid = wait_for_pid(&pid_file).await;
    cancellation.cancel();

    assert!(matches!(
        execution.await.unwrap(),
        ShellResult::Interrupted { .. }
    ));
    wait_for_process_exit(pid, 300).await;
}

#[tokio::test]
async fn cancelled_stream_drain_keeps_partial_capture_when_a_reader_fails() {
    let drain_timeout =
        Duration::from_millis(ToolLimits::default().shell_drain_timeout_ms.get() as u64);
    let stdout_capture = Arc::new(Mutex::new(StreamCapture::default()));
    stdout_capture.lock().unwrap().append(b"partial stdout");
    let stderr_capture = Arc::new(Mutex::new(StreamCapture::default()));
    stderr_capture.lock().unwrap().append(b"partial stderr");
    let stdout_task = tokio::spawn(async { Err(io::Error::other("read failed")) });
    let stderr_task = tokio::spawn(async { Ok(()) });

    let (stdout, stderr) = drain_streams_best_effort(
        stdout_task,
        stderr_task,
        &stdout_capture,
        &stderr_capture,
        drain_timeout,
    )
    .await;
    let capture = bounded_stream_capture(&stdout, &stderr);

    assert_eq!(capture.stdout, "partial stdout");
    assert_eq!(capture.stderr, "partial stderr");
}

#[test]
fn live_output_tail_retains_the_newest_ten_lines() {
    let mut chunks = Vec::new();
    let output = (0..12)
        .map(|index| format!("line {index}\n"))
        .collect::<String>();

    append_live_output(&mut chunks, ShellOutputChunk::Stdout(output));

    assert_eq!(chunks.len(), 1);
    assert!(
        matches!(&chunks[0], ShellOutputChunk::Stdout(text) if text.starts_with("line 2\n") && text.lines().count() == 10)
    );
}

#[test]
fn live_output_tail_retains_a_utf8_safe_two_kib_suffix() {
    let mut chunks = Vec::new();
    let output = format!("{}tail", "é".repeat(1_500));

    append_live_output(&mut chunks, ShellOutputChunk::Stdout(output));

    assert_eq!(chunks.len(), 1);
    assert!(
        matches!(&chunks[0], ShellOutputChunk::Stdout(text) if text.len() <= MAX_LIVE_OUTPUT_BYTES && text.ends_with("tail"))
    );
}

#[test]
fn live_output_tail_preserves_observed_stream_order() {
    let mut chunks = Vec::new();

    append_live_output(&mut chunks, ShellOutputChunk::Stdout("first\n".to_string()));
    append_live_output(
        &mut chunks,
        ShellOutputChunk::Stderr("second\n".to_string()),
    );
    append_live_output(&mut chunks, ShellOutputChunk::Stdout("third\n".to_string()));

    assert_eq!(
        chunks,
        vec![
            ShellOutputChunk::Stdout("first\n".to_string()),
            ShellOutputChunk::Stderr("second\n".to_string()),
            ShellOutputChunk::Stdout("third\n".to_string()),
        ]
    );
}

#[test]
fn stream_capture_preserves_head_and_tail_within_shared_budget() {
    let mut stdout = StreamCapture::default();
    let mut stderr = StreamCapture::default();
    stdout.append(&[b'a'; 3_000]);
    stderr.append(&[b'b'; 3_000]);
    let capture = bounded_stream_capture(&stdout, &stderr);

    assert!(capture.stdout_truncated);
    assert!(capture.stderr_truncated);
    assert!(capture.stdout.starts_with('a'));
    assert!(capture.stdout.ends_with('a'));
    assert!(capture.stdout.contains("bytes omitted"));
    assert!(capture.stderr.starts_with('b'));
    assert!(capture.stderr.ends_with('b'));
    assert!(capture.stderr.contains("bytes omitted"));
}

#[test]
fn stream_capture_handles_single_stream_just_over_its_budget() {
    let mut stdout = StreamCapture::default();
    stdout.append(&[b'a'; 5_000]);

    let capture = bounded_stream_capture(&stdout, &StreamCapture::default());

    assert!(capture.stdout_truncated);
    assert!(capture.stdout.starts_with('a'));
    assert!(capture.stdout.ends_with('a'));
    assert!(capture.stdout.contains("bytes omitted"));
    assert!(!capture.stderr_truncated);
}

#[test]
fn stream_capture_bounds_lossy_utf8_after_conversion() {
    let mut stdout = StreamCapture::default();
    stdout.append(&[0xff; MAX_OUTPUT_BYTES / 2]);

    let capture = bounded_stream_capture(&stdout, &StreamCapture::default());

    assert!(capture.stdout_truncated);
    assert!(capture.stdout.len() <= MAX_OUTPUT_BYTES);
    assert!(capture.stdout.contains("bytes omitted"));
}

#[test]
fn stream_capture_bounds_combined_lossy_utf8_after_conversion() {
    let mut stdout = StreamCapture::default();
    let mut stderr = StreamCapture::default();
    stdout.append(&[0xff; MAX_OUTPUT_BYTES]);
    stderr.append(&[0xff; STREAM_RESERVE_BYTES / 3 + 1]);

    let capture = bounded_stream_capture(&stdout, &stderr);

    assert!(capture.stdout_truncated);
    assert!(capture.stderr_truncated);
    assert!(capture.stdout.len() + capture.stderr.len() <= MAX_OUTPUT_BYTES);
}

#[cfg(unix)]
fn process_exists(pid: i32) -> bool {
    unsafe {
        libc::kill(pid, 0) == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(unix)]
async fn wait_for_pid(path: &Path) -> i32 {
    for _ in 0..100 {
        if let Ok(pid) = std::fs::read_to_string(path).and_then(|contents| {
            contents
                .trim()
                .parse()
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }) {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("shell did not write a pid to {}", path.display());
}

#[cfg(unix)]
#[tokio::test]
async fn wait_for_pid_waits_for_parseable_contents() {
    let workspace = tempfile::tempdir().unwrap();
    let pid_file = workspace.path().join("delayed.pid");
    std::fs::write(&pid_file, "").unwrap();
    let writer_path = pid_file.clone();
    let writer = tokio::spawn(async move {
        tokio::task::yield_now().await;
        std::fs::write(writer_path, "42").unwrap();
    });

    assert_eq!(wait_for_pid(&pid_file).await, 42);
    writer.await.unwrap();
}

#[cfg(unix)]
async fn wait_for_process_exit(pid: i32, attempts: usize) {
    for _ in 0..attempts {
        if !process_exists(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("process {pid} did not exit");
}

/// Runs `/usr/bin/env` through a Shell Tool built on `env` and returns its stdout.
async fn env_output(env: miso_core::project::ClientEnv) -> String {
    let root = tempfile::tempdir().unwrap();
    let tool = ShellTool::with_permissions(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        env,
        &ToolLimits::default(),
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
    );
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":"/usr/bin/env"}), context)
            .await
    });
    runtime
        .requests
        .recv()
        .await
        .unwrap()
        .decision
        .send(Ok(()))
        .unwrap();
    let output = task.await.unwrap().unwrap();
    output.data.unwrap()["stdout"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn shell_call_sees_a_captured_variable() {
    let env = miso_core::project::ClientEnv::from_vars([("MISO_CAPTURED", "yes")]);
    assert!(env_output(env).await.contains("MISO_CAPTURED=yes"));
}

#[tokio::test]
async fn shell_call_does_not_see_a_variable_absent_from_the_client_env() {
    // HOME is in the process env but not in the captured one.
    assert!(std::env::var_os("HOME").is_some());
    let env = miso_core::project::ClientEnv::from_vars([("MISO_CAPTURED", "yes")]);
    let out = env_output(env).await;
    assert!(!out.contains("HOME="), "{out}");
    assert!(!out.contains("PATH="), "{out}");
}

#[tokio::test]
async fn a_shell_command_leads_its_own_session_away_from_the_users_terminal() {
    let mut command = Command::new("sleep");
    command.arg("30");
    let process = spawn_shell(command, Path::new("/")).unwrap();
    let pid = process.child.id().unwrap() as i32;
    // SAFETY: `getsid` takes an integer and touches no memory.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
}
