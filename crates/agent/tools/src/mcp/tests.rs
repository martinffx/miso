//! Connections against an `sh` script that speaks just enough MCP and echoes request ids.

use super::*;
use miso_core::mcp_permissions::ServerName;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;

const SERVER_SCRIPT: &str = r#"
# A server that ignores SIGTERM and end of input, and starts a helper that does the same.
# FAKE_STUBBORN is a directory that gets the pid of each.
stubborn() { while :; do sleep 1; done; }
if [ -n "$FAKE_STUBBORN" ]; then
  trap '' TERM HUP
  echo $$ > "$FAKE_STUBBORN/server.pid"
  sleep 300 >/dev/null 2>&1 &
  echo $! > "$FAKE_STUBBORN/helper.pid"
fi
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
if [ "$FAKE_MODE" = silent ]; then
  if [ -n "$FAKE_STUBBORN" ]; then stubborn; fi
  exec sleep 3
fi
if [ "$FAKE_MODE" = exit ]; then exit 0; fi
while IFS= read -r line; do
  id=${line#*'"id":'}; id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      if [ "$FAKE_MODE" = garbage ]; then echo "{\"bad\":\"$FAKE_SECRET\"}"; continue; fi
      if [ -n "$FAKE_NOISE" ]; then
        head -c 300000 /dev/zero | tr '\0' x >&2; echo >&2; echo "ready" >&2
      fi
      ver=${line#*'"protocolVersion":"'}; ver=${ver%%\"*}
      reply "$id" "{\"protocolVersion\":\"$ver\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"1\"}}" ;;
    *'"method":"tools/list"'*)
      if [ "$FAKE_MODE" = loop ]; then
        reply "$id" '{"tools":[],"nextCursor":"again"}'
      elif [ "$FAKE_MODE" = long ]; then
        # 5001 bytes: an `a`, then 2500 two-byte characters.
        text=$(printf a; i=0; while [ $i -lt 2500 ]; do printf 'é'; i=$((i+1)); done)
        reply "$id" "{\"tools\":[{\"name\":\"alpha\",\"description\":\"$text\",\"inputSchema\":{\"type\":\"object\"}}]}"
      else
        case "$line" in
          *'"cursor":"two"'*) reply "$id" '{"tools":[{"name":"beta","inputSchema":{"type":"object"}}]}' ;;
          *) reply "$id" '{"tools":[{"name":"alpha","description":"Says hello","inputSchema":{"type":"object","properties":{"who":{"type":"string"}}},"annotations":{"readOnlyHint":true}}],"nextCursor":"two"}' ;;
        esac
      fi ;;
    *'"method":"tools/call"'*)
      case "$line" in
        *'"name":"alpha"'*) reply "$id" '{"content":[{"type":"text","text":"hello"}],"structuredContent":{"n":1}}' ;;
        *'"name":"image"'*) reply "$id" '{"content":[{"type":"text","text":"see"},{"type":"image","data":"AAAA","mimeType":"image/png"}],"isError":true}' ;;
        *'"name":"env"'*) dump=$(env | sort | tr '\n' ' '); reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$dump\"}]}" ;;
        *'"name":"pwd"'*) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$(pwd -P)\"}]}" ;;
        *'"name":"reject"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no"}}\n' "$id" ;;
        *'"name":"slow"'*) echo "called $id" >> "$FAKE_LOG" ;;
        *'"name":"late"'*) echo "called $id" >> "$FAKE_LOG"; ( sleep 0.4; reply "$id" '{"content":[{"type":"text","text":"late"}]}' ) & ;;
        *'"name":"die"'*) exit 0 ;;
      esac ;;
    *'"method":"notifications/cancelled"'*) echo "$line" >> "$FAKE_LOG" ;;
  esac
done
# Written once the input has ended, which only a server that is not killed first gets to do.
if [ -n "$FAKE_SAVED" ]; then echo saved > "$FAKE_SAVED"; fi
if [ -n "$FAKE_STUBBORN" ]; then stubborn; fi
"#;

const SECRET: &str = "s3cr3t-value-7f3a";

struct Fixture {
    dir: TempDir,
}

/// Kills what a failed test left behind: the groups of the stubborn servers it started.
impl Drop for Fixture {
    fn drop(&mut self) {
        let root = self.root();
        for dir in [root.clone(), root.join("after")] {
            for name in ["server.pid", "helper.pid"] {
                if let Some(pid) = read_pid(&dir.join(name)).filter(|pid| alive(*pid)) {
                    // SAFETY: both calls take two integers and touch no memory.
                    unsafe {
                        libc::killpg(pid, libc::SIGKILL);
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("server.sh"), SERVER_SCRIPT).unwrap();
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn log(&self) -> PathBuf {
        self.root().join("fake.log")
    }

    /// The script run by `sh`, with `vars` as the definition's `env`.
    fn server(&self, vars: &[(&str, &str)], startup_ms: u64, tool_ms: u64) -> ResolvedMcpServer {
        server_in(&self.root(), vars, startup_ms, tool_ms)
    }

    async fn connect(&self, vars: &[(&str, &str)]) -> McpConnection {
        McpConnection::connect(
            &self.server(vars, 20_000, 20_000),
            &ProcessSlot::default(),
            &self.root(),
            &client_env(),
        )
        .await
        .unwrap()
    }

    /// Waits until the script's log holds a line with `needle`.
    async fn log_line(&self, needle: &str) -> String {
        for _ in 0..500 {
            let text = std::fs::read_to_string(self.log()).unwrap_or_default();
            if let Some(line) = text.lines().find(|line| line.contains(needle)) {
                return line.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the server never logged {needle}");
    }
}

fn server_in(
    root: &Path,
    vars: &[(&str, &str)],
    startup_ms: u64,
    tool_ms: u64,
) -> ResolvedMcpServer {
    let log = root.join("fake.log");
    let mut env = vec![("FAKE_LOG".to_owned(), log.display().to_string())];
    env.extend(vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let mut server = ResolvedMcpServer {
        name: ServerName::try_from("fake".to_owned()).unwrap(),
        transport: ResolvedTransport::Stdio {
            command: "/bin/sh".into(),
            args: vec![root.join("server.sh").display().to_string()],
            env,
        },
        tools: None,
        timeouts: Default::default(),
    };
    server.timeouts.startup = Duration::from_millis(startup_ms);
    server.timeouts.tool = Duration::from_millis(tool_ms);
    server
}

fn client_env() -> ClientEnv {
    ClientEnv::from_vars([
        ("HOME", "/home/user"),
        ("PATH", "/usr/bin:/bin"),
        ("LANG", "C"),
        ("UNLISTED", "no"),
        ("API_TOKEN", SECRET),
    ])
}

fn no_args() -> Map<String, Value> {
    Map::new()
}

fn text_of(result: &CallResult) -> String {
    match &result.content[..] {
        [McpContent::Text(text)] => text.clone(),
        other => panic!("expected one text block, got {other:?}"),
    }
}

#[tokio::test]
async fn it_lists_two_pages_of_tools_and_calls_one() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let names: Vec<_> = connection.tools().iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    let alpha = &connection.tools()[0];
    assert_eq!(alpha.description.as_deref(), Some("Says hello"));
    assert!(alpha.read_only);
    assert_eq!(alpha.input_schema["properties"]["who"]["type"], "string");
    let beta = &connection.tools()[1];
    assert!(!beta.read_only);
    assert_eq!(beta.description, None);

    let result = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(text_of(&result), "hello");
    assert_eq!(result.structured, Some(serde_json::json!({"n": 1})));
    assert!(!result.is_error);
}

#[tokio::test]
async fn it_maps_binary_content_and_the_error_flag() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let result = connection
        .call("image", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert!(result.is_error);
    assert_eq!(
        result.content,
        [
            McpContent::Text("see".into()),
            McpContent::Binary {
                kind: BinaryKind::Image,
                mime_type: Some("image/png".into())
            }
        ]
    );
}

#[tokio::test]
async fn a_rejected_call_carries_the_servers_message() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let failure = connection
        .call("reject", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert_eq!(failure, CallFailure::Rejected("no".into()));
}

#[tokio::test]
async fn startup_times_out_when_the_server_never_answers() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "silent")], 300, 20_000);

    let failure = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::StartupTimedOut);
}

#[tokio::test]
async fn a_cursor_that_never_ends_stops_at_the_page_limit() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "loop")], 20_000, 20_000);

    let failure = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::ToolListFailed);
}

#[tokio::test]
async fn a_long_description_is_cut_to_2_kib_at_a_character_boundary() {
    let fixture = Fixture::new();

    let connection = fixture.connect(&[("FAKE_MODE", "long")]).await;

    let description = connection.tools()[0].description.as_deref().unwrap();
    // The limit falls inside a character, so the cut is one byte short of it.
    assert_eq!(description.len(), 2047);
    assert!(description.starts_with("aé") && description.ends_with('é'));
}

#[tokio::test]
async fn a_command_that_cannot_run_did_not_start() {
    let fixture = Fixture::new();
    let mut server = fixture.server(&[], 20_000, 20_000);
    server.transport = ResolvedTransport::Stdio {
        command: "/nonexistent/miso-test-server".into(),
        args: vec![],
        env: vec![],
    };

    let failure = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::NotStarted);
}

#[tokio::test]
async fn a_server_that_exits_at_once_fails_the_handshake() {
    let fixture = Fixture::new();
    let server = fixture.server(&[("FAKE_MODE", "exit")], 20_000, 20_000);

    let failure = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::HandshakeFailed);
}

#[tokio::test]
async fn a_call_that_outlasts_the_tool_timeout_sends_the_cancel_notification() {
    let fixture = Fixture::new();
    let server = fixture.server(&[], 20_000, 300);
    let connection = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap();

    let failure = connection
        .call("slow", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert_eq!(failure, CallFailure::TimedOut);
    assert_cancelled_the_call(&fixture).await;
}

#[tokio::test]
async fn a_cancelled_call_sends_the_cancel_notification() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancelling = async {
        fixture.log_line("called").await;
        canceller.cancel();
    };

    let (failure, ()) = tokio::join!(connection.call("slow", no_args(), &cancel), cancelling);

    assert_eq!(failure.unwrap_err(), CallFailure::Cancelled);
    assert_cancelled_the_call(&fixture).await;
}

/// The server logged the id of the call it was waiting on, then a cancelled notification for it.
async fn assert_cancelled_the_call(fixture: &Fixture) {
    let called = fixture.log_line("called").await;
    let id = called.trim_start_matches("called ");
    let cancelled = fixture.log_line("notifications/cancelled").await;
    assert!(
        cancelled.contains(&format!("\"requestId\":{id}")),
        "{cancelled} does not name request {id}"
    );
}

#[tokio::test]
async fn a_late_answer_to_an_abandoned_call_is_not_used() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancelling = async {
        fixture.log_line("called").await;
        canceller.cancel();
    };
    let (failure, ()) = tokio::join!(connection.call("late", no_args(), &cancel), cancelling);
    assert_eq!(failure.unwrap_err(), CallFailure::Cancelled);

    // The server answers the abandoned call 0.4 s after it got it.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let result = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(text_of(&result), "hello");
}

#[tokio::test]
async fn later_calls_fail_as_unavailable_once_the_server_has_died() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let first = connection
        .call("die", no_args(), &CancellationToken::new())
        .await;
    let later = connection
        .call("alpha", no_args(), &CancellationToken::new())
        .await;

    assert_eq!(first.unwrap_err(), CallFailure::Unavailable);
    assert_eq!(later.unwrap_err(), CallFailure::Unavailable);
}

#[tokio::test]
async fn the_server_sees_only_the_listed_variables_and_its_own() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[("DEFINED", "1")]).await;

    let result = connection
        .call("env", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    let text = text_of(&result);
    let mut names: Vec<_> = text
        .split_whitespace()
        .filter_map(|entry| entry.split_once('=').map(|(name, _)| name))
        // Set by the shell itself.
        .filter(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(name))
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["DEFINED", "FAKE_LOG", "HOME", "LANG", "PATH"]);
    assert!(text.contains("HOME=/home/user"));
    assert!(!text.contains(SECRET));
}

#[tokio::test]
async fn the_server_runs_in_the_workspace_root() {
    let fixture = Fixture::new();
    let connection = fixture.connect(&[]).await;

    let result = connection
        .call("pwd", no_args(), &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(text_of(&result), fixture.root().display().to_string());
}

#[tokio::test]
async fn the_command_is_looked_up_on_the_client_path() {
    let fixture = Fixture::new();
    let bin = fixture.root().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink("/bin/sh", bin.join("miso-test-sh")).unwrap();
    let mut server = fixture.server(&[], 20_000, 20_000);
    let ResolvedTransport::Stdio { command, .. } = &mut server.transport else {
        unreachable!()
    };
    *command = "miso-test-sh".into();
    let env = ClientEnv::from_vars([("PATH", format!("{}:/usr/bin:/bin", bin.display()))]);

    let connection =
        McpConnection::connect(&server, &ProcessSlot::default(), &fixture.root(), &env)
            .await
            .unwrap();

    assert_eq!(connection.tools().len(), 2);
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Logs at the most verbose level, as `init_tracing` does when a user asks for `trace`, through
/// the filter `init_tracing` uses on its output layer.
fn trace_logs(buffer: &LogBuffer) -> tracing::subscriber::DefaultGuard {
    trace_logs_with_control(buffer, &LogBuffer::default())
}

/// Like `trace_logs`, with a second output layer that has no filter: `control` holds every event
/// that reached the subscriber, `rmcp`'s included, whatever the filter keeps out of `buffer`.
fn trace_logs_with_control(
    buffer: &LogBuffer,
    control: &LogBuffer,
) -> tracing::subscriber::DefaultGuard {
    let output = tracing_subscriber::fmt::layer()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_filter(without_library_logs());
    let everything = tracing_subscriber::fmt::layer()
        .with_writer(control.clone())
        .with_ansi(false);
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("trace"))
        .with(output)
        .with(everything);
    tracing::subscriber::set_default(subscriber)
}

#[tokio::test]
async fn stderr_lines_are_logged_with_the_server_name_and_a_long_line_is_cut() {
    let fixture = Fixture::new();
    let buffer = LogBuffer::default();
    let _guard = trace_logs(&buffer);

    // The server writes 300 KB to stderr before its first answer, so it only answers if
    // something reads the pipe.
    let connection = fixture.connect(&[("FAKE_NOISE", "1")]).await;
    for _ in 0..100 {
        if buffer.text().contains("mcp stderr: ready") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(connection);

    let logs = buffer.text();
    let ready = logs
        .lines()
        .find(|line| line.contains("mcp stderr: ready"))
        .expect("the short line is logged");
    assert!(ready.contains("server=fake"), "{ready}");
    let noisy = logs
        .lines()
        .find(|line| line.contains("xxxx"))
        .expect("the long line is logged");
    assert!(noisy.contains("[line cut]"));
    assert!(noisy.len() < 5_000, "the line was {} bytes", noisy.len());
}

#[tokio::test]
async fn rmcp_log_events_are_never_written() {
    let fixture = Fixture::new();

    // With no filter the same run does write them, so the check below can fail. A test running in
    // parallel can leave `tracing` with a stale answer about which events are wanted, so the run
    // is repeated until they show.
    let unfiltered = LogBuffer::default();
    for _ in 0..20 {
        let guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(unfiltered.clone())
                .with_max_level(tracing::Level::TRACE)
                .finish(),
        );
        drop(fixture.connect(&[]).await);
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(guard);
        if unfiltered.text().contains("rmcp::") {
            break;
        }
    }
    assert!(
        unfiltered.text().contains("rmcp::"),
        "{}",
        unfiltered.text()
    );

    // The filtered half runs until the control layer of the same subscriber holds `rmcp`'s
    // events. Then they were emitted and reached it, so a buffer without them is the filter's
    // doing and not a stale answer's.
    let filtered = LogBuffer::default();
    let control = LogBuffer::default();
    let _guard = trace_logs_with_control(&filtered, &control);
    for _ in 0..20 {
        drop(fixture.connect(&[]).await);
        tokio::time::sleep(Duration::from_millis(200)).await;
        if control.text().contains("rmcp::") {
            break;
        }
    }
    assert!(
        control.text().contains("rmcp::"),
        "the control saw no event"
    );
    assert!(!filtered.text().contains("rmcp"), "{}", filtered.text());
}

#[tokio::test]
async fn a_secret_in_args_or_env_is_in_no_reason_and_no_log_line() {
    let fixture = Fixture::new();
    let buffer = LogBuffer::default();
    let _guard = trace_logs(&buffer);
    let mut reasons = Vec::new();

    // One that cannot start, one that answers the handshake with garbage that holds the secret.
    let mut missing = fixture.server(&[("TOKEN", SECRET)], 20_000, 20_000);
    missing.transport = ResolvedTransport::Stdio {
        command: format!("/nonexistent/{SECRET}"),
        args: vec![format!("--token={SECRET}")],
        env: vec![("TOKEN".into(), SECRET.into())],
    };
    let garbage = fixture.server(
        &[("FAKE_MODE", "garbage"), ("FAKE_SECRET", SECRET)],
        2_000,
        1,
    );
    for server in [missing, garbage] {
        let failure = McpConnection::connect(
            &server,
            &ProcessSlot::default(),
            &fixture.root(),
            &client_env(),
        )
        .await
        .unwrap_err();
        reasons.push(format!("{failure} {failure:?}"));
        reasons.push(format!("{server:?}"));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;

    for text in reasons.iter().chain([&buffer.text()]) {
        assert!(!text.contains(SECRET), "{text}");
    }
}

#[test]
fn each_failure_reads_the_same_whatever_went_wrong() {
    let startup = [
        McpFailure::NotStarted,
        McpFailure::StillRunning,
        McpFailure::StartupTimedOut,
        McpFailure::HandshakeFailed,
        McpFailure::ToolListFailed,
    ];
    let texts: Vec<_> = startup.iter().map(ToString::to_string).collect();
    assert_eq!(
        texts,
        [
            "could not be started",
            "did not stop, so it was not started again",
            "did not finish starting in time",
            "did not complete the MCP handshake",
            "could not list its tools"
        ]
    );
}

fn read_pid(path: &Path) -> Option<i32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe {
        libc::kill(pid, 0) == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

/// Waits until `until` holds, for at most 10 seconds.
fn eventually(what: &str, until: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !until() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting until {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The pids of a stubborn server and its helper, once the script has written both.
fn stubborn_pids(dir: &Path) -> (i32, i32) {
    let pids = || {
        Some((
            read_pid(&dir.join("server.pid"))?,
            read_pid(&dir.join("helper.pid"))?,
        ))
    };
    eventually("the server has started its helper", || pids().is_some());
    pids().unwrap()
}

fn assert_gone((server, helper): (i32, i32)) {
    eventually("the server and its helper are gone", || {
        !alive(server) && !alive(helper)
    });
}

fn stubborn(fixture: &Fixture, mode: &str, startup_ms: u64) -> ResolvedMcpServer {
    let dir = fixture.root().display().to_string();
    fixture.server(
        &[("FAKE_STUBBORN", &dir), ("FAKE_MODE", mode)],
        startup_ms,
        20_000,
    )
}

/// Runs `work` on a runtime that is dropped as soon as it returns, as the Daemon's is, so a task
/// `rmcp` spawned to kill the server never gets to run.
fn on_a_runtime_that_ends_at_once<T>(work: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let output = runtime.block_on(work);
    drop(runtime);
    output
}

#[test]
fn closing_a_connection_kills_a_server_that_ignores_its_end_and_its_helper() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "", 20_000);

    let pids = on_a_runtime_that_ends_at_once(async {
        let connection = McpConnection::connect(
            &server,
            &ProcessSlot::default(),
            &fixture.root(),
            &client_env(),
        )
        .await
        .unwrap();
        let pids = stubborn_pids(&fixture.root());
        assert!(alive(pids.0) && alive(pids.1));
        drop(connection);
        pids
    });

    assert_gone(pids);
}

#[tokio::test]
async fn a_server_leads_its_own_session_away_from_the_users_terminal() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "", 20_000);
    let _connection = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap();
    let (pid, _) = stubborn_pids(&fixture.root());
    // SAFETY: `getsid` takes an integer and touches no memory.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
}

#[test]
fn a_startup_timeout_kills_the_server_and_its_helper() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "silent", 1_000);

    let failure = on_a_runtime_that_ends_at_once(McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    ))
    .unwrap_err();

    assert_eq!(failure, McpFailure::StartupTimedOut);
    assert_gone(stubborn_pids(&fixture.root()));
}

#[test]
fn a_failed_handshake_kills_the_helper_of_a_server_that_exited() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "exit", 20_000);

    let failure = on_a_runtime_that_ends_at_once(McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    ))
    .unwrap_err();

    assert_eq!(failure, McpFailure::HandshakeFailed);
    assert_gone(stubborn_pids(&fixture.root()));
}

#[tokio::test]
async fn closing_a_connection_lets_the_server_save_after_its_input_ends() {
    let fixture = Fixture::new();
    let saved = fixture.root().join("saved");
    let connection = fixture
        .connect(&[("FAKE_SAVED", &saved.display().to_string())])
        .await;

    drop(connection);

    for _ in 0..500 {
        if saved.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the server was killed before it saved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_exits_during_a_call_loses_its_helper_while_the_connection_is_held() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "", 20_000);
    let connection = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap();
    let pids = stubborn_pids(&fixture.root());
    assert!(alive(pids.1));

    let failure = connection
        .call("die", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();

    assert_eq!(failure, CallFailure::Unavailable);
    assert_gone(pids);
    drop(connection);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connect_in_the_same_slot_waits_until_a_closed_stubborn_server_is_killed() {
    let fixture = Fixture::new();
    let slot = ProcessSlot::default();
    let env = client_env();
    let first = McpConnection::connect(
        &stubborn(&fixture, "", 20_000),
        &slot,
        &fixture.root(),
        &env,
    )
    .await
    .unwrap();
    let pids = stubborn_pids(&fixture.root());

    // Closed while it is still held, as by a Subagent's call.
    first.close();
    let next = fixture.server(&[], 20_000, 20_000);
    let root = fixture.root();
    let second = McpConnection::connect(&next, &slot, &root, &env);
    tokio::pin!(second);
    let early = tokio::time::timeout(Duration::from_millis(500), &mut second).await;
    assert!(early.is_err(), "the old server still has its grace");
    assert!(alive(pids.0));
    second.await.unwrap();

    assert_gone(pids);
    let failure = first
        .call("alpha", no_args(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(failure, CallFailure::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn a_connect_gives_up_on_an_earlier_process_that_never_ends() {
    let fixture = Fixture::new();
    let slot = ProcessSlot::default();
    let _stuck = slot.take().await.unwrap();

    let failure = McpConnection::connect(
        &fixture.server(&[], 20_000, 20_000),
        &slot,
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::StillRunning);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stubborn_server_is_killed_with_its_helper_after_its_grace_on_a_live_runtime() {
    let fixture = Fixture::new();
    let server = stubborn(&fixture, "", 20_000);
    let connection = McpConnection::connect(
        &server,
        &ProcessSlot::default(),
        &fixture.root(),
        &client_env(),
    )
    .await
    .unwrap();
    let pids = stubborn_pids(&fixture.root());

    drop(connection);

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        alive(pids.0) && alive(pids.1),
        "closing waits for the server to leave by itself"
    );
    assert_gone(pids);
}

/// Plays the Daemon's last moments in a process of its own: it holds a connection, stops every
/// server as `main` does, tries to start another and exits with no destructors run.
#[tokio::test]
#[ignore = "started by the test that stops the Daemon, in a process of its own"]
async fn the_daemon_stop_child() {
    let root = PathBuf::from(std::env::var_os("MISO_TEST_ROOT").expect("run by the parent test"));
    let dir = root.display().to_string();
    let server = server_in(&root, &[("FAKE_STUBBORN", &dir)], 20_000, 20_000);
    let _connection =
        McpConnection::connect(&server, &ProcessSlot::default(), &root, &client_env())
            .await
            .unwrap();

    stop_all_process_groups();

    // A server that starts after the sweep is refused and killed at once.
    let after = root.join("after").display().to_string();
    let late = server_in(&root, &[("FAKE_STUBBORN", &after)], 20_000, 20_000);
    let refused =
        McpConnection::connect(&late, &ProcessSlot::default(), &root, &client_env()).await;
    assert_eq!(refused.unwrap_err(), McpFailure::NotStarted);
    std::process::exit(0);
}

#[test]
fn stopping_the_daemon_kills_every_live_server_and_refuses_new_ones() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.root().join("after")).unwrap();

    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "mcp::tests::the_daemon_stop_child"])
        .env("MISO_TEST_ROOT", fixture.root())
        .output()
        .unwrap();

    let report = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success(), "{report}");
    assert_gone(stubborn_pids(&fixture.root()));
    // The late server may have been killed before it wrote its pids.
    let after = fixture.root().join("after");
    eventually("nothing of the late server is left", || {
        ["server.pid", "helper.pid"]
            .iter()
            .filter_map(|name| read_pid(&after.join(name)))
            .all(|pid| !alive(pid))
    });
}
